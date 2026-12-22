use crate::entities::read_event_folding_entities;
use std::collections::HashMap;

use super::source::{Needs, Source};
use std::io::Cursor;

use quick_xml::events::Event as XmlEvent;
use quick_xml::Reader as XmlReader;
use zip::ZipArchive;

use super::common::{
    docx_heading_level, image_placeholder, parse_rels_xml_images, DocxBlock, DocxBlockKind,
};
use super::structural::read_zip_entry;
use super::structural_model::MAX_DOCX_AUX_XML_BYTES;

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
    let value = block.number.as_ref().map(|n| n.value).filter(|&v| v > 0);
    md.line(
        block.num_id.unwrap_or(0),
        block.list_level,
        ordered,
        value,
        text,
    )
}

fn blocks_to_markdown(
    blocks: &[DocxBlock],
    footnote_map: &HashMap<String, String>,
    endnote_map: &HashMap<String, String>,
    rels_map: &HashMap<String, String>,
) -> String {
    let mut out = String::new();
    let mut footnote_queue: Vec<(String, String)> = Vec::new();
    // Counter per (num_id, list_level) for ordered lists.
    let mut list_counters = crate::formats::md::list::MdList::default();
    let mut prev_was_list = false;

    for block in blocks {
        match block.kind {
            DocxBlockKind::Table => {
                if !block.text.trim().is_empty() {
                    if prev_was_list {
                        out.push('\n');
                    }
                    out.push('\n');
                    out.push_str(block.text.trim());
                    out.push_str("\n\n");
                }
                // A pipe table cannot hold a picture: its cells' images follow
                // it, in order, as the chunk modes emit them.
                for (_, alt) in super::image_list::image_slots(block) {
                    out.push_str(&format!("{}\n\n", image_placeholder(alt.as_deref())));
                }
                list_counters.clear();
                prev_was_list = false;
            }
            DocxBlockKind::Paragraph => {
                let raw = block.text.trim();

                if raw.is_empty() && !block.has_drawing {
                    continue;
                }

                // Collect footnote/endnote refs
                for id in &block.footnote_refs {
                    if let Some(t) = footnote_map.get(id) {
                        footnote_queue.push((id.clone(), t.clone()));
                    }
                }
                for id in &block.endnote_refs {
                    if let Some(t) = endnote_map.get(id) {
                        footnote_queue.push((id.clone(), t.clone()));
                    }
                }

                // Apply hyperlink substitutions: replace anchor text with [text](url)
                let text = if !block.hyperlinks.is_empty() {
                    let mut t = raw.to_string();
                    for (anchor, rid) in &block.hyperlinks {
                        if let Some(url) = rels_map.get(rid) {
                            let a = anchor.trim();
                            if !a.is_empty() {
                                t = t.replacen(a, &format!("[{}]({})", a, url), 1);
                            }
                        }
                    }
                    t
                } else {
                    raw.to_string()
                };

                let heading_level =
                    docx_heading_level(block.heading_style.as_deref(), block.outline_level);

                // A heading with no text is only its pictures, rendered below.
                if let Some(level) = heading_level.filter(|_| !text.is_empty()) {
                    if prev_was_list {
                        out.push('\n');
                    }
                    list_counters.clear();
                    let hashes = "#".repeat((level as usize).min(6));
                    out.push_str(&format!("{} {}\n\n", hashes, text));
                    for (_, alt) in super::image_list::image_slots(block) {
                        out.push_str(&format!("{}\n\n", image_placeholder(alt.as_deref())));
                    }
                    prev_was_list = false;
                } else if block.has_drawing {
                    if prev_was_list {
                        out.push('\n');
                    }
                    list_counters.clear();
                    // A paragraph can carry both text and an inline image. This
                    // arm used to emit only the placeholder and discard the
                    // text — while `get_chunks` kept the text and dropped the
                    // marker, so the two paths disagreed about the same
                    // paragraph and each lost something (TECH_DEBT #2).
                    if !text.is_empty() {
                        out.push_str(&format!("{}\n\n", text));
                    }
                    for (_, alt) in super::image_list::image_slots(block) {
                        out.push_str(&format!("{}\n\n", image_placeholder(alt.as_deref())));
                    }
                    prev_was_list = false;
                } else if block.is_list {
                    out.push_str(&list_line(&mut list_counters, block, &text));
                    prev_was_list = true;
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
                    if style_lc.contains("code") || text.contains("```") {
                        out.push_str(&format!("```\n{}\n```\n\n", text));
                    } else {
                        if block.page_break || block.section_break {
                            out.push_str("---\n\n");
                        }
                        out.push_str(&text);
                        out.push_str("\n\n");
                    }
                    prev_was_list = false;
                }
            }
        }
    }

    // Append footnotes/endnotes
    if !footnote_queue.is_empty() {
        out.push_str("---\n\n");
        for (id, text) in &footnote_queue {
            out.push_str(&format!("[^{}]: {}\n", id, text));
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

// Takes the five DOCX aux maps plus the render flags; see `DocxAuxParts`.
#[allow(clippy::too_many_arguments)]
fn blocks_to_markdown_with_images(
    blocks: &[DocxBlock],
    footnote_map: &HashMap<String, String>,
    endnote_map: &HashMap<String, String>,
    rels_map: &HashMap<String, String>,
    image_rids_map: &HashMap<String, String>,
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    image_out: &mut crate::chunk::ExtractedImages,
) -> String {
    let mut out = String::new();
    let mut footnote_queue: Vec<(String, String)> = Vec::new();
    let mut list_counters = crate::formats::md::list::MdList::default();
    let mut prev_was_list = false;

    for block in blocks {
        match block.kind {
            DocxBlockKind::Table => {
                if !block.text.trim().is_empty() {
                    if prev_was_list {
                        out.push('\n');
                    }
                    out.push('\n');
                    out.push_str(block.text.trim());
                    out.push_str("\n\n");
                }
                // A pipe table cannot hold a picture: its cells' images follow
                // it, in order, as the chunk modes emit them.
                for (rid, alt) in super::image_list::image_slots(block) {
                    let name = rid.as_deref().and_then(|rid| {
                        super::image_list::extract_named(rid, image_rids_map, archive, image_out)
                    });
                    match name {
                        Some(name) => out.push_str(&format!("![]({name})\n\n")),
                        None => out.push_str(&format!("{}\n\n", image_placeholder(alt.as_deref()))),
                    }
                }
                list_counters.clear();
                prev_was_list = false;
            }
            DocxBlockKind::Paragraph => {
                let raw = block.text.trim();

                if raw.is_empty() && !block.has_drawing {
                    continue;
                }

                for id in &block.footnote_refs {
                    if let Some(t) = footnote_map.get(id) {
                        footnote_queue.push((id.clone(), t.clone()));
                    }
                }
                for id in &block.endnote_refs {
                    if let Some(t) = endnote_map.get(id) {
                        footnote_queue.push((id.clone(), t.clone()));
                    }
                }

                let text = if !block.hyperlinks.is_empty() {
                    let mut t = raw.to_string();
                    for (anchor, rid) in &block.hyperlinks {
                        if let Some(url) = rels_map.get(rid) {
                            let a = anchor.trim();
                            if !a.is_empty() {
                                t = t.replacen(a, &format!("[{}]({})", a, url), 1);
                            }
                        }
                    }
                    t
                } else {
                    raw.to_string()
                };

                let heading_level =
                    docx_heading_level(block.heading_style.as_deref(), block.outline_level);

                // A heading with no text is only its pictures, rendered below.
                if let Some(level) = heading_level.filter(|_| !text.is_empty()) {
                    if prev_was_list {
                        out.push('\n');
                    }
                    list_counters.clear();
                    let hashes = "#".repeat((level as usize).min(6));
                    out.push_str(&format!("{} {}\n\n", hashes, text));
                    for (rid, alt) in super::image_list::image_slots(block) {
                        let name = rid.as_deref().and_then(|rid| {
                            super::image_list::extract_named(
                                rid,
                                image_rids_map,
                                archive,
                                image_out,
                            )
                        });
                        match name {
                            Some(name) => out.push_str(&format!("![]({name})\n\n")),
                            None => {
                                out.push_str(&format!("{}\n\n", image_placeholder(alt.as_deref())))
                            }
                        }
                    }
                    prev_was_list = false;
                } else if block.has_drawing {
                    if prev_was_list {
                        out.push('\n');
                    }
                    list_counters.clear();
                    // Same as the text-only renderer above: keep the paragraph's
                    // text as well as its image (TECH_DEBT #2).
                    if !text.is_empty() {
                        out.push_str(&format!("{}\n\n", text));
                    }

                    for (rid, alt) in super::image_list::image_slots(block) {
                        let name = rid.as_deref().and_then(|rid| {
                            super::image_list::extract_named(
                                rid,
                                image_rids_map,
                                archive,
                                image_out,
                            )
                        });
                        match name {
                            Some(name) => out.push_str(&format!("![]({name})\n\n")),
                            None => {
                                out.push_str(&format!("{}\n\n", image_placeholder(alt.as_deref())))
                            }
                        }
                    }
                    prev_was_list = false;
                } else if block.is_list {
                    out.push_str(&list_line(&mut list_counters, block, &text));
                    prev_was_list = true;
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
                    if style_lc.contains("code") || text.contains("```") {
                        out.push_str(&format!("```\n{}\n```\n\n", text));
                    } else {
                        if block.page_break || block.section_break {
                            out.push_str("---\n\n");
                        }
                        out.push_str(&text);
                        out.push_str("\n\n");
                    }
                    prev_was_list = false;
                }
            }
        }
    }

    if !footnote_queue.is_empty() {
        out.push_str("---\n\n");
        for (id, text) in &footnote_queue {
            out.push_str(&format!("[^{}]: {}\n", id, text));
        }
        out.push('\n');
    }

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
    let body = blocks_to_markdown(
        &src.blocks,
        &src.aux.footnotes,
        &src.aux.endnotes,
        &src.aux.hyperlinks,
    );
    with_header(&src.aux.md_header, body)
}

fn with_header(header: &str, body: String) -> String {
    if header.is_empty() {
        body
    } else {
        format!("> {header}\n\n{body}")
    }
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
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("Not a valid DOCX zip: {e}"))?;
    let image_rids_map = read_zip_entry(
        &mut archive,
        "word/_rels/document.xml.rels",
        MAX_DOCX_AUX_XML_BYTES,
    )?
    .as_deref()
    .map(parse_rels_xml_images)
    .unwrap_or_default();
    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let body = blocks_to_markdown_with_images(
        &src.blocks,
        &src.aux.footnotes,
        &src.aux.endnotes,
        &src.aux.hyperlinks,
        &image_rids_map,
        &mut archive,
        &mut image_out,
    );
    Ok((with_header(&src.aux.md_header, body), image_out))
}
