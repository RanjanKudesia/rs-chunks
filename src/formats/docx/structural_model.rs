//! Constants, element model and document parsing for the DOCX
//! structural/default mode.

use std::collections::HashSet;

use crate::shared::{repeated, MAX_REPEATED_BYTES};
use serde_json::{json, Value};
use std::collections::HashMap;

use super::common::{docx_heading_level, image_placeholder, DocxBlock, DocxBlockKind};
use super::provenance::Prov;

pub(super) const MAX_DOCX_AUX_XML_BYTES: u64 = 10 * 1024 * 1024;

/// A paragraph whose visible text length (in bytes) is at or above this
/// threshold is classified as `LongSingleParagraph` and will be split with
/// `semantic_chunks` before emission.
pub(super) const LONG_PARAGRAPH_THRESHOLD: usize = 500;

/// A paragraph whose visible text length (in characters) is strictly below this
/// threshold is classified as `ShortDisconnectedParagraph` and aggregated
/// with neighbouring shorts before emission.
pub(super) const SHORT_PARAGRAPH_THRESHOLD: usize = 80;

/// Whether a paragraph reads as a finished thought rather than a stray
/// fragment.
///
/// The short-paragraph bucket exists to glue captions, labels and stray lines
/// back together. Length alone cannot tell those from a complete sentence in a
/// dense script: `这是一个中文段落，用于测试提取和再生成。` is a whole sentence in
/// 20 characters, and measuring bytes instead only moves the cliff rather than
/// removing it. Ending on sentence-final punctuation is the script-neutral
/// signal — `Figure 3` and `Screen Reader` do not, in any language.
/// Cap on an assembled heading section.
///
/// Matches `MAX_CHUNK_CHARS` in `txt`, `html` and `md`, so a docx section is
/// bounded the same way every other prose format is. Named separately from
/// `docx::section::MAX_SECTION_CHARS`, which caps a different thing in a
/// different mode — one constant serving two bounds would imply they must move
/// together, and they need not.
pub(super) const MAX_SECTION_CHARS: usize = 1200;

fn is_complete_sentence(text: &str) -> bool {
    const SENTENCE_END: [char; 8] = [
        '.', '!', '?', '\u{3002}', '\u{ff01}', '\u{ff1f}', '\u{61f}', '\u{5c3}',
    ];
    let t = text.trim_end_matches(['"', '\'', ')', ']', '\u{201d}', '\u{2019}', ' ']);
    t.chars().count() >= 12 && t.ends_with(SENTENCE_END)
}

/// Maximum target size (in bytes) for one semantic sub-chunk when splitting
/// a long paragraph or image-caption block.
pub(super) const SEMANTIC_SPLIT_MAX_BYTES: usize = 900;

/// Most characters in one chunk of aggregated short disconnected paragraphs.
pub(super) const SHORT_AGGREGATE_CHUNK_SIZE: usize = 700;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ContentType {
    PlainParagraph,
    HeadingSection,
    BulletNumberedList,
    Table,
    MixedContent,
    CodeBlock,
    Image,
    LongSingleParagraph,
    ShortDisconnectedParagraph,
    HeaderFooter,
}

#[derive(Debug, Clone)]
pub(super) struct DocumentElement {
    pub(super) content_type: ContentType,
    pub(super) text: String,
    pub(super) page_number: Option<usize>,
    /// Resolved heading level (1-based, where 1 is the highest) for elements
    /// classified as `HeadingSection`. Computed by
    /// [`docx_heading_level`] from the source paragraph's `<w:pStyle>` and
    /// `<w:outlineLvl>` so the same English / French / German style names
    /// and outline fallback used by the other DOCX chunkers apply here too.
    /// `None` for non-heading elements.
    pub(super) heading_level: Option<u32>,
    /// IDs of footnotes (`word/footnotes.xml`) referenced by this element's
    /// source paragraph, in document order. Empty for elements derived from
    /// tables or paragraphs without any `<w:footnoteReference>`.
    pub(super) footnote_refs: Vec<String>,
    /// IDs of endnotes (`word/endnotes.xml`) referenced by this element's
    /// source paragraph.
    pub(super) endnote_refs: Vec<String>,
    /// Relationship ID (`r:embed`) of the image contained in this element.
    /// `None` for non-image elements or when the rId was not captured.
    pub(super) image_rid: Option<String>,
    /// Alt text of that image's own drawing. Carried rather than re-parsed out
    /// of `text`: when the paragraph also has words, `text` is
    /// "words\n[Image: alt]" and stripping the marker found nothing, so
    /// default/structural reported `alt_text: ""` for every such image.
    pub(super) image_alt: Option<String>,
    pub(super) prov: Prov,
}

#[derive(Debug, Clone)]
pub(super) struct DocParseResult {
    pub(super) elements: Vec<DocumentElement>,
    pub(super) doc_metadata: Value,
    /// `w:id` → resolved footnote text, excluding separator / continuation
    /// auto-entries.
    pub(super) footnote_map: HashMap<String, String>,
    /// `w:id` → resolved endnote text.
    pub(super) endnote_map: HashMap<String, String>,
    pub(super) flags: Flags,
}

/// What the chunks have to say about the header, footer and notes they carry.
#[derive(Debug, Clone, Default)]
pub(super) struct Flags {
    /// The header or footer every chunk carries was cut.
    running_cut: bool,
    running_hidden: bool,
    /// The ids of the footnotes and of the endnotes holding hidden text.
    hidden_notes: [HashSet<String>; 2],
}

/// Before the id of a note whose text there is no more room to copy.
const DROPPED: char = '\u{1}';

/// Set `metadata_truncated` on each chunk whose metadata lacks some of a
/// header, footer or note, and `has_hidden_text` on each that carries hidden
/// text in one.
pub(super) fn flag_carried(chunks: &mut [crate::chunk::Chunk], flags: &Flags) {
    for c in chunks {
        let mut cut = flags.running_cut;
        let mut hidden = flags.running_hidden && c.content_type != "image";
        for (key, hidden_ids) in ["footnotes", "endnotes"].iter().zip(&flags.hidden_notes) {
            let Some(notes) = c.metadata.get_mut(*key).and_then(Value::as_array_mut) else {
                continue;
            };
            let all = notes.len();
            notes.retain(|n| !n["id"].as_str().is_some_and(|id| id.starts_with(DROPPED)));
            cut |= notes.len() < all;
            hidden |= notes
                .iter()
                .any(|n| n["id"].as_str().is_some_and(|id| hidden_ids.contains(id)));
        }
        if cut {
            c.metadata["metadata_truncated"] = true.into();
        }
        if hidden {
            c.metadata["has_hidden_text"] = true.into();
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct ChunkRecordInput {
    pub(super) content_type: ContentType,
    pub(super) content: String,
    pub(super) metadata: Value,
}

impl ContentType {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            ContentType::PlainParagraph => "plain_paragraph",
            ContentType::HeadingSection => "heading",
            ContentType::BulletNumberedList => "bullet_list",
            ContentType::Table => "table",
            ContentType::MixedContent => "mixed_content",
            ContentType::CodeBlock => "code_block",
            ContentType::Image => "image",
            ContentType::LongSingleParagraph => "long_single_paragraph",
            ContentType::ShortDisconnectedParagraph => "short_disconnected_paragraph",
            ContentType::HeaderFooter => "header_footer",
        }
    }
}

pub(super) fn document_from_source(src: super::source::Source) -> DocParseResult {
    let super::source::Source { blocks, aux, .. } = src;
    // Pictures placed in the body, as the JSON counts its image blocks.
    // (Was: every file under word/media/, unused ones included.)
    let image_count: u32 = blocks.iter().map(|b| b.pictures).sum();
    let mut elements = lower_blocks_to_elements(blocks);
    let mut footnote_map = aux.footnotes;
    let mut endnote_map = aux.endnotes;
    // A note's text is copied into the metadata of every chunk that refers to
    // it: past the first, the copies come out of the table cells' allowance.
    let (mut budget, mut seen) = (MAX_REPEATED_BYTES, HashSet::new());
    for element in &mut elements {
        for (map, refs) in [
            (&mut footnote_map, &mut element.footnote_refs),
            (&mut endnote_map, &mut element.endnote_refs),
        ] {
            for id in refs {
                let fits = map.get(id.as_str()).is_none_or(|text| {
                    seen.insert(text.as_ptr()) || repeated(text, &mut budget).is_some()
                });
                if !fits {
                    id.insert(0, DROPPED);
                    map.insert(id.clone(), String::new());
                }
            }
        }
    }
    // The running header and footer are in every chunk's metadata.
    let mut running_cut = false;
    let mut cut = |text| {
        let (text, short) = cut_running(text);
        running_cut |= short;
        text
    };
    let header_text = aux.header_text.map(&mut cut);
    let footer_text = aux.footer_text.map(&mut cut);

    if let Some(header_text) = header_text.clone().filter(|x| !x.trim().is_empty()) {
        elements.push(DocumentElement {
            content_type: ContentType::HeaderFooter,
            text: header_text,
            page_number: None,
            heading_level: None,
            footnote_refs: Vec::new(),
            endnote_refs: Vec::new(),
            image_rid: None,
            image_alt: None,
            prov: Prov::default(),
        });
    }

    if let Some(footer_text) = footer_text.clone().filter(|x| !x.trim().is_empty()) {
        elements.push(DocumentElement {
            content_type: ContentType::HeaderFooter,
            text: footer_text,
            page_number: None,
            heading_level: None,
            footnote_refs: Vec::new(),
            endnote_refs: Vec::new(),
            image_rid: None,
            image_alt: None,
            prov: Prov::default(),
        });
    }

    let doc_metadata = json!({
        "header_text": header_text,
        "footer_text": footer_text,
        "image_count": image_count,
    });

    DocParseResult {
        elements,
        doc_metadata,
        footnote_map,
        endnote_map,
        flags: Flags {
            running_cut,
            running_hidden: aux.running_hidden,
            hidden_notes: [aux.hidden_footnotes, aux.hidden_endnotes],
        },
    }
}

/// Far longer than any header that is printed on a page.
const MAX_RUNNING_BYTES: usize = 16 << 10;

/// The text, and whether it was cut; a cut one ends in ` […]`.
pub(crate) fn cut_running(mut text: String) -> (String, bool) {
    if text.len() <= MAX_RUNNING_BYTES {
        return (text, false);
    }
    let mut end = MAX_RUNNING_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(" [\u{2026}]");
    (text, true)
}

/// Each element is on its block's page (`rich::Pager` with a saved layout,
/// else `page_estimate`); a block without one takes the page before it.
fn lower_blocks_to_elements(raw: Vec<DocxBlock>) -> Vec<DocumentElement> {
    let mut out: Vec<DocumentElement> = Vec::with_capacity(raw.len());
    let mut current_page: usize = 1;
    // Notes referred to where there is no text go with the text before them,
    // or else the text after.
    let mut last_text: Option<usize> = None;
    let mut before_text: [Vec<String>; 2] = Default::default();

    for block in raw {
        current_page = block.page.map_or(current_page, |p| p as usize);
        let block_page = current_page;

        match block.kind {
            DocxBlockKind::Table => {
                let table_text = block.text.trim().to_string();
                if !table_text.is_empty() {
                    out.push(DocumentElement {
                        content_type: ContentType::Table,
                        text: table_text,
                        page_number: Some(block_page),
                        heading_level: None,
                        footnote_refs: block.footnote_refs.clone(),
                        endnote_refs: block.endnote_refs.clone(),
                        image_rid: None,
                        image_alt: None,
                        prov: block.prov(),
                    });
                }
                // Pictures inside table cells are content like any other.
                for (rid, alt) in &block.images {
                    out.push(DocumentElement {
                        content_type: ContentType::Image,
                        text: image_placeholder(alt.as_deref()),
                        page_number: Some(block_page),
                        heading_level: None,
                        footnote_refs: Vec::new(),
                        endnote_refs: Vec::new(),
                        image_rid: Some(rid.clone()),
                        image_alt: alt.clone(),
                        prov: Prov {
                            id: block.json_id,
                            image: None,
                        },
                    });
                }
            }
            DocxBlockKind::Paragraph => {
                let text = block.text.trim().to_string();
                let has_text = !text.is_empty();
                let heading_level =
                    docx_heading_level(block.heading_style.as_deref(), block.outline_level);
                // With no words, a drawing is all there is, whatever the
                // paragraph's style or numbering: as a list item or heading
                // with empty text it was dropped, placeholder and all.
                let content_type = if !has_text && block.has_drawing {
                    ContentType::Image
                } else {
                    classify_paragraph_content(
                        &text,
                        block.heading_style.as_deref(),
                        heading_level,
                        block.is_list,
                        block.has_drawing,
                    )
                };

                if has_text || matches!(content_type, ContentType::Image) {
                    let line = match has_text {
                        true => crate::list_number::line(block.shown_number(), &text),
                        false => text,
                    };
                    let normalized = super::common::text_with_image_marker(
                        line,
                        block.has_drawing,
                        block.image_alt.as_deref(),
                    );
                    out.push(DocumentElement {
                        content_type,
                        text: normalized,
                        page_number: Some(block_page),
                        heading_level: if matches!(content_type, ContentType::HeadingSection) {
                            heading_level
                        } else {
                            None
                        },
                        footnote_refs: block.footnote_refs.clone(),
                        endnote_refs: block.endnote_refs.clone(),
                        image_rid: block.image_rid.clone(),
                        image_alt: block
                            .images
                            .first()
                            .and_then(|(_, a)| a.clone())
                            .or_else(|| block.image_alt.clone()),
                        prov: block.prov(),
                    });

                    // A paragraph can hold a whole gallery, but only its first
                    // blip rides along on the element above — the rest were
                    // dropped. poi_VariousPictures.docx puts five drawings in
                    // one <w:p>, and because the first is an .wmf we cannot
                    // decode, it returned NO images at all.
                    for (k, (rid, alt)) in block.images.iter().enumerate().skip(1) {
                        out.push(DocumentElement {
                            content_type: ContentType::Image,
                            text: image_placeholder(alt.as_deref().or(block.image_alt.as_deref())),
                            page_number: Some(block_page),
                            heading_level: None,
                            footnote_refs: Vec::new(),
                            endnote_refs: Vec::new(),
                            image_rid: Some(rid.clone()),
                            image_alt: alt.clone().or_else(|| block.image_alt.clone()),
                            prov: Prov {
                                id: block.image_id(k),
                                image: None,
                            },
                        });
                    }
                } else if let Some(e) = last_text.and_then(|i| out.get_mut(i)) {
                    e.footnote_refs.extend(block.footnote_refs);
                    e.endnote_refs.extend(block.endnote_refs);
                } else {
                    before_text[0].extend(block.footnote_refs);
                    before_text[1].extend(block.endnote_refs);
                }
            }
        }
        let text = |e: &DocumentElement| !matches!(e.content_type, ContentType::Image);
        let from = last_text.map_or(0, |i| i + 1);
        if let Some(i) = out.iter().skip(from).rposition(text) {
            last_text = Some(from + i);
        }
    }

    let [footnotes, endnotes] = before_text;
    let at = out
        .iter()
        .position(|e| !matches!(e.content_type, ContentType::Image));
    if let Some(e) = out.get_mut(at.unwrap_or(0)) {
        e.footnote_refs.splice(0..0, footnotes);
        e.endnote_refs.splice(0..0, endnotes);
    }

    out
}

fn classify_paragraph_content(
    text: &str,
    style_val: Option<&str>,
    heading_level: Option<u32>,
    is_list: bool,
    has_drawing: bool,
) -> ContentType {
    let style_lc = style_val.map(|s| s.to_ascii_lowercase());
    let is_code = style_lc
        .as_deref()
        .map(|s| s.contains("code"))
        .unwrap_or(false)
        || text.contains("```");

    if heading_level.is_some() {
        ContentType::HeadingSection
    } else if is_list {
        ContentType::BulletNumberedList
    } else if is_code {
        ContentType::CodeBlock
    } else if has_drawing {
        ContentType::Image
    } else if text.len() > LONG_PARAGRAPH_THRESHOLD {
        ContentType::LongSingleParagraph
    } else if text.len() < SHORT_PARAGRAPH_THRESHOLD && !is_complete_sentence(text) {
        ContentType::ShortDisconnectedParagraph
    } else {
        ContentType::PlainParagraph
    }
}
