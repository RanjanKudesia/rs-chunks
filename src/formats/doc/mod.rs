//! Legacy Word binary (`.doc`, OLE/CFB) chunking. All modes load the paragraph
//! list from the WordDocument stream, then build chunks.

pub mod builders;
pub mod cfb_reader;
pub mod context;
pub mod fib;
pub mod images;
pub(crate) mod json;
pub mod loader;
pub mod paragraph_props;
pub mod piece_table;
pub mod structural;
pub mod stylesheet;
pub mod tables;
pub mod text_extractor;
pub mod to_markdown;

use serde_json::json;
use std::collections::HashMap;

use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::options::{ChunkMode, ChunkOptions};
use crate::shared::{cover, PageSpan};
use structural::{
    build_page_aware_chunks, build_section_chunks, build_semantic_chunks, build_sentence_chunks,
    build_sliding_window_chunks, build_structural_chunks, load_doc_paragraphs, validate_doc_path,
    ChunkRecord,
};

/// The metadata every `.doc` text chunk carries.
///
/// Both the plain and the `_with_images` paths go through this. Building the
/// object twice is how [#78](TECH_DEBT.md)/[#79](TECH_DEBT.md) happened —
/// a key added to one path and not the other is invisible to the golden
/// snapshot until someone reads the output by hand.
pub(crate) fn chunk_metadata(
    source: &str,
    record: &ChunkRecord,
    chunk_index: usize,
    total: usize,
    pages: &HashMap<usize, PageSpan>,
) -> serde_json::Value {
    let ctx = &record.context;
    let mut metadata = json!({
        "source": crate::shared::file_name(source),
        "chunk_index": chunk_index,
        "total_chunks": total,
        "blocks": record.blocks,
        "paragraph_type": record.paragraph_type,
        "heading_level": record.heading_level,
        // 1-based hard-page number, or null when the document declares
        // no page breaks at all (TECH_DEBT #11).
        "page_number": ctx.page_number,
        // Section breadcrumbs, list depth and table shape — the DOCX depth
        // `.doc` was missing (TECH_DEBT #12). Each is null when the chunk does
        // not start on that kind of paragraph.
        "section_heading": ctx.section_heading,
        "section_heading_level": ctx.section_heading_level,
        "heading_path": ctx.heading_path_string(),
        "list_level": ctx.list_level,
        "table_rows": ctx.table.map(|t| t.rows),
        "table_columns": ctx.table.map(|t| t.columns),
        "table_cells": ctx.table.map(|t| t.cells),
    });
    // `page_number` is where the chunk starts; say so when it runs on.
    let span = cover(record.blocks.iter().filter_map(|id| pages.get(id).copied()));
    if let Some((start, end)) = span.filter(|(start, end)| start < end) {
        metadata["page_start"] = start.into();
        metadata["page_end"] = end.into();
    }
    metadata
}

pub(crate) fn records_to_chunks(
    file_path: &str,
    records: Vec<ChunkRecord>,
    pages: &HashMap<usize, PageSpan>,
) -> Vec<Chunk> {
    let total = records.len();
    records
        .into_iter()
        .map(|c| {
            let metadata = chunk_metadata(file_path, &c, c.chunk_index, total, pages);
            Chunk::new(c.content, c.content_type, metadata)
        })
        .collect()
}

/// Reject the argument combinations a mode cannot express, *before* any
/// parsing work happens.
///
/// The builders themselves degrade to an empty `Vec` on bad arguments, which
/// silently turns a caller mistake into "this document has no content".
/// py_chunks has always raised instead, and that is the better behaviour, so it
/// moves into the engine rather than staying in the binding
/// (CONSOLIDATION_PLAN.md §4). `.ppt` calls this too — it reuses these builders.
pub(crate) fn validate_mode_args(
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<()> {
    let bad = |m: &str| Err(ChunkError::InvalidArg(m.to_string()));
    match mode {
        "sliding_window" if window_size == 0 => bad("window_size must be greater than 0"),
        "sliding_window" if overlap >= window_size => bad("overlap must be less than window_size"),
        "sentence" if sentences_per_chunk == 0 => bad("sentences_per_chunk must be greater than 0"),
        "page_aware" if paragraphs_per_page == 0 => {
            bad("paragraphs_per_page must be greater than 0")
        }
        _ => Ok(()),
    }
}

pub fn chunk(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    validate_doc_path(file_path).map_err(ChunkError::InvalidArg)?;
    validate_mode_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let paragraphs = load_doc_paragraphs(file_path).map_err(ChunkError::Parse)?;
    let pages = context::block_pages(&paragraphs);
    let records = build_by_mode(
        paragraphs,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    Ok(records_to_chunks(file_path, records, &pages))
}

fn build_by_mode(
    paragraphs: Vec<text_extractor::DocParagraph>,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<ChunkRecord>> {
    Ok(match mode {
        "default" | "structural" => build_structural_chunks(paragraphs),
        "section" => build_section_chunks(paragraphs),
        "semantic" => build_semantic_chunks(paragraphs),
        "sentence" => build_sentence_chunks(paragraphs, sentences_per_chunk),
        "page_aware" => build_page_aware_chunks(paragraphs, paragraphs_per_page),
        "sliding_window" => build_sliding_window_chunks(paragraphs, window_size, overlap),
        other => return Err(ChunkError::InvalidArg(format!("Unknown DOC mode: {other}"))),
    })
}

/// No-filesystem entry (wasm/browser). `source` label is used for the `source`
/// metadata field (pass the filename).
pub fn chunk_from_bytes(
    data: &[u8],
    source: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    validate_mode_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let paragraphs = structural::load_doc_paragraphs_bytes(data).map_err(ChunkError::Parse)?;
    let pages = context::block_pages(&paragraphs);
    let records = build_by_mode(
        paragraphs,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    Ok(records_to_chunks(source, records, &pages))
}

pub fn to_markdown_from_bytes(data: &[u8]) -> Result<String> {
    let paragraphs = structural::load_doc_paragraphs_bytes(data).map_err(ChunkError::Parse)?;
    Ok(to_markdown::render_paragraphs_markdown(paragraphs))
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
                "DOC does not support mode '{}'",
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

/// Chunk with embedded images (ODRAW/blip extraction): image chunks first, then
/// text chunks, with indices renumbered across the combined list.
pub fn chunk_with_images(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    validate_doc_path(file_path).map_err(ChunkError::InvalidArg)?;
    validate_mode_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let res = match mode {
        "default" | "structural" => {
            images::chunk_with_images_impl(file_path, build_structural_chunks)
        }
        "section" => images::chunk_with_images_impl(file_path, build_section_chunks),
        "semantic" => images::chunk_with_images_impl(file_path, build_semantic_chunks),
        "sentence" => images::chunk_with_images_impl(file_path, |p| {
            build_sentence_chunks(p, sentences_per_chunk)
        }),
        "page_aware" => images::chunk_with_images_impl(file_path, |p| {
            build_page_aware_chunks(p, paragraphs_per_page)
        }),
        "sliding_window" => images::chunk_with_images_impl(file_path, |p| {
            build_sliding_window_chunks(p, window_size, overlap)
        }),
        other => return Err(ChunkError::InvalidArg(format!("Unknown DOC mode: {other}"))),
    };
    res.map_err(ChunkError::Parse)
}

pub fn to_markdown(file_path: &str) -> Result<String> {
    validate_doc_path(file_path).map_err(ChunkError::InvalidArg)?;
    let paragraphs = load_doc_paragraphs(file_path).map_err(ChunkError::Parse)?;
    Ok(to_markdown::render_paragraphs_markdown(paragraphs))
}

pub fn to_markdown_with_images(file_path: &str) -> Result<crate::chunk::MarkdownWithImages> {
    to_markdown::to_markdown_with_images(file_path).map_err(ChunkError::Parse)
}

/// No-filesystem `chunk_with_images` (wasm/browser). `filename` is recorded as
/// each chunk's `source`.
pub fn chunk_with_images_from_bytes(
    bytes: &[u8],
    filename: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    validate_mode_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let res = match mode {
        "default" | "structural" => {
            images::chunk_with_images_impl_bytes(bytes, filename, build_structural_chunks)
        }
        "section" => images::chunk_with_images_impl_bytes(bytes, filename, build_section_chunks),
        "semantic" => images::chunk_with_images_impl_bytes(bytes, filename, build_semantic_chunks),
        "sentence" => images::chunk_with_images_impl_bytes(bytes, filename, |p| {
            build_sentence_chunks(p, sentences_per_chunk)
        }),
        "page_aware" => images::chunk_with_images_impl_bytes(bytes, filename, |p| {
            build_page_aware_chunks(p, paragraphs_per_page)
        }),
        "sliding_window" => images::chunk_with_images_impl_bytes(bytes, filename, |p| {
            build_sliding_window_chunks(p, window_size, overlap)
        }),
        other => return Err(ChunkError::InvalidArg(format!("Unknown DOC mode: {other}"))),
    };
    res.map_err(ChunkError::Parse)
}

pub fn to_markdown_with_images_from_bytes(
    bytes: &[u8],
) -> Result<crate::chunk::MarkdownWithImages> {
    to_markdown::to_markdown_with_images_bytes(bytes).map_err(ChunkError::Parse)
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

/// The structured document (`get_json`); `source` is the name chunks report.
pub fn to_document_from_bytes(data: &[u8], source: &str) -> Result<crate::document::Document> {
    let paragraphs = structural::load_doc_paragraphs_bytes(data).map_err(ChunkError::Parse)?;
    let doc = json::document(&paragraphs, source, "doc", None);
    Ok(json::with_properties(doc, data))
}

/// Chunk a `.doc` structured document as [`chunk_from_bytes`] chunks the file.
pub fn chunk_document(
    doc: &crate::document::Document,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    validate_mode_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let (paragraphs, _, source) = json::paragraphs(doc);
    let pages = context::block_pages(&paragraphs);
    let records = build_by_mode(
        paragraphs,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    Ok(records_to_chunks(&source, records, &pages))
}

/// Markdown for a `.doc` / `.ppt` structured document.
pub fn markdown_from_document(doc: &crate::document::Document) -> String {
    to_markdown::render_paragraphs_markdown(json::paragraphs(doc).0)
}
