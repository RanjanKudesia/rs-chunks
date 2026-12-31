//! The `parse_docx_*` entry points every DOCX mode calls.

use std::io::Cursor;

use zip::ZipArchive;

use super::block_model::{
    docx_heading_level, DocxBlock, DocxBlockKind, IndexedParagraph, PageBreakSignal, ParagraphEvent,
};
use super::images_rels::image_placeholder;
use super::stream_walker::parse_document_xml_blocks_streaming;
use super::xml_text::collapse_whitespace;

/// Parse a `.docx` byte slice into a flat list of paragraphs, flattening
/// tables to a Markdown pipe-table representation and replacing image-only
/// paragraphs with `"[Image]"` (or `"[Image: <alt>]"` when alt text is
/// available). Thin wrapper around
/// [`paragraph_events`] that drops boundary signals and assigns
/// sequential indices.
pub(super) fn indexed_paragraphs(blocks: Vec<DocxBlock>) -> Vec<IndexedParagraph> {
    paragraph_events(blocks)
        .into_iter()
        .enumerate()
        .map(|(index, ev)| IndexedParagraph {
            index,
            text: ev.text,
            is_heading: ev.is_heading,
            heading_level: ev.heading_level,
            is_list: ev.is_list,
            is_table: ev.is_table,
            number_len: ev.number_len,
            json_id: ev.json_id,
        })
        .collect()
}

/// Whitespace-collapsing flavour of the DOCX walker used by
/// `sliding_window`, `sentence` and `page_aware`. Emits one event per
/// paragraph or table that is not only whitespace, along with any `<w:br type="page">` /
/// `<w:sectPr>` boundary signal observed inside the paragraph.
pub(super) fn paragraph_events(blocks: Vec<DocxBlock>) -> Vec<ParagraphEvent> {
    let mut events: Vec<ParagraphEvent> = Vec::with_capacity(blocks.len());

    for block in blocks {
        let heading_level = match block.kind {
            DocxBlockKind::Paragraph => {
                docx_heading_level(block.heading_style.as_deref(), block.outline_level)
            }
            DocxBlockKind::Table => None,
        };
        let is_heading = heading_level.is_some();
        // A paragraph holding only a picture is no list item: the structured
        // document has just the picture, and both sides must agree.
        let is_list = matches!(block.kind, DocxBlockKind::Paragraph)
            && block.is_list
            && !block.text.trim().is_empty();
        let is_table = matches!(block.kind, DocxBlockKind::Table);

        let mut number_len = 0;
        let (text, signal) = match block.kind {
            DocxBlockKind::Paragraph => {
                let collapsed = collapse_whitespace(&block.text);
                let normalized = if !collapsed.is_empty() {
                    let line = crate::list_number::line(block.shown_number(), &collapsed);
                    number_len = line.len() - collapsed.len();
                    line
                } else if block.has_drawing {
                    image_placeholder(block.image_alt.as_deref())
                } else {
                    String::new()
                };

                let signal = if block.page_break {
                    PageBreakSignal::Explicit
                } else if block.section_break {
                    PageBreakSignal::Section
                } else if block.rendered_page_break {
                    PageBreakSignal::Rendered
                } else {
                    PageBreakSignal::None
                };
                (normalized, signal)
            }
            DocxBlockKind::Table => {
                let collapsed = collapse_whitespace(&block.text).trim().to_string();
                (collapsed, PageBreakSignal::None)
            }
        };

        if !text.trim().is_empty() {
            events.push(ParagraphEvent {
                text,
                signal,
                page: block.page,
                is_heading,
                heading_level,
                is_list,
                is_table,
                number_len,
                json_id: block.json_id,
            });
        } else if !matches!(signal, PageBreakSignal::None) {
            // Paragraph has nothing to emit, but it carries a page-break
            // signal that downstream consumers (page_aware) must not lose.
            // Promote the signal onto the most recent emitted event so it
            // still triggers a boundary at the right document position.
            if let Some(last) = events.last_mut() {
                if matches!(last.signal, PageBreakSignal::None) {
                    last.signal = signal;
                }
            }
        }
    }

    events
}

/// Mixed stream item returned by [`parse_docx_paragraph_events_with_images`].
/// Text paragraphs are wrapped in `Para`; image blocks become `Image`
/// regardless of their alt text.
#[derive(Debug, Clone)]
pub(super) enum ParaOrImage {
    Para(ParagraphEvent),
    Image {
        rid: Option<String>,
        alt: Option<String>,
        signal: PageBreakSignal,
    },
}

/// Image-aware variant of [`paragraph_events`].
///
/// Text paragraphs: identical filtering/normalization as the original.
/// Page-break signal promotion for empty paragraphs also works the same.
///
/// Image blocks: always emitted as `ParaOrImage::Image`. The signal is captured in the Image variant so that
/// page_aware mode can detect page breaks on image-carrying paragraphs.
pub(super) fn paragraph_events_with_images(blocks: Vec<DocxBlock>) -> Vec<ParaOrImage> {
    let mut items: Vec<ParaOrImage> = Vec::with_capacity(blocks.len());

    for block in blocks {
        let heading_level = match block.kind {
            DocxBlockKind::Paragraph => {
                docx_heading_level(block.heading_style.as_deref(), block.outline_level)
            }
            DocxBlockKind::Table => None,
        };
        let is_heading = heading_level.is_some();
        // A paragraph holding only a picture is no list item: the structured
        // document has just the picture, and both sides must agree.
        let is_list = matches!(block.kind, DocxBlockKind::Paragraph)
            && block.is_list
            && !block.text.trim().is_empty();

        let signal = if block.page_break {
            PageBreakSignal::Explicit
        } else if block.section_break {
            PageBreakSignal::Section
        } else if block.rendered_page_break {
            PageBreakSignal::Rendered
        } else {
            PageBreakSignal::None
        };

        match block.kind {
            DocxBlockKind::Paragraph => {
                let collapsed = collapse_whitespace(&block.text);
                let mut number_len = 0;
                let normalized = if !collapsed.is_empty() {
                    let line = crate::list_number::line(block.shown_number(), &collapsed);
                    number_len = line.len() - collapsed.len();
                    line
                } else if block.has_drawing {
                    image_placeholder(block.image_alt.as_deref())
                } else {
                    String::new()
                };

                if !normalized.trim().is_empty() {
                    items.push(ParaOrImage::Para(ParagraphEvent {
                        text: normalized,
                        signal,
                        page: block.page,
                        is_heading,
                        heading_level,
                        is_list,
                        is_table: false,
                        number_len,
                        json_id: block.json_id,
                    }));
                } else if !matches!(signal, PageBreakSignal::None) {
                    if let Some(ParaOrImage::Para(last)) = items.last_mut() {
                        if matches!(last.signal, PageBreakSignal::None) {
                            last.signal = signal;
                        }
                    }
                }

                if block.has_drawing {
                    if block.images.is_empty() {
                        // A drawing with no resolvable blip (chart, shape, OLE
                        // object) still counts as one image slot.
                        items.push(ParaOrImage::Image {
                            rid: block.image_rid,
                            alt: block.image_alt,
                            signal,
                        });
                    } else {
                        // One item per blip, so a gallery paragraph yields every
                        // image rather than only its first.
                        for (rid, alt) in block.images {
                            items.push(ParaOrImage::Image {
                                rid: Some(rid),
                                alt: alt.or_else(|| block.image_alt.clone()),
                                signal,
                            });
                        }
                    }
                }
            }
            DocxBlockKind::Table => {
                let collapsed = collapse_whitespace(&block.text).trim().to_string();
                if !collapsed.is_empty() {
                    items.push(ParaOrImage::Para(ParagraphEvent {
                        text: collapsed,
                        signal: PageBreakSignal::None,
                        page: block.page,
                        is_heading: false,
                        heading_level: None,
                        is_list: false,
                        is_table: true,
                        number_len: 0,
                        json_id: block.json_id,
                    }));
                }
                // Pictures inside table cells are content like any other.
                for (rid, alt) in block.images {
                    items.push(ParaOrImage::Image {
                        rid: Some(rid),
                        alt,
                        signal: PageBreakSignal::None,
                    });
                }
            }
        }
    }

    items
}

/// Image-aware variant of [`indexed_paragraphs`].
/// Returns text paragraphs as `Para(ParagraphEvent)` and image blocks
/// as `Image { rid, alt }`. Callers assign indices to Para items only.
pub(super) fn indexed_items_with_images(blocks: Vec<DocxBlock>) -> Vec<ParaOrImage> {
    paragraph_events_with_images(blocks)
}

/// Canonical walker for the body of a DOCX document. Emits one [`DocxBlock`]
/// per `<w:p>` or `<w:tbl>` with the raw text plus every signal the
/// consumers care about (drawings, list markers, heading style, outline
/// level, page/section breaks). No filtering or whitespace normalisation is
/// applied — callers decide what to do.
pub(super) fn parse_docx_blocks(bytes: &[u8]) -> Result<Vec<DocxBlock>, String> {
    parse_docx_blocks_with(bytes, false).map(|walk| walk.blocks)
}

/// The same walk, also capturing the structure the JSON document needs.
/// Separate so chunking never pays for it.
pub(super) fn parse_docx_blocks_rich(bytes: &[u8]) -> Result<Walk, String> {
    parse_docx_blocks_with(bytes, true)
}

/// What one walk yields, with what it read of the package to do so.
pub(super) struct Walk {
    pub blocks: Vec<DocxBlock>,
    /// The page estimate.
    pub pager: super::rich::Pager,
    /// Every section's header/footer references.
    pub sections: Vec<super::sections::SectionRefs>,
    pub parts: super::images_rels::Parts,
    pub styles: super::styles::Styles,
    /// Read only when the walk met a list.
    pub numbering: Option<super::numbering::Numbering>,
}

fn parse_docx_blocks_with(bytes: &[u8], rich: bool) -> Result<Walk, String> {
    let cursor = Cursor::new(bytes);
    let mut archive = crate::formats::zip_limits::open(cursor, "DOCX is not a valid zip archive")?;
    // The JSON reads list markers; the plain walk is only ever reached here
    // by callers that do not.
    blocks_from_archive(&mut archive, rich, rich)
}

/// The walker over an already-open package, so a caller that also needs side
/// parts (source.rs) opens the zip once.
/// `links`: read the main part's link targets, which only the JSON, markdown
/// and semantic chunks count.
pub(super) fn blocks_from_archive<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    rich: bool,
    links: bool,
) -> Result<Walk, String> {
    // Resolve the main part through the package relationship rather than
    // guessing its name; `word/document.xml` is only Word's convention, and a
    // package that names it otherwise is still spec-legal (see
    // `resolve_main_part`).
    let parts = super::images_rels::Parts::read(archive);
    let main_part = &parts.main;
    crate::formats::zip_limits::check_xml_name(main_part)?;
    let styles = super::styles::read(archive, &parts);
    // Link targets, for the walk to count what it copies: only the JSON and
    // markdown write links.
    let links = match rich || links {
        true => {
            let (_, rels) = super::images_rels::rels_path(main_part);
            super::docx_aux::read_zip_entry(archive, &rels, MAX_NUMBERING_BYTES)
                .ok()
                .flatten()
                .as_deref()
                .map(super::to_markdown::parse_rels_xml)
                .unwrap_or_default()
        }
        false => Default::default(),
    };
    let part = archive
        .by_name(main_part)
        .map_err(|_| format!("main document part '{main_part}' not found in DOCX"))?;
    let mut document_xml_file = crate::text_encoding::Utf8Xml::new(part)
        .map_err(|e| format!("Failed to read {main_part}: {e}"))?;

    let (blocks, pager, sections) = if rich {
        parse_document_xml_blocks_streaming::<_, true>(&mut document_xml_file, &styles, &links)?
    } else {
        parse_document_xml_blocks_streaming::<_, false>(&mut document_xml_file, &styles, &links)?
    };
    drop(document_xml_file);
    let blocks = resolve_alt_chunks(archive, main_part, blocks);
    let blocks = resolve_charts(archive, main_part, blocks);
    let mut blocks = join_heading_lines(apply_styles(blocks, &styles));
    let numbering = blocks
        .iter()
        .any(|b| b.is_list || b.num_id.is_some())
        .then(|| read_numbering(archive, &parts));
    if let Some(n) = &numbering {
        blocks = number_paragraphs(blocks, n);
    }
    Ok(Walk {
        blocks,
        pager,
        sections,
        parts,
        styles,
        numbering,
    })
}

pub(super) fn read_numbering<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    parts: &super::images_rels::Parts,
) -> super::numbering::Numbering {
    let part = parts.get("numbering", "word/numbering.xml");
    super::docx_aux::read_zip_entry(archive, part, MAX_NUMBERING_BYTES)
        .ok()
        .flatten()
        .map(|x| super::numbering::Numbering::parse(&x))
        .unwrap_or_default()
}

const MAX_NUMBERING_BYTES: u64 = 10 * 1024 * 1024;

/// Give every list paragraph and numbered heading Word's number, advancing
/// Word's counters in document order exactly as Word does: an empty numbered
/// paragraph still takes a number, a soft-line continuation does not, and a
/// numbered heading advances the counters the list items after it continue
/// from (poi_bug65649: item 1 is a paragraph, items 2–8 are headings).
fn number_paragraphs(
    mut blocks: Vec<DocxBlock>,
    n: &super::numbering::Numbering,
) -> Vec<DocxBlock> {
    use super::block_model::ListNumber;
    let mut counters = super::numbering::Counters::default();
    for b in blocks.iter_mut() {
        // Items in a table's cells count too.
        // ponytail: the cell's text does not show its number; it would have to
        // be written by the table renderer and the JSON's cells.
        for &(id, level) in b.cell_numbers.iter().filter(|c| c.0 != 0) {
            counters.advance(n, id, level);
        }
        if !matches!(b.kind, DocxBlockKind::Paragraph) || b.continuation {
            continue;
        }
        let heading = docx_heading_level(b.heading_style.as_deref(), b.outline_level).is_some();
        if !b.is_list && !heading {
            continue;
        }
        let num = b.num_id.filter(|&id| id != 0);
        let advanced = num.and_then(|id| counters.advance(n, id, b.list_level));
        if b.is_list || advanced.is_some() {
            b.number = Some(ListNumber {
                ordered: super::numbering::is_ordered(n, num, b.heading_style.as_deref()),
                value: advanced.as_ref().and_then(|a| a.1),
                marker: advanced.map(|a| a.0),
            });
        }
    }
    blocks
}

/// Resolve what each paragraph's style means, at the one point every mode's
/// input passes through — so the fix reaches all of them, not just the one a
/// bug report happened to name.
///
/// Only fills gaps: a direct `<w:outlineLvl>` or `<w:numPr>` on the paragraph
/// wins over its style, as the spec requires, and a style ID the existing
/// prefix match already resolves is left alone.
fn apply_styles(mut blocks: Vec<DocxBlock>, styles: &super::styles::Styles) -> Vec<DocxBlock> {
    for b in blocks.iter_mut() {
        if !matches!(b.kind, DocxBlockKind::Paragraph) {
            continue;
        }
        let Some(id) = b.heading_style.clone() else {
            continue;
        };
        let mut is_heading = docx_heading_level(Some(&id), b.outline_level).is_some();
        if !is_heading && b.outline_level.is_none() {
            if let Some(level) = styles.heading_level(&id) {
                b.outline_level = Some(level - 1);
                is_heading = true;
            }
        }
        // A numbered heading ("1.2 Scope") is a heading whose label happens to
        // be generated. Turning it into a list item would trade one bug for
        // another, so style numbering only ever makes a NON-heading a list —
        // but the heading still carries its numbering, because it advances
        // the same Word counters the list items after it continue from.
        if is_heading && b.num_id.is_none() {
            if let Some((num_id, ilvl)) = styles.numbering(&id) {
                b.num_id = Some(num_id);
                b.list_level = ilvl;
            }
        }
        if !is_heading {
            // A list styled by NAME ("ListBullet2") was already flagged by the
            // walker, but without the style's numbering — so its numId and
            // level were missing, and it rendered flat.
            if b.num_id.is_none() {
                if let Some((num_id, ilvl)) = styles.numbering(&id) {
                    b.is_list = true;
                    b.num_id = Some(num_id);
                    b.list_level = ilvl;
                }
            }
            if b.is_list {
                if let Some(depth) = styles.name(&id).and_then(super::styles::list_style_depth) {
                    b.list_level = b.list_level.max(depth);
                }
            }
        }
    }
    // numId 0, its own or its style's: no list and no number, whatever the
    // style's name says.
    for b in blocks.iter_mut().filter(|b| b.num_id == Some(0)) {
        b.num_id = None;
        b.is_list = false;
    }
    // Likewise for numbering written on the paragraph itself (`w:numPr`): a
    // heading stays a heading, never a list item.
    for b in blocks.iter_mut().filter(|b| b.is_list) {
        b.is_list = docx_heading_level(b.heading_style.as_deref(), b.outline_level).is_none();
    }
    blocks
}

/// A line break inside a heading does not make a second heading: its lines
/// are one heading's text, a space between them.
pub(super) fn join_heading_lines(blocks: Vec<DocxBlock>) -> Vec<DocxBlock> {
    let mut out: Vec<DocxBlock> = Vec::with_capacity(blocks.len());
    for b in blocks {
        let heading = b.continuation
            && docx_heading_level(b.heading_style.as_deref(), b.outline_level).is_some();
        match out.last_mut().filter(|_| heading) {
            Some(head) => {
                head.hidden |= b.hidden;
                super::notes::join_line(head, b)
            }
            None => out.push(b),
        }
    }
    out
}

/// The main part's folder and its `Id -> Target` relationships, which are
/// part-relative: `word/document.xml` -> `word/_rels/document.xml.rels`.
fn part_rels<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    main_part: &str,
) -> (String, std::collections::HashMap<String, String>) {
    let (dir, file) = main_part.rsplit_once('/').unwrap_or(("", main_part));
    let rels_path = if dir.is_empty() {
        format!("_rels/{file}.rels")
    } else {
        format!("{dir}/_rels/{file}.rels")
    };
    let rels = super::images_rels::parse_rels_targets(archive, &rels_path);
    (dir.to_string(), rels)
}

/// Cap on one chart part, and on the text all charts of a document may add: a
/// document can point at one large chart any number of times.
const MAX_CHART_BYTES: u64 = 10 * 1024 * 1024;

/// Fill each chart block from its `word/charts/chartN.xml`, each SmartArt one
/// from its `word/diagrams/dataN.xml`. One with no text and no cached data is
/// dropped, leaving its paragraph the placeholder every drawing without a
/// picture gets; one that is read replaces that one.
fn resolve_charts<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    main_part: &str,
    blocks: Vec<DocxBlock>,
) -> Vec<DocxBlock> {
    use crate::document::{Cell, Row};
    use crate::formats::pptx::{chart, diagram};
    if !blocks.iter().any(|b| b.chart.is_some()) {
        return blocks;
    }
    let (dir, rels) = part_rels(archive, main_part);
    let mut read = std::collections::HashMap::new();
    let mut budget = MAX_CHART_BYTES as usize;
    let mut paragraph = 0;
    let mut out: Vec<DocxBlock> = Vec::with_capacity(blocks.len());
    for mut block in blocks {
        let Some(c) = block.chart.as_mut() else {
            if !block.continuation {
                paragraph = out.len();
            }
            out.push(block);
            continue;
        };
        let (texts, rows) = read.entry(c.rid.clone()).or_insert_with(|| {
            let data = rels.get(&c.rid).and_then(|target| {
                let path = crate::formats::pptx::common::resolve_relative_path(&dir, target);
                let bytes = read_capped(archive, &path, MAX_CHART_BYTES)?;
                Some(crate::text_encoding::decode_xml(bytes).into_bytes())
            });
            let Some(data) = data else {
                return (Vec::new(), Vec::new());
            };
            let rows: Vec<Row> = chart::parse_chart_xml(&data)
                .into_iter()
                .enumerate()
                .map(|(r, cells)| Row {
                    before: 0,
                    cells: cells
                        .into_iter()
                        .map(|text| Cell {
                            hidden: false,
                            text,
                            kind: None,
                            colspan: 1,
                            rowspan: 1,
                            value: None,
                            blocks: Vec::new(),
                        })
                        .collect(),
                    header: r == 0,
                })
                .collect();
            // A part is one or the other: each parser finds nothing in the
            // other's.
            let mut texts = chart::parse_chart_titles(&data);
            texts.extend(diagram::parse_diagram_xml(&data));
            (texts, rows)
        });
        if texts.is_empty() && rows.is_empty() {
            continue;
        }
        let (mut text, mut lines) = (String::new(), Vec::new());
        if rows.is_empty() {
            lines = super::lower_table::drawing_lines(c.alt.as_deref(), texts);
        } else {
            text = super::lower_table::chart_text(c.alt.as_deref(), texts, rows);
        }
        let size = text.len() + lines.iter().map(|l| l.len() + 1).sum::<usize>();
        let Some(left) = budget.checked_sub(size) else {
            continue;
        };
        budget = left;
        c.texts = texts.clone();
        c.rows = rows.clone();
        if c.in_paragraph {
            if let Some(p) = out.get_mut(paragraph) {
                c.ends_section = p.section_break;
                p.drawings = p.drawings.saturating_sub(1);
                if p.drawings == 0 && p.images.is_empty() {
                    p.has_drawing = false;
                }
            }
        }
        if rows.is_empty() {
            block.kind = DocxBlockKind::Paragraph;
            let mut follower = block.clone();
            if let Some(c) = follower.chart.as_mut() {
                **c = super::block_model::Chart {
                    follows: true,
                    ..Default::default()
                };
            }
            for (i, line) in lines.into_iter().enumerate() {
                let mut b = if i == 0 { &block } else { &follower }.clone();
                b.text = line;
                out.push(b);
            }
        } else {
            block.text = text;
            out.push(block);
        }
    }
    out
}

/// Cap on one imported altChunk part, matching `MAX_DOCX_AUX_XML_BYTES`.
const MAX_ALT_CHUNK_BYTES: u64 = 10 * 1024 * 1024;

/// Replace each `<w:altChunk>` placeholder with blocks from the part it names.
///
/// The imported part may be HTML, RTF, plain text or another DOCX (§17.17.2.1),
/// so this reaches across to the engine's other readers rather than reimplementing
/// them. A part that is missing, oversized or unreadable drops its placeholder —
/// the same posture every other auxiliary part takes.
///
/// Not recursive: an imported DOCX is read for its text, but any altChunk *it*
/// contains is left alone. Two packages can reference each other, and a depth
/// counter threaded through the archive borrow buys little for a feature with
/// zero real-corpus incidence.
fn resolve_alt_chunks<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    main_part: &str,
    blocks: Vec<DocxBlock>,
) -> Vec<DocxBlock> {
    if !blocks.iter().any(|b| b.alt_chunk_rid.is_some()) {
        return blocks;
    }
    let (dir, rels) = part_rels(archive, main_part);

    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        let Some(rid) = block.alt_chunk_rid.clone() else {
            out.push(block);
            continue;
        };
        let Some(target) = rels.get(&rid) else {
            continue;
        };
        let path = if dir.is_empty() {
            target.clone()
        } else {
            format!("{dir}/{}", target.trim_start_matches("./"))
        };
        let Some(bytes) = read_capped(archive, &path, MAX_ALT_CHUNK_BYTES) else {
            continue;
        };
        for text in imported_text(&path, &bytes) {
            // A paragraph per line: an imported list or table keeps its rows,
            // and the text is held as text typed in Word is.
            for line in super::lower::segments(&text, &[]) {
                let mut b = block.clone();
                b.alt_chunk_rid = None;
                b.text = line;
                out.push(b);
            }
        }
    }
    out
}

fn read_capped<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    path: &str,
    cap: u64,
) -> Option<Vec<u8>> {
    use std::io::Read;
    let f = archive.by_name(path).ok()?;
    if f.size() > cap {
        return None;
    }
    let mut buf = Vec::new();
    f.take(cap).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Convert an imported part to paragraphs, routed by extension.
///
/// `[Content_Types].xml` is the spec-correct discriminator, but the engine has
/// no content-types reader and every producer names these parts by extension.
fn imported_text(path: &str, bytes: &[u8]) -> Vec<String> {
    let lower = path.to_ascii_lowercase();
    let markdown = if lower.ends_with(".html")
        || lower.ends_with(".htm")
        || lower.ends_with(".xhtml")
        || lower.ends_with(".mht")
        || lower.ends_with(".mhtml")
    {
        crate::formats::html::to_markdown_from_bytes(bytes).ok()
    } else if lower.ends_with(".rtf") || bytes.starts_with(b"{\\rtf") {
        crate::formats::rtf::to_markdown_from_bytes(bytes).ok()
    } else if bytes.starts_with(b"PK\x03\x04") {
        // An imported DOCX: read its text, but do not follow its own altChunks.
        parse_docx_blocks(bytes).ok().map(|bs| {
            bs.into_iter()
                .map(|b| b.text)
                .filter(|t| !t.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n\n")
        })
    } else {
        Some(crate::text_encoding::decode_text(bytes).0)
    };
    markdown
        .unwrap_or_default()
        .split("\n\n")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}
