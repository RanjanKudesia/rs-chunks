// Extract slide text from a legacy `.ppt` "PowerPoint Document" stream into the
// shared `DocParagraph` representation, so the entire `.doc` chunking, streaming
// and Markdown stack can be reused unchanged.
//
// Primary source is the Document container's SlideListWithText with
// recInstance == 0 (the *slides* list, in presentation order; instance 1 is the
// masters, instance 2 the notes pages). Each slide is delimited by a
// SlidePersistAtom (0x03F3); each text run is preceded by a TextHeaderAtom
// (0x0F9F) whose txType marks titles.
//
// On top of that:
//   * Body placeholders that split into multiple paragraphs are emitted as
//     ListItem (PowerPoint body placeholders are bulleted lists), giving real
//     Markdown bullets. Single-paragraph bodies stay prose.
//   * Freeform (non-placeholder) text boxes live only in each slide's drawing
//     (Escher 0xF00D); the persist directory names each slide's own drawing,
//     and its text not already in the outline is added to that slide.
//   * Speaker notes follow, from the slide's notes page.
//
// A PageBreak paragraph is inserted between slides.

use crate::formats::doc::text_extractor::{DocParagraph, ParagraphType};

use super::records::{
    parse_header, read_txtype, REC_VER_CONTAINER, RT_MAIN_MASTER, RT_NOTES_CONTAINER,
    RT_SLIDE_CONTAINER, RT_SLIDE_LIST_WITH_TEXT, RT_SLIDE_PERSIST_ATOM, RT_TEXT_BYTES_ATOM,
    RT_TEXT_CHARS_ATOM, RT_TEXT_HEADER_ATOM, SLWT_INSTANCE_SLIDES, TX_TYPE_CENTER_TITLE,
    TX_TYPE_TITLE,
};

const RT_NOTES_ATOM: u16 = 0x03F1;

fn decode_utf16le(body: &[u8]) -> String {
    let units: Vec<u16> = body
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Decode a `TextBytesAtom` body.
///
/// [MS-PPT] defines each byte as the LOW BYTE of a `U+00xx` character — the
/// atom is Latin-1 **by construction**, not the system ANSI code page. So
/// cp1252 here is a deliberate LENIENCE over the specification, not conformance
/// to it. It differs from Latin-1 only on 0x80-0x9F, which cannot legally
/// appear, and on exactly those bytes `split_runs`'s `!c.is_control()` filter
/// would otherwise DELETE the character mid-word rather than merely mangle it —
/// so the lenience is strictly better than the alternative. Measured: 2,394
/// TextBytesAtoms across 28 fixtures carry 1,335 high bytes and **none** is in
/// 0x80-0x9F; every one is >= 0xA0, where Latin-1 and cp1252 agree.
///
/// Two corrections to the commit that introduced this (`e2dcaaf`), whose
/// stated reasoning was wrong in both halves:
///
/// 1. It is NOT "the same assumption `.doc` makes". `.doc` implements
///    [MS-DOC] §2.9.73's fixed 24-value table for compressed pieces, which
///    differs from cp1252 at 0x80, 0x8E and 0x9E.
/// 2. A Cyrillic or Greek deck does NOT mojibake. Non-Latin-1 text is stored
///    in a `TextCharsAtom` (UTF-16) and has always decoded correctly.
///
/// Do not "fix" this with a code-page switch. There is no code page to switch
/// on, and doing so would corrupt the Portuguese decks (`poi_br_*`) that decode
/// correctly today.
fn decode_ansi(body: &[u8]) -> String {
    encoding_rs::WINDOWS_1252.decode(body).0.into_owned()
}

/// Split a raw PowerPoint text run into clean paragraphs. `\r` (0x0D) ends a
/// paragraph; `\x0B` (vertical tab, a soft line break) becomes a space; other
/// control characters are dropped.
fn split_runs(raw: &str) -> Vec<String> {
    raw.split('\r')
        .map(|para| {
            para.chars()
                .map(|c| if c == '\u{000B}' { ' ' } else { c })
                .filter(|&c| c == '\t' || c == '\n' || !c.is_control())
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// Drop placeholder noise: unedited master prompts and runs with no alphanumeric
/// characters (stray bullet glyphs, and the `*` a slide-number field holds).
/// Digits are content.
fn is_noise_paragraph(text: &str) -> bool {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("click to edit") || lower.starts_with("click to add") {
        return true;
    }
    if !trimmed.chars().any(|c| c.is_alphanumeric()) {
        return true;
    }
    false
}

fn is_title_txtype(txtype: Option<u32>) -> bool {
    matches!(txtype, Some(TX_TYPE_TITLE) | Some(TX_TYPE_CENTER_TITLE))
}

/// Heuristic fallback for slide titles when txType is unavailable: short,
/// alphabetic, not ending like a sentence.
fn looks_like_title(text: &str) -> bool {
    let trimmed = text.trim();
    let words = trimmed.split_whitespace().count();
    if words == 0 || words > 12 {
        return false;
    }
    if trimmed.ends_with('.') || trimmed.ends_with('!') || trimmed.ends_with('?') {
        return false;
    }
    trimmed.chars().any(|c| c.is_alphabetic())
}

/// Normalize a paragraph for cross-source duplicate detection.
fn norm(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

struct Run {
    text: String,
    txtype: Option<u32>,
}

/// Per-slide paragraph lists, in presentation (SLWT) order when a central
/// slide list exists, otherwise in slide-drawing (Escher) order. This is the
/// pre-flattening view used by the image extractor to attribute images to
/// slides; `extract_paragraphs` flattens it.
pub fn extract_slides(stream: &[u8]) -> Vec<Vec<DocParagraph>> {
    extract_slides_live(stream, &super::persist::LiveModel::Fallback)
}

/// As [`extract_slides`], constrained by the [MS-PPT] §2.1.2 liveness model.
///
/// Without the model this walker was a whole-stream linear scan, which has two
/// wrong assumptions baked in: that every record in the stream is current (a
/// multi-save deck keeps one superseded `SlideListWithText` PER SAVE — 22 of
/// them summed to the infamous `total_slides` 305 on a 14-slide deck, and
/// deleted slide text was emitted as live), and that stream order is
/// presentation order (false in 3 of 28 corpus fixtures). Bounding the SLWT
/// scan to the live `DocumentContainer` and taking slides from the live,
/// ordered offset list fixes both — and also stops title masters (live
/// `0x03EE`-shaped records reachable only via the master list) from being
/// emitted as slides, a defect no record-type filter could cure.
///
/// Each `SlidePersistAtom` of the slide list is one slide: its outline text,
/// then whatever else its own drawing holds, then its speaker notes. The list
/// keeps text-free slides, so the two sources cannot drift apart.
///
/// `Fallback` scans the whole stream, on purpose: a readable-but-odd `.ppt`
/// must not become an unreadable one.
pub(super) fn extract_slides_live(
    stream: &[u8],
    live: &super::persist::LiveModel,
) -> Vec<Vec<DocParagraph>> {
    split_unplaced(stream, live).0
}

/// The slides, and any drawing text that no slide could be matched to.
fn split_unplaced(
    stream: &[u8],
    live: &super::persist::LiveModel,
) -> (Vec<Vec<DocParagraph>>, Vec<DocParagraph>) {
    let mut slides: Vec<Vec<DocParagraph>> = Vec::new();
    let mut unplaced: Vec<DocParagraph> = Vec::new();
    let mut escher: Vec<Vec<String>> = Vec::new();
    let mut notes: Vec<Option<usize>> = Vec::new();
    let mut ids: Vec<u32> = Vec::new();
    match live {
        super::persist::LiveModel::Persist {
            document_body,
            slide_offsets,
            notes_offsets,
        } => {
            collect_slwt_slides(
                stream,
                document_body.0,
                document_body.1,
                &mut slides,
                &mut ids,
            );
            escher = slide_offsets
                .iter()
                .map(|off| off.map_or_else(Vec::new, |off| container_text(stream, off)))
                .collect();
            notes.clone_from(notes_offsets);
        }
        super::persist::LiveModel::Fallback => {
            collect_slwt_slides(stream, 0, stream.len(), &mut slides, &mut ids);
            let mut pages = Vec::new();
            collect_escher_slides(stream, 0, stream.len(), &mut escher, &mut pages);
            notes = match_notes(stream, &pages, &ids);
        }
    }
    if slides.iter().all(Vec::is_empty) && (slides.is_empty() || slides.len() == escher.len()) {
        slides = escher
            .iter()
            .map(|raw| build_slide_paragraphs(raw))
            .collect();
    } else if escher.len() == slides.len() {
        for (slide, raw) in slides.iter_mut().zip(&escher) {
            merge_freeform(slide, raw);
        }
    } else {
        // No way to say which drawing is which slide: keep the text, unplaced.
        let mut all: Vec<DocParagraph> = slides.iter().flatten().cloned().collect();
        let known = all.len();
        merge_freeform(&mut all, &escher.concat());
        unplaced = all.split_off(known);
    }
    for (slide, &off) in slides.iter_mut().zip(&notes) {
        let lines: Vec<String> = off
            .map_or_else(Vec::new, |off| container_text(stream, off))
            .iter()
            .flat_map(|raw| split_runs(raw))
            .filter(|p| !is_noise_paragraph(p))
            .collect();
        if !lines.is_empty() {
            slide.push(DocParagraph::notes(&lines.join("\n"), None));
        }
    }
    (slides, unplaced)
}

/// Without a persist directory, a notes page still names its slide
/// (`NotesAtom.slideIdRef`). A later page, and a later list, is a later save.
/// A page naming no listed slide is left out, as one no slide names is when
/// the directory is read.
fn match_notes(stream: &[u8], pages: &[usize], ids: &[u32]) -> Vec<Option<usize>> {
    let word = |at: usize| Some(u32::from_le_bytes(*stream.get(at..)?.first_chunk()?));
    let mut by_id: std::collections::HashMap<u32, usize> = pages
        .iter()
        .filter_map(|&off| {
            let (page, _) = parse_header(stream, off, stream.len())?;
            let (atom, _) = parse_header(stream, page.body_start, page.body_end)?;
            (atom.rec_type == RT_NOTES_ATOM).then(|| Some((word(atom.body_start)?, off)))?
        })
        .collect();
    let mut out: Vec<_> = ids.iter().rev().map(|id| by_id.remove(id)).collect();
    out.reverse();
    out
}

/// The raw text atoms of the container at `off`.
fn container_text(stream: &[u8], off: usize) -> Vec<String> {
    let mut raw = Vec::new();
    if let Some((h, _)) = parse_header(stream, off, stream.len()) {
        collect_text_strings(stream, h.body_start, h.body_end, &mut raw);
    }
    raw
}

pub fn extract_paragraphs(stream: &[u8]) -> Vec<DocParagraph> {
    extract_paragraphs_live(stream, &super::persist::LiveModel::Fallback)
}

/// As [`extract_paragraphs`], constrained by the liveness model.
pub(super) fn extract_paragraphs_live(
    stream: &[u8],
    live: &super::persist::LiveModel,
) -> Vec<DocParagraph> {
    let (slides, unplaced) = split_unplaced(stream, live);

    // Flatten with PageBreak separators between non-empty slides.
    //
    // Each paragraph is stamped with its slide's **true** ordinal, taken from
    // this enumeration — which counts the text-free slides skipped just below.
    // Numbering by the emitted separators instead would shift every slide after
    // a text-free one: the same mistake TECH_DEBT #19 made in image attribution.
    let mut out: Vec<DocParagraph> = Vec::new();
    for (slide_index, mut slide) in slides.into_iter().enumerate() {
        if slide.is_empty() {
            continue;
        }
        for paragraph in &mut slide {
            paragraph.page_index = Some(slide_index);
        }
        out.extend(slide);
        out.push(DocParagraph::plain(
            String::new(),
            ParagraphType::PageBreak,
            Some(slide_index),
        ));
    }
    out.extend(unplaced);
    while matches!(
        out.last().map(|p| &p.paragraph_type),
        Some(ParagraphType::PageBreak)
    ) {
        out.pop();
    }
    out
}

/// Turn a slide's text runs into classified paragraphs (title / bullet / prose).
fn build_slide_from_runs(runs: &[Run]) -> Vec<DocParagraph> {
    let mut out: Vec<DocParagraph> = Vec::new();
    let mut slide_has_heading = false;

    for run in runs {
        let paras: Vec<String> = split_runs(&run.text)
            .into_iter()
            .filter(|p| !is_noise_paragraph(p))
            .collect();
        if paras.is_empty() {
            continue;
        }
        let title_run = is_title_txtype(run.txtype);
        // A body placeholder with multiple lines is a bullet list.
        let bullet_run = !title_run && paras.len() > 1;

        for (idx, content) in paras.into_iter().enumerate() {
            let paragraph_type = if title_run && idx == 0 {
                slide_has_heading = true;
                ParagraphType::Heading(2)
            } else if bullet_run {
                ParagraphType::ListItem
            } else if !slide_has_heading && out.is_empty() && looks_like_title(&content) {
                slide_has_heading = true;
                ParagraphType::Heading(2)
            } else {
                ParagraphType::Normal
            };
            out.push(DocParagraph::plain(content, paragraph_type, None));
        }
    }
    out
}

/// Build paragraphs from a flat list of raw slide text strings (Escher fallback).
fn build_slide_paragraphs(raw: &[String]) -> Vec<DocParagraph> {
    let runs: Vec<Run> = raw
        .iter()
        .map(|t| Run {
            text: t.clone(),
            txtype: None,
        })
        .collect();
    build_slide_from_runs(&runs)
}

/// Append the drawing's paragraphs that the slide does not already hold. Each
/// one the slide holds accounts for one in the drawing, so two shapes with the
/// same words both come out.
fn merge_freeform(slide: &mut Vec<DocParagraph>, escher_raw: &[String]) {
    let mut held: std::collections::HashMap<String, usize> = Default::default();
    for p in slide.iter() {
        *held.entry(norm(&p.content)).or_default() += 1;
    }
    for raw in escher_raw {
        for para in split_runs(raw) {
            if is_noise_paragraph(&para) {
                continue;
            }
            match held.get_mut(&norm(&para)) {
                Some(n) if *n > 0 => *n -= 1,
                _ => slide.push(DocParagraph::plain(para, ParagraphType::Normal, None)),
            }
        }
    }
}

/// Find the slides SlideListWithText (recInstance 0) and collect its slides.
fn collect_slwt_slides(
    data: &[u8],
    start: usize,
    end: usize,
    slides: &mut Vec<Vec<DocParagraph>>,
    ids: &mut Vec<u32>,
) {
    collect_slwt_slides_at(data, start, end, slides, ids, 0)
}

/// Depth-capped worker. Container nesting costs 8 bytes a level, so an uncapped
/// descent is a stack-overflow abort (SIGABRT) from a small file — see
/// `odraw::MAX_RECORD_DEPTH`.
fn collect_slwt_slides_at(
    data: &[u8],
    start: usize,
    end: usize,
    slides: &mut Vec<Vec<DocParagraph>>,
    ids: &mut Vec<u32>,
    depth: usize,
) {
    let mut pos = start;
    while let Some((hdr, next)) = parse_header(data, pos, end) {
        if next <= pos {
            break;
        }
        if hdr.rec_type == RT_SLIDE_LIST_WITH_TEXT {
            if hdr.rec_instance == SLWT_INSTANCE_SLIDES {
                parse_slwt_children(data, hdr.body_start, hdr.body_end, slides, ids);
            }
        } else if hdr.rec_ver == REC_VER_CONTAINER
            && depth < crate::formats::odraw::MAX_RECORD_DEPTH
        {
            collect_slwt_slides_at(data, hdr.body_start, hdr.body_end, slides, ids, depth + 1);
        }
        pos = next;
    }
}

/// Iterate a SlideListWithText's children: SlidePersistAtom starts a slide,
/// TextHeaderAtom sets the current txType, text atoms accumulate.
fn parse_slwt_children(
    data: &[u8],
    start: usize,
    end: usize,
    slides: &mut Vec<Vec<DocParagraph>>,
    ids: &mut Vec<u32>,
) {
    let mut pos = start;
    let mut runs: Vec<Run> = Vec::new();
    let mut cur_txtype: Option<u32> = None;
    let mut started = false;

    let flush = |runs: &mut Vec<Run>, slides: &mut Vec<Vec<DocParagraph>>| {
        slides.push(build_slide_from_runs(runs));
        runs.clear();
    };

    while let Some((hdr, next)) = parse_header(data, pos, end) {
        if next <= pos {
            break;
        }
        let body = &data[hdr.body_start..hdr.body_end];
        match hdr.rec_type {
            RT_SLIDE_PERSIST_ATOM => {
                if started {
                    flush(&mut runs, slides);
                }
                started = true;
                cur_txtype = None;
                let id = body.get(12..).and_then(|b| b.first_chunk());
                ids.push(id.map_or(0, |b| u32::from_le_bytes(*b)));
            }
            RT_TEXT_HEADER_ATOM => cur_txtype = read_txtype(body),
            RT_TEXT_CHARS_ATOM => runs.push(Run {
                text: decode_utf16le(body),
                txtype: cur_txtype,
            }),
            RT_TEXT_BYTES_ATOM => runs.push(Run {
                text: decode_ansi(body),
                txtype: cur_txtype,
            }),
            _ => {}
        }
        pos = next;
    }
    if started || !runs.is_empty() {
        flush(&mut runs, slides);
    }
}

/// Collect raw text per SlideContainer drawing (in document order).
fn collect_escher_slides(
    data: &[u8],
    start: usize,
    end: usize,
    out: &mut Vec<Vec<String>>,
    notes_pages: &mut Vec<usize>,
) {
    collect_escher_slides_at(data, start, end, out, notes_pages, 0)
}

/// Depth-capped worker. Container nesting costs 8 bytes a level, so an uncapped
/// descent is a stack-overflow abort (SIGABRT) from a small file — see
/// `odraw::MAX_RECORD_DEPTH`.
fn collect_escher_slides_at(
    data: &[u8],
    start: usize,
    end: usize,
    out: &mut Vec<Vec<String>>,
    notes_pages: &mut Vec<usize>,
    depth: usize,
) {
    let mut pos = start;
    while let Some((hdr, next)) = parse_header(data, pos, end) {
        if next <= pos {
            break;
        }
        match hdr.rec_type {
            RT_SLIDE_CONTAINER => {
                let mut raw: Vec<String> = Vec::new();
                collect_text_strings(data, hdr.body_start, hdr.body_end, &mut raw);
                out.push(raw);
            }
            RT_NOTES_CONTAINER => notes_pages.push(pos),
            RT_MAIN_MASTER => {}
            _ => {
                if hdr.rec_ver == REC_VER_CONTAINER
                    && depth < crate::formats::odraw::MAX_RECORD_DEPTH
                {
                    collect_escher_slides_at(
                        data,
                        hdr.body_start,
                        hdr.body_end,
                        out,
                        notes_pages,
                        depth + 1,
                    );
                }
            }
        }
        pos = next;
    }
}

/// Recursively gather raw text-atom strings within a subtree.
fn collect_text_strings(data: &[u8], start: usize, end: usize, out: &mut Vec<String>) {
    collect_text_strings_at(data, start, end, out, 0)
}

/// Depth-capped worker. Container nesting costs 8 bytes a level, so an uncapped
/// descent is a stack-overflow abort (SIGABRT) from a small file — see
/// `odraw::MAX_RECORD_DEPTH`.
fn collect_text_strings_at(
    data: &[u8],
    start: usize,
    end: usize,
    out: &mut Vec<String>,
    depth: usize,
) {
    let mut pos = start;
    while let Some((hdr, next)) = parse_header(data, pos, end) {
        if next <= pos {
            break;
        }
        let body = &data[hdr.body_start..hdr.body_end];
        match hdr.rec_type {
            RT_TEXT_CHARS_ATOM => out.push(decode_utf16le(body)),
            RT_TEXT_BYTES_ATOM => out.push(decode_ansi(body)),
            _ => {
                if hdr.rec_ver == REC_VER_CONTAINER
                    && depth < crate::formats::odraw::MAX_RECORD_DEPTH
                {
                    collect_text_strings_at(data, hdr.body_start, hdr.body_end, out, depth + 1);
                }
            }
        }
        pos = next;
    }
}

#[cfg(test)]
mod ansi_tests {
    /// `TextBytesAtom` bytes are the ANSI code page, not Latin-1.
    ///
    /// Decoding them as Latin-1 put PowerPoint's autocorrect punctuation into
    /// the C1 control range, and `split_runs` deletes control characters — so
    /// the glyphs were removed mid-word with no trace. "don\x92t" came out
    /// "dont".
    #[test]
    fn curly_punctuation_survives_instead_of_being_deleted() {
        let raw = b"don\x92t \x93quote\x94 dash\x97here \x85ellipsis";
        let runs = super::split_runs(&super::decode_ansi(raw));
        let text = runs.join(" ");
        assert!(text.contains("don\u{2019}t"), "apostrophe lost: {text:?}");
        assert!(
            text.contains("\u{201C}quote\u{201D}"),
            "curly quotes lost: {text:?}"
        );
        assert!(text.contains("dash\u{2014}here"), "em dash lost: {text:?}");
        assert!(text.contains("\u{2026}ellipsis"), "ellipsis lost: {text:?}");
        assert!(
            !text.contains("dont"),
            "the deleted-glyph shape is back: {text:?}"
        );
    }

    /// Plain ASCII must be byte-identical to before — that is what keeps this
    /// from moving any real fixture.
    #[test]
    fn ascii_is_unchanged() {
        let raw = b"Plain ASCII text\rSecond paragraph here";
        let runs = super::split_runs(&super::decode_ansi(raw));
        assert_eq!(runs, vec!["Plain ASCII text", "Second paragraph here"]);
    }
}
