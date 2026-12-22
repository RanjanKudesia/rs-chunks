use std::collections::HashSet;

use super::common::{
    classify_prose, html_metadata, split_at_sentences, ChunkRecordInput, ContentType,
    HtmlBlockType, MAX_CHUNK_CHARS, MIN_CHUNK_CHARS,
};

// ── Prose helpers ─────────────────────────────────────────────────────────────

fn flush_prose(
    chunks: &mut Vec<ChunkRecordInput>,
    heading: &Option<String>,
    parts: &mut Vec<String>,
    len: &mut usize,
    ids: &mut Vec<usize>,
) {
    if parts.is_empty() {
        return;
    }
    let content = parts.join("\n").trim().to_string();
    parts.clear();
    *len = 0;
    let blocks = std::mem::take(ids);
    if content.is_empty() {
        return;
    }
    chunks.push(ChunkRecordInput {
        content_type: classify_prose(&content),
        content,
        metadata: html_metadata(heading.clone()),
        blocks,
    });
}

fn merge_short_prose(
    chunks: Vec<ChunkRecordInput>,
    min_chars: usize,
    outside: &HashSet<usize>,
) -> Vec<ChunkRecordInput> {
    let in_region = |c: &ChunkRecordInput| c.blocks.iter().any(|id| outside.contains(id));
    let soft_max = MAX_CHUNK_CHARS + min_chars;
    let mut result: Vec<ChunkRecordInput> = Vec::new();
    for chunk in chunks {
        let is_prose = matches!(
            chunk.content_type,
            ContentType::PlainParagraph
                | ContentType::ShortDisconnectedParagraph
                | ContentType::LongSingleParagraph
        );
        if is_prose && chunk.content.len() < min_chars {
            if let Some(prev) = result.last_mut() {
                let prev_prose = matches!(
                    prev.content_type,
                    ContentType::PlainParagraph
                        | ContentType::ShortDisconnectedParagraph
                        | ContentType::LongSingleParagraph
                );
                if prev_prose
                    && in_region(prev) == in_region(&chunk)
                    && prev.content.len() + chunk.content.len() < soft_max
                {
                    prev.content = format!("{}\n{}", prev.content, chunk.content)
                        .trim()
                        .to_string();
                    prev.content_type = classify_prose(&prev.content);
                    prev.blocks.extend(chunk.blocks);
                    continue;
                }
            }
        }
        result.push(chunk);
    }
    result
}

// ── Core build function ───────────────────────────────────────────────────────

pub fn build_chunks_from_html_bytes(
    blocks: Vec<super::common::HtmlBlock>,
) -> Result<Vec<ChunkRecordInput>, String> {
    let mut chunks = Vec::new();
    let mut current_heading: Option<String> = None;
    let mut prose_parts: Vec<String> = Vec::new();
    let mut prose_len = 0usize;
    let mut prose_ids: Vec<usize> = Vec::new();
    let outside: HashSet<usize> = blocks
        .iter()
        .filter(|b| b.region.is_some())
        .map(|b| b.id)
        .collect();
    let mut in_region = false;

    for block in blocks {
        let idx = block.id;
        if block.region.is_some() != in_region {
            in_region = !in_region;
            flush_prose(
                &mut chunks,
                &current_heading,
                &mut prose_parts,
                &mut prose_len,
                &mut prose_ids,
            );
        }
        match block.block_type {
            HtmlBlockType::Heading => {
                flush_prose(
                    &mut chunks,
                    &current_heading,
                    &mut prose_parts,
                    &mut prose_len,
                    &mut prose_ids,
                );
                current_heading = Some(block.content.clone());
                chunks.push(ChunkRecordInput {
                    content_type: ContentType::HeadingSection,
                    content: block.content,
                    metadata: html_metadata(None),
                    blocks: vec![idx],
                });
            }
            HtmlBlockType::Code => {
                flush_prose(
                    &mut chunks,
                    &current_heading,
                    &mut prose_parts,
                    &mut prose_len,
                    &mut prose_ids,
                );
                chunks.push(ChunkRecordInput {
                    content_type: ContentType::CodeBlock,
                    content: block.content,
                    metadata: html_metadata(current_heading.clone()),
                    blocks: vec![idx],
                });
            }
            HtmlBlockType::Table => {
                flush_prose(
                    &mut chunks,
                    &current_heading,
                    &mut prose_parts,
                    &mut prose_len,
                    &mut prose_ids,
                );
                chunks.push(ChunkRecordInput {
                    content_type: ContentType::Table,
                    content: block.content,
                    metadata: html_metadata(current_heading.clone()),
                    blocks: vec![idx],
                });
            }
            HtmlBlockType::List => {
                flush_prose(
                    &mut chunks,
                    &current_heading,
                    &mut prose_parts,
                    &mut prose_len,
                    &mut prose_ids,
                );
                if !block.content.is_empty() {
                    chunks.push(ChunkRecordInput {
                        content_type: ContentType::BulletNumberedList,
                        content: block.content,
                        metadata: html_metadata(current_heading.clone()),
                        blocks: vec![idx],
                    });
                }
            }
            HtmlBlockType::Image => {}
            HtmlBlockType::Paragraph => {
                if block.content.is_empty() {
                    continue;
                }
                let parts = if block.content.len() > MAX_CHUNK_CHARS {
                    split_at_sentences(&block.content, MAX_CHUNK_CHARS)
                } else {
                    vec![block.content]
                };
                for part in parts {
                    let add = part.len() + 1;
                    if prose_len + add > MAX_CHUNK_CHARS && !prose_parts.is_empty() {
                        flush_prose(
                            &mut chunks,
                            &current_heading,
                            &mut prose_parts,
                            &mut prose_len,
                            &mut prose_ids,
                        );
                    }
                    prose_len += add;
                    prose_parts.push(part);
                    prose_ids.push(idx);
                }
            }
        }
    }
    flush_prose(
        &mut chunks,
        &current_heading,
        &mut prose_parts,
        &mut prose_len,
        &mut prose_ids,
    );
    let chunks = merge_short_prose(chunks, MIN_CHUNK_CHARS, &outside);
    // A document that parsed cleanly but holds no extractable text is EMPTY,
    // not broken: return an empty list rather than an error. Raising here
    // conflated "nothing to chunk" with "could not read this file", and it was
    // inconsistent — docx/ppt/xlsx already returned `[]` for the same condition
    // while txt/html/md raised (TECH_DEBT T6). Structural invalidity still
    // errors: a PPTX with no slides, or a PDF with no text layer, both raise a
    // typed error carrying a remedy.
    Ok(chunks)
}
