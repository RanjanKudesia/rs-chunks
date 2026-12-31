//! PowerPoint OOXML (`.pptx` / `.potx` / `.potm` / `.ppsx` / `.ppsm`) chunking.
//! Every mode builds directly from the package bytes.

mod archive;
pub(crate) mod autonum;
pub(crate) mod chart;
mod classify;
pub mod common;
pub(crate) mod diagram;
mod json;
mod lower;
mod md_blocks;
mod md_rels;
mod md_render;
mod md_slide_parse;
mod page_aware;
mod presentation;
mod provenance;
mod section;
mod semantic;
mod sentence;
mod slide_model;
mod slide_walk;
mod slide_xml;
mod sliding_window;
mod source;
mod structural;
mod text_split;
mod to_markdown;
mod xml_util;

use std::fs;

use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::options::{ChunkMode, ChunkOptions};
use common::ChunkRecordInput;

fn ensure_pptx(file_path: &str) -> Result<()> {
    if common::is_pptx_ooxml(file_path) {
        Ok(())
    } else {
        Err(ChunkError::InvalidArg(format!(
            "Expected a PowerPoint OOXML file ({}), got: {file_path}",
            common::pptx_exts_display()
        )))
    }
}

fn to_chunks(records: Vec<ChunkRecordInput>) -> Vec<Chunk> {
    records
        .into_iter()
        .map(|c| Chunk::new(c.content, c.content_type.as_str(), c.metadata))
        .collect()
}

pub fn chunk(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    ensure_pptx(file_path)?;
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
    check_mode(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let src =
        source::Source::from_bytes(bytes, source::Needs::Chunks).map_err(ChunkError::Parse)?;
    chunk_source(
        &src,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

/// Chunk a PowerPoint structured document as [`chunk_from_bytes`] chunks the
/// file it came from.
pub fn chunk_document(
    doc: &crate::document::Document,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    check_mode(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    chunk_source(
        &lower::source(doc),
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

/// Markdown for a PowerPoint structured document, as [`to_markdown_from_bytes`]
/// renders the file it came from.
pub fn markdown_from_document(doc: &crate::document::Document) -> String {
    to_markdown::markdown_from_source(lower::source(doc))
}

/// The mode and its parameters, checked before the file is read.
fn check_mode(
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<()> {
    crate::options::validate_mode_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    match mode {
        "default" | "structural" | "section" | "semantic" | "sentence" | "page_aware"
        | "sliding_window" => Ok(()),
        other => Err(ChunkError::InvalidArg(format!(
            "Unknown PPTX mode: {other}"
        ))),
    }
}

/// Chunk a [`source::Source`] — the one dispatch whether it was read from the
/// file or built from a JSON document.
fn chunk_source(
    src: &source::Source,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    let res = match mode {
        "section" => section::build_section_chunks(src),
        "semantic" => semantic::build_semantic_chunks(src),
        "sentence" => sentence::build_sentence_chunks(src, sentences_per_chunk),
        "page_aware" => page_aware::build_page_aware_chunks(src, paragraphs_per_page),
        "sliding_window" => sliding_window::build_sliding_window_chunks(src, window_size, overlap),
        _ => structural::build_structural_chunks(src),
    };
    res.map(|records| {
        let mut added = 0;
        let mut records: Vec<ChunkRecordInput> = records
            .into_iter()
            .flat_map(|r| {
                let content_type = r.content_type;
                crate::shared::cap_record(r.content, r.metadata, 0, &mut added)
                    .into_iter()
                    .map(move |(content, metadata)| ChunkRecordInput {
                        content_type,
                        content,
                        metadata,
                    })
            })
            .collect();
        provenance::stamp(src, mode, &mut records);
        // After what compares and sizes the text: the numbers were marked.
        for r in &mut records {
            if let std::borrow::Cow::Owned(shown) = crate::list_number::shown(&r.content) {
                r.content = shown;
            }
        }
        let mut chunks = to_chunks(records);
        crate::shared::flag_cut_names(&mut chunks);
        chunks
    })
    .map_err(ChunkError::Parse)
}

/// The structured document for a PowerPoint file (`get_json`).
pub fn to_document_from_bytes(bytes: &[u8]) -> Result<crate::document::Document> {
    json::document_from_bytes(bytes).map_err(ChunkError::Parse)
}

/// No-filesystem Markdown (wasm/browser).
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
                "PPTX does not support mode '{}'",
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

/// Chunk with embedded slide images: image chunks (with slide provenance) first,
/// then text chunks, plus the extracted image bytes.
pub fn chunk_with_images(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    ensure_pptx(file_path)?;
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
    let mut archive = common::open_pptx(bytes).map_err(ChunkError::Parse)?;
    let src = source::Source::from_archive(&mut archive, source::Needs::MarkdownImages)
        .map_err(ChunkError::Parse)?;
    let total_slides = src.slides.len();
    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut seen = crate::formats::zip_limits::Pictures::default();
    // The walker's pictures, as markdown and the JSON see them, so every
    // output names and describes the same images.
    for s in &src.slides {
        for item in &s.walked.items {
            let (alt, rid) = match item {
                slide_walk::Item::Picture {
                    alt,
                    rid: Some(rid),
                } => (alt.clone(), rid),
                slide_walk::Item::Background { rid } => (None, rid),
                _ => continue,
            };
            let Some(name) =
                source::Source::image_of(&mut archive, s, rid, &mut seen, &mut image_out)
            else {
                continue;
            };
            chunks.push(Chunk::new(
                name.clone(),
                "image",
                serde_json::json!({
                    "slide_number": s.number,
                    "image_name": name,
                    "alt_text": alt,
                    "document_metadata": { "source_type": "pptx", "total_slides": total_slides }
                }),
            ));
        }
    }
    chunks.extend(chunk_from_bytes(
        bytes,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?);
    Ok((chunks, image_out))
}

pub fn to_markdown(file_path: &str) -> Result<String> {
    ensure_pptx(file_path)?;
    let bytes = fs::read(file_path).map_err(ChunkError::Io)?;
    to_markdown::to_markdown(&bytes).map_err(ChunkError::Parse)
}

pub fn to_markdown_with_images(file_path: &str) -> Result<crate::chunk::MarkdownWithImages> {
    ensure_pptx(file_path)?;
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
