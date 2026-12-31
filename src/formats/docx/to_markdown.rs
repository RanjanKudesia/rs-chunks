use crate::entities::read_event_folding_entities;
use crate::formats::md::common::fenced;
use std::collections::HashMap;

use super::notes::{Noted, LINK_CLOSE, LINK_OPEN, NOTE};
use super::source::{Aux, Needs, Source};
use crate::formats::md::inline::escape_block_start;
use std::io::Cursor;

use quick_xml::events::Event as XmlEvent;
use quick_xml::Reader as XmlReader;

use super::common::{docx_heading_level, image_placeholder, DocxBlock, DocxBlockKind};

// ── _rels/document.xml.rels parser ───────────────────────────────────────────

/// Parse `word/_rels/document.xml.rels` and return hyperlink map plus header paths.
pub(super) fn parse_rels_xml(xml: &str) -> HashMap<String, String> {
    let mut hyperlinks = HashMap::new();
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();

    loop {
        // Entity references arrive as their own event; fold them back into text.
        let mut spill = String::new();
        let mut is_entity = false;
        match read_event_folding_entities!(reader, &mut buf, &mut spill, &mut is_entity) {
            Ok(XmlEvent::Empty(ref e)) | Ok(XmlEvent::Start(ref e)) => {
                let ename = e.name();
                let ebytes = ename.as_ref();
                let local: &[u8] = ebytes.rsplit(|b| *b == b':').next().unwrap_or(ebytes);
                if local == b"Relationship" {
                    let mut id = String::new();
                    let mut target = String::new();
                    let mut rel_type = String::new();
                    let mut is_external = false;

                    for attr in e.attributes().flatten() {
                        let key = String::from_utf8_lossy(attr.key.as_ref()).to_string();
                        // Attribute values arrive escaped. A hyperlink Target is
                        // rendered straight into `[label](url)`, so skipping the
                        // decode published `&amp;` inside every query string.
                        let val = crate::entities::decode_attr(&attr);
                        match key.as_str() {
                            "Id" => id = val,
                            "Target" => target = val,
                            "Type" => rel_type = val,
                            "TargetMode" if val == "External" => is_external = true,
                            _ => {}
                        }
                    }

                    if rel_type.contains("hyperlink")
                        && is_external
                        && !id.is_empty()
                        && !target.is_empty()
                    {
                        hyperlinks.insert(id, target);
                    }
                }
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    hyperlinks
}

// ── Markdown serialiser ───────────────────────────────────────────────────────

/// One list paragraph as markdown. The number is Word's counter value at the
/// item's level (block.number — markdown can only write decimal markers, so
/// `a.` is 1 and `iv.` is 4); a soft-line continuation stays inside the same
/// item.
fn list_line(md: &mut crate::formats::md::list::MdList, block: &DocxBlock, text: &str) -> String {
    if block.continuation {
        return md.continuation(text);
    }
    let ordered = block.number.as_ref().is_some_and(|n| n.numbered());
    let value = block.number.as_ref().and_then(|n| n.value);
    // One count for all lists: the number is the item's own, and the JSON,
    // which this has to agree with, does not say which list an item is of.
    md.line(
        0,
        block.list_level,
        ordered,
        value,
        // A bullet's glyph is no number.
        block
            .number
            .as_ref()
            .filter(|_| value.is_some())
            .and_then(|n| n.marker.as_deref()),
        text,
    )
}

/// The notes referred to so far, numbered as a reader sees them: footnotes
/// and endnotes apart, each in order of first reference.
// ponytail: a custom mark (`w:customMarkFollows`) is not read; such a note is
// numbered like the rest.
#[derive(Default)]
struct Notes {
    labels: HashMap<(bool, String), String>,
    counts: [usize; 2],
    defs: Vec<String>,
}

impl Notes {
    /// A paragraph block's text with its links and note marks.
    fn written(&mut self, block: &DocxBlock, aux: &Aux) -> String {
        let noted = block.notes.as_deref();
        match noted.and_then(|n| n.marked.as_deref()) {
            Some(marked) => self.write(marked.trim(), noted, aux),
            None => block.text.trim().to_string(),
        }
    }

    fn write(&mut self, marked: &str, noted: Option<&Noted>, aux: &Aux) -> String {
        let mut refs = noted.into_iter().flat_map(|n| &n.refs);
        let mut links = noted.into_iter().flat_map(|n| &n.links);
        let mut url = None;
        let mut out = String::with_capacity(marked.len());
        for c in marked.chars() {
            if c == LINK_OPEN {
                url = links.next().and_then(|key| aux.hyperlinks.get(key));
                if url.is_some() {
                    out.push('[');
                }
                continue;
            }
            if c == LINK_CLOSE {
                if let Some(url) = url.take() {
                    out.push_str(&format!("]({url})"));
                }
                continue;
            }
            if c != NOTE {
                out.push(c);
                continue;
            }
            let Some((end, id)) = refs.next() else {
                continue;
            };
            let map = if *end { &aux.endnotes } else { &aux.footnotes };
            let Some(text) = map.get(id) else {
                continue;
            };
            let key = (*end, id.clone());
            let label = self.labels.entry(key).or_insert_with(|| {
                self.counts[usize::from(*end)] += 1;
                let e = if *end { "e" } else { "" };
                let label = format!("[^{e}{}]", self.counts[usize::from(*end)]);
                // A note's further lines are indented, to stay part of it.
                let text = text.replace('\n', "\n    ");
                self.defs
                    .push(format!("{label}: {}", escape_block_start(&text)));
                label
            });
            out.push_str(label);
        }
        out
    }
}

/// The lines of one paragraph, apart but not paragraphs.
fn hard_breaks(text: &str) -> String {
    text.replace('\n', "  \n")
}

/// `picture` writes one image slot: its relationship id and alt text.
fn blocks_to_markdown(
    blocks: &[DocxBlock],
    aux: &Aux,
    picture: &mut dyn FnMut(Option<&str>, Option<&str>) -> String,
) -> String {
    let mut out = String::new();
    let mut notes = Notes::default();
    // Counter per (num_id, list_level) for ordered lists.
    let mut list_counters = crate::formats::md::list::MdList::default();
    let mut prev_was_list = false;

    let mut rest = blocks.iter().peekable();
    while let Some(block) = rest.next() {
        match block.kind {
            DocxBlockKind::Table => {
                if !block.text.trim().is_empty() {
                    if prev_was_list {
                        out.push('\n');
                    }
                    out.push('\n');
                    let noted = block.notes.as_deref();
                    match noted.and_then(|n| n.marked.as_deref()) {
                        Some(marked) => out.push_str(&notes.write(marked.trim(), noted, aux)),
                        None => out.push_str(block.text.trim()),
                    }
                    out.push_str("\n\n");
                }
                // A pipe table cannot hold a picture: its cells' images follow
                // it, in order, as the chunk modes emit them.
                for (rid, alt) in super::image_list::image_slots(block) {
                    out.push_str(&picture(rid.as_deref(), alt.as_deref()));
                }
                list_counters.clear();
                prev_was_list = false;
            }
            DocxBlockKind::Paragraph => {
                let mut raw_text = block.text.trim().to_string();
                let mut raw = notes.written(block, aux);
                // A heading with no words of its own is none.
                let heading_level =
                    docx_heading_level(block.heading_style.as_deref(), block.outline_level)
                        .filter(|_| !block.text.trim().is_empty());
                if raw.is_empty() && !block.has_drawing {
                    continue;
                }
                // The lines after a line break are more of this paragraph (a
                // heading's are joined already, a list item keeps them apart).
                if !block.is_list && heading_level.is_none() {
                    while let Some(line) = rest.next_if(|b| {
                        b.kind == DocxBlockKind::Paragraph && b.continuation && !b.is_list
                    }) {
                        raw_text = format!("{raw_text}\n{}", line.text.trim());
                        raw = format!("{raw}\n{}", notes.written(line, aux));
                    }
                }

                // Outside a heading, text that would open a block is escaped.
                let text = match heading_level {
                    Some(_) if raw.is_empty() => raw,
                    Some(_) => crate::list_number::line(block.shown_number(), &raw),
                    None => escape_block_start(&raw).into_owned(),
                };

                // A heading with no text is only its pictures, rendered below.
                if let Some(level) = heading_level.filter(|_| !text.is_empty()) {
                    if prev_was_list {
                        out.push('\n');
                    }
                    // Nothing after a heading is under an item before it.
                    list_counters = Default::default();
                    let hashes = "#".repeat((level as usize).min(6));
                    out.push_str(&format!("{} {}\n\n", hashes, text));
                    for (rid, alt) in super::image_list::image_slots(block) {
                        out.push_str(&picture(rid.as_deref(), alt.as_deref()));
                    }
                    prev_was_list = false;
                } else if block.is_list {
                    // A list item stays one with pictures: they follow as its
                    // further paragraphs, or stand on its line where it has
                    // no words.
                    let mut pictures = super::image_list::image_slots(block)
                        .into_iter()
                        .map(|(rid, alt)| picture(rid.as_deref(), alt.as_deref()));
                    let mut text = text;
                    if text.is_empty() {
                        text = pictures.next().unwrap_or_default().trim_end().to_string();
                    }
                    out.push_str(&list_line(&mut list_counters, block, &text));
                    for p in pictures {
                        let level = block.list_level;
                        out.push_str(&list_counters.paragraph(level, p.trim_end()));
                    }
                    prev_was_list = true;
                } else if block.has_drawing {
                    if prev_was_list {
                        out.push('\n');
                    }
                    list_counters.clear();
                    // A paragraph can carry both text and an inline image. This
                    // arm used to emit only the placeholder and discard the
                    // text — while `get_chunks` kept the text and dropped the
                    // marker, so the two paths disagreed about the same
                    // paragraph and each lost something.
                    if !text.is_empty() {
                        out.push_str(&format!("{}\n\n", hard_breaks(&text)));
                    }
                    for (rid, alt) in super::image_list::image_slots(block) {
                        out.push_str(&picture(rid.as_deref(), alt.as_deref()));
                    }
                    prev_was_list = false;
                } else {
                    if prev_was_list {
                        out.push('\n');
                    }
                    list_counters.clear();
                    let style_lc = block
                        .heading_style
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if style_lc.contains("code")
                        || (text.contains("```") && !raw_text.starts_with("```"))
                    {
                        out.push_str(&fenced("", &text));
                        out.push_str("\n\n");
                    } else {
                        if block.page_break || block.section_break {
                            out.push_str("---\n\n");
                        }
                        out.push_str(&hard_breaks(&text));
                        out.push_str("\n\n");
                    }
                    prev_was_list = false;
                }
            }
        }
    }

    // Definitions, in the order the text first refers to them.
    if !notes.defs.is_empty() {
        out.push_str("---\n\n");
        for def in &notes.defs {
            out.push_str(def);
            out.push('\n');
        }
        out.push('\n');
    }

    // Collapse excess blank lines
    let mut result = String::with_capacity(out.len());
    let mut blank_count = 0u32;
    for line in out.lines() {
        if line.trim().is_empty() {
            blank_count += 1;
            if blank_count <= 1 {
                result.push('\n');
            }
        } else {
            blank_count = 0;
            result.push_str(line);
            result.push('\n');
        }
    }

    result.trim_end().to_string()
}

// ── PyO3 entry point ──────────────────────────────────────────────────────────

/// Markdown from a [`Source`] — the same function whether the source was read
/// from the file or (`chunk_document`) built from a JSON document.
pub(super) fn markdown_from_source(src: &Source) -> String {
    let body = blocks_to_markdown(&src.blocks, &src.aux, &mut |_, alt| {
        format!("{}\n\n", image_placeholder(alt))
    });
    surround(&src.aux, body)
}

fn surround(aux: &Aux, body: String) -> String {
    with_surrounds(&aux.md_header, &aux.md_footer, &aux.md_comments, body)
}

/// A comment as one quoted line, or nothing for an empty one.
pub(crate) fn comment_quote(label: &str, text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then(|| format!("> **{label}:** {text}"))
}

/// The body between what stands around it: the header line above; below, the
/// footer line and then each comment with its author.
pub(crate) fn with_surrounds(
    header: &str,
    footer: &str,
    comments: &[(Option<String>, String)],
    body: String,
) -> String {
    let quote = |line: &str| (!line.is_empty()).then(|| format!("> {line}"));
    let comments = comments.iter().filter_map(|(author, text)| {
        let by = author.as_ref().map_or(String::new(), |a| format!(" ({a})"));
        comment_quote(&format!("Comment{by}"), text)
    });
    quote(header)
        .into_iter()
        .chain((!body.is_empty()).then_some(body))
        .chain(quote(footer))
        .chain(comments)
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(super) fn to_markdown(bytes: &[u8]) -> Result<String, String> {
    Ok(markdown_from_source(&Source::from_bytes(
        bytes,
        Needs::Markdown,
    )?))
}

/// With images the package itself is needed: the bytes are not in a `Source`.
pub(super) fn to_markdown_with_images(
    bytes: &[u8],
) -> Result<crate::chunk::MarkdownWithImages, String> {
    let src = Source::from_bytes(bytes, Needs::Markdown)?;
    let mut archive = crate::formats::zip_limits::open(Cursor::new(bytes), "Not a valid DOCX zip")?;
    let image_rids_map = super::images_rels::image_rids(&mut archive);
    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let mut seen = crate::formats::zip_limits::Pictures::default();
    let body = blocks_to_markdown(&src.blocks, &src.aux, &mut |rid, alt| {
        let name = rid.and_then(|rid| {
            super::image_list::extract_named(
                rid,
                &image_rids_map,
                &mut archive,
                &mut seen,
                &mut image_out,
            )
        });
        match name {
            Some(name) => format!("![]({name})\n\n"),
            None => format!("{}\n\n", image_placeholder(alt)),
        }
    });
    Ok((surround(&src.aux, body), image_out))
}
