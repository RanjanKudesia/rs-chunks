//! Plain-text (`.txt`) chunking with structure inference.

pub mod common;
mod json;
pub(crate) mod page_aware;
pub(crate) mod section;
pub(crate) mod semantic;
pub(crate) mod sentence;
pub(crate) mod sliding_window;
pub(crate) mod structural;

use std::fs;

use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::options::{ChunkMode, ChunkOptions};
use common::ChunkRecordInput;

fn ensure_txt(file_path: &str) -> Result<()> {
    if file_path.to_ascii_lowercase().ends_with(".txt") {
        Ok(())
    } else {
        Err(ChunkError::InvalidArg(format!(
            "Expected .txt file path, got: {file_path}"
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
            "Unknown TXT mode: {normalized}"
        )));
    }
    records_from_text(
        &crate::text_encoding::decode_text(bytes).0,
        normalized,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
        None,
    )
}

/// One dispatch over the decoded text — from the bytes, or rebuilt from a
/// JSON document. `mode` is already normalised and checked.
fn records_from_text(
    text: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
    origins: Option<&[crate::formats::md::origins::Origin]>,
) -> Result<Vec<ChunkRecordInput>> {
    // Empty input is not a failure: a blank document has nothing to chunk
    // (TECH_DEBT T6).
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let split = common::split_blocks(text);
    let (blocks, ids): (Vec<common::TxtBlock>, Vec<Vec<usize>>) = match origins {
        Some(at) => {
            let (blocks, _) = common::bounded_blocks(split.clone());
            let contents: Vec<&str> = split.iter().map(String::as_str).collect();
            let ids = crate::formats::md::origins::ids_at(
                text,
                &contents,
                blocks.iter().map(|b| (b.source, b.content.as_str())),
                at,
            );
            (blocks, ids)
        }
        None => {
            let (blocks, own) = common::bounded_blocks(split);
            let ids = blocks.iter().map(|b| vec![own[b.source]]).collect();
            (blocks, ids)
        }
    };
    match mode {
        "section" => section::build_section_chunks(blocks),
        "semantic" => semantic::build_semantic_chunks(blocks),
        "sentence" => sentence::build_sentence_chunks(blocks, sentences_per_chunk),
        "page_aware" => page_aware::build_page_aware_chunks(blocks, paragraphs_per_page),
        "sliding_window" => {
            sliding_window::build_sliding_window_chunks(blocks, window_size, overlap)
        }
        _ => structural::build_chunks_from_txt_bytes(blocks),
    }
    .map_err(ChunkError::Parse)
    .map(|mut records| {
        for r in &mut records {
            crate::shared::put_blocks(
                &mut r.metadata,
                r.blocks
                    .iter()
                    .flat_map(|&s| ids[s].iter().copied())
                    .collect(),
            );
        }
        records
    })
}

pub fn chunk(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    ensure_txt(file_path)?;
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

/// No-filesystem entry (wasm/browser + bytes callers).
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

/// No-filesystem Markdown (`.txt` is returned as-is, lossy-UTF8).
/// The structured document for a plain-text file (`get_json`).
pub fn to_document_from_bytes(bytes: &[u8]) -> Result<crate::document::Document> {
    Ok(json::document_from_bytes(bytes))
}

/// Chunk a plain-text structured document as [`chunk_from_bytes`] chunks the
/// file: the blocks' sources joined are its text.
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
            "Unknown TXT mode: {normalized}"
        )));
    }
    let (text, at) = crate::formats::md::lower::body_with_origins(&doc.blocks);
    Ok(records_to_chunks(records_from_text(
        &text,
        normalized,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
        Some(&at),
    )?))
}

/// Markdown for a plain-text structured document: its text.
pub fn markdown_from_document(doc: &crate::document::Document) -> String {
    crate::formats::md::lower::body(&doc.blocks)
}

pub fn to_markdown_from_bytes(bytes: &[u8]) -> Result<String> {
    Ok(crate::text_encoding::decode_text(bytes).0)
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
                "TXT does not support mode '{}'",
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

pub fn to_markdown(file_path: &str) -> Result<String> {
    ensure_txt(file_path)?;
    let bytes = fs::read(file_path).map_err(ChunkError::Io)?;
    Ok(crate::text_encoding::decode_text(&bytes).0)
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
