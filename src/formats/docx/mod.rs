//! Word OOXML (`.docx` / `.docm` / `.dotx` / `.dotm`) chunking. Each mode parses
//! the package differently (indexed paragraphs, paragraph events, block tree),
//! then builds chunks — faithful to the reference engine.

mod block_api;
mod block_model;
pub mod common;
mod docx_aux;
mod harvest;
mod image_list;
mod images_rels;
mod json;
mod lower;
mod lower_table;
mod notes;
mod numbering;
mod page_aware;
mod page_estimate;
mod para_state;
mod provenance;
mod rich;
mod section;
mod semantic;
mod sentence;
mod sliding_window;
mod stream_walker;
mod structural;
mod structural_build;
mod structural_build_images;
mod structural_model;
mod structural_text;
mod styles;
mod sym_table;
mod table_render;
use crate::formats::ooxml_runs as runs;
mod sections;
mod source;
mod to_markdown;
pub(crate) use source::{comment_lines, header_line};
pub(crate) use to_markdown::with_surrounds;
mod xml_text;

use std::fs;

use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::options::{ChunkMode, ChunkOptions};

fn ensure_docx(file_path: &str) -> Result<()> {
    if common::is_word_ooxml(file_path) {
        Ok(())
    } else {
        Err(ChunkError::InvalidArg(format!(
            "Expected a Word OOXML file ({}), got: {file_path}",
            common::word_exts_display()
        )))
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
    ensure_docx(file_path)?;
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
    let needs = needs_of(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let src = source::Source::from_bytes(bytes, needs).map_err(ChunkError::Parse)?;
    Ok(chunk_source(
        src,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    ))
}

/// Validate a mode and its parameters before any parsing (as each mode always
/// did), and say which side reads it needs.
fn needs_of(
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<source::Needs> {
    let needs = match mode {
        "default" | "structural" => source::Needs::Structural,
        "section" => source::Needs::Blocks,
        "semantic" => source::Needs::BlocksNumbered,
        "sentence" if sentences_per_chunk == 0 => {
            return Err(ChunkError::InvalidArg(
                "sentences_per_chunk must be greater than 0".into(),
            ))
        }
        "page_aware" if paragraphs_per_page == 0 => {
            return Err(ChunkError::InvalidArg(
                "paragraphs_per_page must be greater than 0".into(),
            ))
        }
        "sliding_window" if window_size == 0 => {
            return Err(ChunkError::InvalidArg(
                "window_size must be greater than 0".into(),
            ))
        }
        "sliding_window" if overlap >= window_size => {
            return Err(ChunkError::InvalidArg(
                "overlap must be less than window_size".into(),
            ))
        }
        "sentence" | "page_aware" | "sliding_window" => source::Needs::Blocks,
        other => {
            return Err(ChunkError::InvalidArg(format!(
                "Unknown DOCX mode: {other}"
            )))
        }
    };
    Ok(needs)
}

/// Chunk a structured document (`get_json`'s output, possibly edited) the
/// way [`chunk_from_bytes`] chunks the file it came from: the same modes over
/// the same block list, built from the document instead of the package.
pub fn chunk_document(
    doc: &crate::document::Document,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    needs_of(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let src = lower::source(doc).map_err(ChunkError::Unsupported)?;
    Ok(chunk_source(
        src,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    ))
}

/// Markdown for a structured document, as [`to_markdown_from_bytes`] renders
/// the file it came from.
pub fn markdown_from_document(doc: &crate::document::Document) -> Result<String> {
    let src = lower::source(doc).map_err(ChunkError::Unsupported)?;
    Ok(to_markdown::markdown_from_source(&src))
}

/// Chunk a [`source::Source`] — the one dispatch whether the source was read
/// from the file or built from a JSON document. `mode` and its parameters are
/// already validated by the caller.
fn chunk_source(
    src: source::Source,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Vec<Chunk> {
    let hidden = common::hidden_ids(&src.blocks);
    let mut chunks = match mode {
        "section" => section::chunk(src),
        "semantic" => semantic::chunk(src),
        "sentence" => sentence::chunk(src, sentences_per_chunk),
        "page_aware" => page_aware::chunk(src, paragraphs_per_page),
        "sliding_window" => sliding_window::chunk(src, window_size, overlap),
        _ => structural::chunk(src),
    };
    common::mark_hidden(&mut chunks, &hidden);
    chunks
}

/// No-filesystem Markdown.
pub fn to_markdown_from_bytes(bytes: &[u8]) -> Result<String> {
    to_markdown::to_markdown(bytes).map_err(ChunkError::Parse)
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
                "DOCX does not support mode '{}'",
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

/// Chunk with embedded images: image chunks (`content_type = "image"`) plus text
/// chunks, and the extracted image bytes. `mode` matches [`chunk`].
pub fn chunk_with_images(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    ensure_docx(file_path)?;
    let bytes = fs::read(file_path).map_err(ChunkError::Io)?;
    chunk_with_images_from_bytes(
        &bytes,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

/// No-filesystem `chunk_with_images` (wasm/browser).
pub fn chunk_with_images_from_bytes(
    bytes: &[u8],
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    let res = match mode {
        "default" | "structural" => structural::chunk_with_images(bytes),
        "section" => section::chunk_with_images(bytes),
        "semantic" => semantic::chunk_with_images(bytes),
        "sentence" => {
            if sentences_per_chunk == 0 {
                return Err(ChunkError::InvalidArg(
                    "sentences_per_chunk must be greater than 0".into(),
                ));
            }
            sentence::chunk_with_images(bytes, sentences_per_chunk)
        }
        "page_aware" => {
            if paragraphs_per_page == 0 {
                return Err(ChunkError::InvalidArg(
                    "paragraphs_per_page must be greater than 0".into(),
                ));
            }
            page_aware::chunk_with_images(bytes, paragraphs_per_page)
        }
        "sliding_window" => {
            if window_size == 0 {
                return Err(ChunkError::InvalidArg(
                    "window_size must be greater than 0".into(),
                ));
            }
            if overlap >= window_size {
                return Err(ChunkError::InvalidArg(
                    "overlap must be less than window_size".into(),
                ));
            }
            sliding_window::chunk_with_images(bytes, window_size, overlap)
        }
        other => {
            return Err(ChunkError::InvalidArg(format!(
                "Unknown DOCX mode: {other}"
            )))
        }
    };
    res.map_err(ChunkError::Parse)
}

pub fn to_markdown(file_path: &str) -> Result<String> {
    ensure_docx(file_path)?;
    let bytes = fs::read(file_path).map_err(ChunkError::Io)?;
    to_markdown::to_markdown(&bytes).map_err(ChunkError::Parse)
}

/// The document as structured data: typed blocks (headings with numbering,
/// lists with real markers, tables as cell grids with colspan/rowspan, images,
/// text boxes), inline formatting spans, properties, and annotations (notes,
/// comments with reply threads, per-section headers and footers).
///
/// The shape is `crate::document::Document`, shared by every format.
pub fn to_document(file_path: &str) -> Result<crate::document::Document> {
    ensure_docx(file_path)?;
    let bytes = fs::read(file_path).map_err(ChunkError::Io)?;
    to_document_from_bytes(&bytes)
}

pub fn to_document_from_bytes(bytes: &[u8]) -> Result<crate::document::Document> {
    json::document_from_bytes(bytes).map_err(ChunkError::Parse)
}

/// [`to_document`] serialised as compact JSON, byte-identical across runs,
/// platforms and bindings.
pub fn to_json(file_path: &str) -> Result<String> {
    to_document(file_path).map(|d| d.to_json())
}

pub fn to_json_from_bytes(bytes: &[u8]) -> Result<String> {
    to_document_from_bytes(bytes).map(|d| d.to_json())
}

pub fn to_markdown_with_images(file_path: &str) -> Result<crate::chunk::MarkdownWithImages> {
    ensure_docx(file_path)?;
    let bytes = fs::read(file_path).map_err(ChunkError::Io)?;
    to_markdown_with_images_from_bytes(&bytes)
}

pub fn to_markdown_with_images_from_bytes(
    bytes: &[u8],
) -> Result<crate::chunk::MarkdownWithImages> {
    to_markdown::to_markdown_with_images(bytes).map_err(ChunkError::Parse)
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
