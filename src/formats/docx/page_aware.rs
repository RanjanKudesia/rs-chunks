use serde_json::{json, Value};

use super::common::{paragraph_events, PageBreakSignal, ParagraphEvent};
use super::provenance::split_ids;
use super::source::{Needs, Source};

const MAX_PAGE_AWARE_CHUNK_CHARS: usize = 2000;

fn page_break_signal_str(signal: PageBreakSignal) -> &'static str {
    match signal {
        PageBreakSignal::Explicit => "explicit",
        PageBreakSignal::Section => "section",
        PageBreakSignal::Rendered => "rendered",
        PageBreakSignal::None => "estimated",
    }
}

#[derive(Debug, Clone)]
struct ChunkRecordInput {
    content: String,
    metadata: Value,
}

fn build_page_aware_chunks(
    events: Vec<ParagraphEvent>,
    paragraphs_per_page: usize,
    layout: bool,
) -> Vec<ChunkRecordInput> {
    if layout {
        return build_layout_pages(events);
    }
    let mut chunks = Vec::new();
    let mut page_number = 1usize;
    let mut page: Vec<ParagraphEvent> = Vec::new();
    for event in events {
        let boundary_signal = match event.signal {
            PageBreakSignal::Explicit => Some(PageBreakSignal::Explicit),
            PageBreakSignal::Section => Some(PageBreakSignal::Section),
            PageBreakSignal::Rendered => Some(PageBreakSignal::Rendered),
            PageBreakSignal::None if page.len() + 1 >= paragraphs_per_page => {
                Some(PageBreakSignal::None)
            }
            PageBreakSignal::None => None,
        };
        page.push(event);
        if let Some(signal) = boundary_signal {
            chunks.extend(page_chunks(&page, page_number, signal));
            page_number += 1;
            page.clear();
        }
    }
    if !page.is_empty() {
        chunks.extend(page_chunks(&page, page_number, PageBreakSignal::None));
    }
    chunks
}

/// Word saved its layout: one group per page `rich::Pager` estimated from
/// Word's own page markers — the page is read, not guessed, so it is never
/// split by paragraph count (the character cap still applies). A page ended
/// by a forced break is `explicit`, by Word's layout `rendered`; the last
/// page, which nothing ends, stays `estimated` as it always has.
fn build_layout_pages(events: Vec<ParagraphEvent>) -> Vec<ChunkRecordInput> {
    let mut chunks = Vec::new();
    let mut page_number = events.first().and_then(|e| e.page).unwrap_or(1);
    let mut page: Vec<ParagraphEvent> = Vec::new();
    for event in events {
        let p = event.page.unwrap_or(page_number);
        if p != page_number && !page.is_empty() {
            let ended = if page.iter().any(|e| e.signal == PageBreakSignal::Explicit) {
                PageBreakSignal::Explicit
            } else {
                PageBreakSignal::Rendered
            };
            chunks.extend(page_chunks(&page, page_number as usize, ended));
            page.clear();
        }
        page_number = p;
        page.push(event);
    }
    if !page.is_empty() {
        chunks.extend(page_chunks(
            &page,
            page_number as usize,
            PageBreakSignal::None,
        ));
    }
    chunks
}

/// One page's chunks, its statistics computed from its events.
fn page_chunks(
    page: &[ParagraphEvent],
    page_number: usize,
    signal: PageBreakSignal,
) -> Vec<ChunkRecordInput> {
    let headings: Vec<Value> = page
        .iter()
        .filter(|e| e.is_heading)
        .map(|e| json!({ "level": e.heading_level, "text": e.text }))
        .collect();
    let section_heading_level = page
        .iter()
        .find(|e| e.is_heading)
        .and_then(|e| e.heading_level);
    let paragraphs: Vec<(usize, &str)> =
        page.iter().map(|e| (e.json_id, e.text.as_str())).collect();
    build_page_chunk(
        &paragraphs,
        page_number,
        signal,
        page.len(),
        &headings,
        section_heading_level,
        page.iter().filter(|e| e.is_list).count(),
        page.iter().filter(|e| e.is_table).count(),
    )
}

// Assembles one chunk from eight already-computed, unrelated values.
#[allow(clippy::too_many_arguments)]
fn build_page_chunk(
    paragraphs: &[(usize, &str)],
    page_number: usize,
    break_type: PageBreakSignal,
    paragraph_count: usize,
    headings: &[Value],
    section_heading_level: Option<u32>,
    list_item_count: usize,
    table_count: usize,
) -> Vec<ChunkRecordInput> {
    let content = paragraphs
        .iter()
        .map(|p| p.1)
        .collect::<Vec<_>>()
        .join("\n\n");
    let pieces = split_page_content(&content, MAX_PAGE_AWARE_CHUNK_CHARS);
    let total = pieces.len();
    let ids = split_ids(paragraphs, &pieces);

    pieces
        .into_iter()
        .zip(ids)
        .enumerate()
        .map(|(idx, (piece, ids))| {
            let mut metadata = json!({
                "page_number": page_number,
                "page_break_type": page_break_signal_str(break_type),
                "paragraph_count": paragraph_count,
                "headings": headings,
                "section_heading_level": section_heading_level,
                "list_item_count": list_item_count,
                "table_count": table_count,
                "document_metadata": {
                    "source_type": "docx"
                }
            });

            if total > 1 {
                if let Some(meta_obj) = metadata.as_object_mut() {
                    meta_obj.insert("chunk_index".to_string(), json!(idx + 1));
                    meta_obj.insert("total_chunks".to_string(), json!(total));
                }
            }

            crate::shared::put_blocks(&mut metadata, ids);
            ChunkRecordInput {
                content: piece,
                metadata,
            }
        })
        .collect()
}

fn split_page_content(text: &str, max_chars: usize) -> Vec<String> {
    if text.len() <= max_chars {
        return vec![text.to_string()];
    }

    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();

    for paragraph in text.split("\n\n") {
        let paragraph = paragraph.trim();
        if paragraph.is_empty() {
            continue;
        }

        if paragraph.len() > max_chars {
            if !current.trim().is_empty() {
                out.push(current.trim().to_string());
                current.clear();
            }
            let mut parts = split_long_text(paragraph, max_chars);
            super::runs::rebalance_emphasis(&mut parts);
            out.extend(parts);
            continue;
        }

        let candidate = if current.is_empty() {
            paragraph.to_string()
        } else {
            format!("{}\n\n{}", current, paragraph)
        };

        if candidate.len() > max_chars {
            if !current.trim().is_empty() {
                out.push(current.trim().to_string());
            }
            current = paragraph.to_string();
        } else {
            current = candidate;
        }
    }

    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }

    if out.is_empty() {
        vec![text.to_string()]
    } else {
        out
    }
}

fn split_long_text(text: &str, max_chars: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();

    for ch in text.chars() {
        if !current.is_empty() && current.len() + ch.len_utf8() > max_chars {
            out.push(current.trim().to_string());
            current.clear();
        }
        current.push(ch);
    }

    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }

    if out.is_empty() {
        vec![text.to_string()]
    } else {
        out
    }
}

pub(super) fn chunk(src: Source, paragraphs_per_page: usize) -> Vec<crate::chunk::Chunk> {
    let layout = src.pagination.as_ref().is_some_and(|p| p.basis == "layout");
    build_page_aware_chunks(paragraph_events(src.blocks), paragraphs_per_page, layout)
        .into_iter()
        .map(|c| crate::chunk::Chunk::new(c.content, "page_aware", c.metadata))
        .collect()
}

pub(super) fn chunk_with_images(
    bytes: &[u8],
    paragraphs_per_page: usize,
) -> Result<crate::chunk::ChunksWithImages, String> {
    let (mut archive, image_rids_map) = super::common::open_docx_archive_with_rids(bytes)?;
    let src = Source::from_bytes(bytes, Needs::Blocks)?;
    let layout = src.pagination.as_ref().is_some_and(|p| p.basis == "layout");
    let items = super::common::paragraph_events_with_images(src.blocks);
    let mut text_events: Vec<ParagraphEvent> = Vec::new();
    let mut image_items: Vec<(Option<String>, Option<String>)> = Vec::new();
    for item in items {
        match item {
            super::common::ParaOrImage::Para(ev) => text_events.push(ev),
            super::common::ParaOrImage::Image { rid, alt, signal } => {
                if !matches!(signal, PageBreakSignal::None) {
                    if let Some(last) = text_events.last_mut() {
                        if matches!(last.signal, PageBreakSignal::None) {
                            last.signal = signal;
                        }
                    }
                }
                image_items.push((rid, alt));
            }
        }
    }
    let text_chunks = build_page_aware_chunks(text_events, paragraphs_per_page, layout);
    let (entries, image_out) =
        super::common::collect_image_chunks_from_items(image_items, &image_rids_map, &mut archive);
    let mut chunks: Vec<crate::chunk::Chunk> = entries
        .into_iter()
        .map(|(n, m)| crate::chunk::Chunk::new(n, "image", m))
        .collect();
    for c in text_chunks {
        chunks.push(crate::chunk::Chunk::new(
            c.content,
            "page_aware",
            c.metadata,
        ));
    }
    Ok((chunks, image_out))
}
