//! HTML / HTM chunking with its own block parser + Markdown conversion.

pub mod common;
pub(crate) mod encoding;
pub mod images;
pub(crate) mod json;
pub(crate) mod lower;
pub(crate) mod page_aware;
pub(crate) mod section;
pub(crate) mod semantic;
pub(crate) mod sentence;
pub(crate) mod sliding_window;
pub(crate) mod structural;
pub mod to_markdown;

use std::fs;

use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::options::{ChunkMode, ChunkOptions};
use common::ChunkRecordInput;
use encoding::decode_html;
use images::collect_html_images;
use to_markdown::html_to_markdown_str;

fn ensure_html(file_path: &str) -> Result<()> {
    let lower = file_path.to_ascii_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        Ok(())
    } else {
        Err(ChunkError::InvalidArg(format!(
            "Expected .html or .htm file path, got: {file_path}"
        )))
    }
}

fn records_to_chunks(records: Vec<ChunkRecordInput>) -> Vec<Chunk> {
    records
        .into_iter()
        .map(|r| Chunk::new(r.content, r.content_type.as_str(), r.metadata))
        .collect()
}

fn build_records(
    bytes: &[u8],
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<ChunkRecordInput>> {
    let normalized = if mode == "default" {
        "structural"
    } else {
        mode
    };
    crate::options::validate_mode_args(
        normalized,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    if !matches!(
        normalized,
        "structural" | "section" | "semantic" | "sentence" | "page_aware" | "sliding_window"
    ) {
        return Err(ChunkError::InvalidArg(format!(
            "Unknown HTML mode: {normalized}"
        )));
    }
    records_from_blocks(
        blocks_of(bytes),
        normalized,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
    .map_err(ChunkError::Parse)
}

/// What every HTML mode and the markdown read: the text decoded, comments
/// removed, parsed into blocks. Blank text has none.
pub(crate) fn blocks_of(bytes: &[u8]) -> Vec<common::HtmlBlock> {
    let text = decode_html(bytes);
    if text.trim().is_empty() {
        return Vec::new();
    }
    let mut blocks = common::parse_page(&text);
    number(&mut blocks, 0);
    blocks
}

/// Give blocks the ids `json::Builder` gives them, from `next` on: one each,
/// and a list's items, or a table's cell images, take the ids after its own.
/// Returns the next id.
pub(crate) fn number(blocks: &mut [common::HtmlBlock], mut next: usize) -> usize {
    for b in blocks {
        b.id = next;
        next += 1 + match b.block_type {
            common::HtmlBlockType::List => b.content.split('\n').count(),
            common::HtmlBlockType::Table => b.images.len(),
            _ => 0,
        };
    }
    next
}

/// One dispatch over parsed blocks — from the file, or from a JSON document.
/// `mode` is already normalised and checked. Every record's metadata gains
/// `blocks`, the ids of the blocks it holds.
pub(crate) fn records_from_blocks(
    blocks: Vec<common::HtmlBlock>,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> std::result::Result<Vec<ChunkRecordInput>, String> {
    // Here, not in the parser: the markdown and the JSON keep a block whole.
    // A table or a code block is cut only over the limit on any chunk, prose
    // over the usual one.
    let blocks = blocks
        .into_iter()
        .filter(|b| b.block_type != common::HtmlBlockType::Image)
        .flat_map(|mut b| {
            common::number_lines(&mut b);
            let parts = match b.block_type {
                common::HtmlBlockType::Table | common::HtmlBlockType::Code => {
                    crate::shared::cap_block(&b.content)
                }
                _ if b.content.chars().count() <= common::MAX_CHUNK_CHARS => {
                    vec![b.content.clone()]
                }
                _ => crate::shared::split_block_on_lines_and_sentences(
                    &b.content,
                    common::MAX_CHUNK_CHARS,
                ),
            };
            parts.into_iter().map(move |content| common::HtmlBlock {
                content,
                images: Vec::new(),
                markers: Vec::new(),
                ..b
            })
        })
        .collect::<Vec<common::HtmlBlock>>();
    let regions: std::collections::HashMap<usize, &str> = blocks
        .iter()
        .filter_map(|b| Some((b.id, b.region?)))
        .collect();
    let mut records = match mode {
        "section" => section::build_section_chunks(blocks),
        "semantic" => semantic::build_semantic_chunks(blocks),
        "sentence" => sentence::build_sentence_chunks(blocks, sentences_per_chunk),
        "page_aware" => page_aware::build_page_aware_chunks(blocks, paragraphs_per_page),
        "sliding_window" => {
            sliding_window::build_sliding_window_chunks(blocks, window_size, overlap)
        }
        _ => structural::build_chunks_from_html_bytes(blocks),
    }?;
    for r in &mut records {
        // No mode puts content and the rest of the page in one chunk, so a
        // chunk that names a region holds nothing else.
        let found: std::collections::BTreeSet<&str> = r
            .blocks
            .iter()
            .filter_map(|id| regions.get(id).copied())
            .collect();
        if !found.is_empty() {
            r.metadata["regions"] = serde_json::json!(found);
        }
        crate::shared::put_blocks(&mut r.metadata, std::mem::take(&mut r.blocks));
    }
    Ok(records)
}

pub fn chunk(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    ensure_html(file_path)?;
    let bytes = fs::read(file_path).map_err(ChunkError::Io)?;
    chunk_from_bytes(
        &bytes,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

/// No-filesystem entry (wasm/browser).
pub fn chunk_from_bytes(
    bytes: &[u8],
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    Ok(records_to_chunks(build_records(
        bytes,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?))
}

/// The structured document for an HTML file (`get_json`).
pub fn to_document_from_bytes(bytes: &[u8]) -> Result<crate::document::Document> {
    Ok(json::document_from_bytes(bytes))
}

/// Chunk an HTML structured document as [`chunk_from_bytes`] chunks the file.
pub fn chunk_document(
    doc: &crate::document::Document,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    let normalized = if mode == "default" {
        "structural"
    } else {
        mode
    };
    crate::options::validate_mode_args(
        normalized,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    if !matches!(
        normalized,
        "structural" | "section" | "semantic" | "sentence" | "page_aware" | "sliding_window"
    ) {
        return Err(ChunkError::InvalidArg(format!(
            "Unknown HTML mode: {normalized}"
        )));
    }
    records_from_blocks(
        lower::html_blocks(&doc.blocks),
        normalized,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
    .map(records_to_chunks)
    .map_err(ChunkError::Parse)
}

/// Markdown for an HTML structured document.
pub fn markdown_from_document(doc: &crate::document::Document) -> String {
    to_markdown::blocks_to_markdown(&lower::html_blocks(&doc.blocks))
}

/// No-filesystem Markdown (wasm/browser).
pub fn to_markdown_from_bytes(bytes: &[u8]) -> Result<String> {
    Ok(html_to_markdown_str(&decode_html(bytes)))
}

pub fn chunk_with_options(file_path: &str, opts: &ChunkOptions) -> Result<Vec<Chunk>> {
    let mode = match opts.mode {
        ChunkMode::Default => "default",
        ChunkMode::Structural => "structural",
        ChunkMode::Section => "section",
        ChunkMode::Semantic => "semantic",
        ChunkMode::Sentence => "sentence",
        ChunkMode::PageAware => "page_aware",
        ChunkMode::SlidingWindow => "sliding_window",
        other => {
            return Err(ChunkError::InvalidArg(format!(
                "HTML does not support mode '{}'",
                other.as_str()
            )))
        }
    };
    chunk(
        file_path,
        mode,
        opts.window_size,
        opts.overlap,
        opts.sentences_per_chunk,
        opts.paragraphs_per_page,
    )
}

pub fn chunk_with_images(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    ensure_html(file_path)?;
    let bytes = fs::read(file_path).map_err(ChunkError::Io)?;
    let html = decode_html(&bytes);
    let text_records = build_records(
        &bytes,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;

    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let image_infos = collect_html_images(&html, file_path, &mut image_out);

    let mut chunks: Vec<Chunk> = image_infos
        .into_iter()
        .map(|info| {
            Chunk::new(
                info.hash_name.clone(),
                "image",
                serde_json::json!({
                    "image_name": info.hash_name,
                    "alt_text": info.alt_text,
                    "document_metadata": { "source_type": "html" }
                }),
            )
        })
        .collect();
    chunks.extend(records_to_chunks(text_records));
    Ok((chunks, image_out))
}

pub fn to_markdown(file_path: &str) -> Result<String> {
    ensure_html(file_path)?;
    // Read bytes, not a String: `read_to_string` rejects any document that is
    // not UTF-8, which is how a windows-1251 page became an `io::Error`.
    let bytes = fs::read(file_path).map_err(ChunkError::Io)?;
    Ok(html_to_markdown_str(&decode_html(&bytes)))
}

pub fn to_markdown_with_images(file_path: &str) -> Result<crate::chunk::MarkdownWithImages> {
    ensure_html(file_path)?;
    let bytes = fs::read(file_path).map_err(ChunkError::Io)?;
    let html = decode_html(&bytes);
    let mut markdown = html_to_markdown_str(&html);
    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let image_infos = collect_html_images(&html, file_path, &mut image_out);
    for info in &image_infos {
        markdown.push_str(&format!("\n\n![]({})", info.hash_name));
    }
    Ok((markdown.trim_start().to_string(), image_out))
}

/// No-filesystem `chunk_with_images` (wasm/browser). Relative-path `<img src>`
/// cannot be resolved without a filesystem; embedded data-URI images still work.
pub fn chunk_with_images_from_bytes(
    bytes: &[u8],
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    let html = decode_html(bytes);
    let text_records = build_records(
        bytes,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let image_infos = collect_html_images(&html, "", &mut image_out);
    let mut chunks: Vec<Chunk> = image_infos.into_iter().map(|info| Chunk::new(info.hash_name.clone(), "image", serde_json::json!({"image_name": info.hash_name, "alt_text": info.alt_text, "document_metadata": {"source_type": "html"}}))).collect();
    chunks.extend(records_to_chunks(text_records));
    Ok((chunks, image_out))
}

pub fn to_markdown_with_images_from_bytes(
    bytes: &[u8],
) -> Result<crate::chunk::MarkdownWithImages> {
    let html = decode_html(bytes);
    let mut markdown = html_to_markdown_str(&html);
    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let image_infos = collect_html_images(&html, "", &mut image_out);
    for info in &image_infos {
        markdown.push_str(&format!("\n\n![]({})", info.hash_name));
    }
    Ok((markdown.trim_start().to_string(), image_out))
}

pub fn stream(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<impl Iterator<Item = Result<Chunk>>> {
    Ok(chunk(
        file_path,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?
    .into_iter()
    .map(Ok))
}
