//! Legacy PowerPoint binary (`.ppt`, OLE/CFB) chunking. Reuses the `.doc`
//! paragraph chunkers and metadata on paragraphs extracted from the PowerPoint
//! Document stream.

pub mod cfb_reader;
mod drawing;
pub mod images;
mod persist;
pub mod records;
pub mod structural;
pub mod text_extractor;
pub mod to_markdown;

use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::formats::doc::context::block_pages;
use crate::formats::doc::structural::ChunkRecord;
use crate::formats::doc::structural::{
    build_page_aware_chunks, build_section_chunks, build_semantic_chunks, build_sentence_chunks,
    build_sliding_window_chunks, build_structural_chunks,
};
use crate::formats::doc::text_extractor::{DocParagraph, ParagraphType};
use crate::options::validate_mode_args;
use crate::options::{ChunkMode, ChunkOptions};
use crate::shared::{cover, PageSpan};
use structural::{load_ppt_paragraphs, validate_ppt_path};

/// Slide titles by 0-based ordinal: the first heading paragraph of each slide,
/// matching how `text_extractor` classifies a slide's title placeholder.
pub(super) fn slide_titles(
    stream_paragraphs: &[DocParagraph],
) -> std::collections::HashMap<usize, String> {
    let mut titles = std::collections::HashMap::new();
    for p in stream_paragraphs {
        let Some(idx) = p.page_index else { continue };
        if matches!(p.paragraph_type, ParagraphType::Heading(_)) && !p.content.trim().is_empty() {
            titles
                .entry(idx)
                .or_insert_with(|| p.content.trim().to_string());
        }
    }
    titles
}

/// `.ppt`'s own chunk metadata.
///
/// It used to borrow `.doc`'s `records_to_chunks` wholesale, which meant a
/// presentation described itself in document vocabulary — no `slide_number`,
/// no `slide_title`, no `document_metadata` — while `.pptx` had all three
/// (TECH_DEBT #18). `page_number` is kept alongside `slide_number` because it
/// is the shipped key and they mean the same thing for a deck.
/// Slide titles by ordinal plus the deck's slide count — the document-level
/// facts every `.ppt` chunk repeats.
pub(super) struct DeckInfo {
    titles: std::collections::HashMap<usize, String>,
    total_slides: usize,
    /// The slides of each structured-document block.
    slides: std::collections::HashMap<usize, PageSpan>,
    /// The structured-document blocks that hold a hidden shape's text.
    hidden: std::collections::HashSet<usize>,
}

impl DeckInfo {
    pub(super) fn of(paragraphs: &[DocParagraph], live_total: Option<usize>) -> Self {
        DeckInfo {
            titles: slide_titles(paragraphs),
            slides: block_pages(paragraphs),
            hidden: hidden_blocks(paragraphs),
            // The live slide list is the true denominator; the paragraph
            // derivation undercounts when a trailing slide carries no text.
            total_slides: live_total.unwrap_or_else(|| {
                paragraphs
                    .iter()
                    .filter_map(|p| p.page_index)
                    .max()
                    .map(|m| m + 1)
                    .unwrap_or(0)
            }),
        }
    }

    /// The metadata every `.ppt` text chunk carries, on the plain path and the
    /// `_with_images` path alike — building it twice is how the `.pptx` error
    /// prefix in [#79](TECH_DEBT.md) survived on one path only.
    pub(super) fn chunk_metadata(
        &self,
        source: &str,
        record: &ChunkRecord,
        chunk_index: usize,
        total: usize,
    ) -> serde_json::Value {
        let ctx = &record.context;
        let slide_number = ctx.page_number;
        let mut metadata = serde_json::json!({
            "source": crate::shared::file_name(source),
            "chunk_index": chunk_index,
            "total_chunks": total,
            "blocks": record.blocks,
            "paragraph_type": record.paragraph_type,
            "heading_level": record.heading_level,
            "page_number": slide_number,
            "slide_number": slide_number,
            "slide_title": slide_number.and_then(|n| self.titles.get(&(n - 1)).cloned()),
            // A deck's breadcrumb is its slide titles, which is what the shared
            // builders' heading stack tracks (TECH_DEBT #12).
            "section_heading": ctx.section_heading,
            "section_heading_level": ctx.section_heading_level,
            "heading_path": ctx.heading_path_string(),
            "document_metadata": {
                "source_type": "ppt",
                "total_slides": self.total_slides,
            },
        });
        // `slide_number` is where the chunk starts; say so when it runs on.
        let ids = record.blocks.iter();
        let span = cover(ids.filter_map(|id| self.slides.get(id).copied()));
        if let Some((first, last)) = span.filter(|(first, last)| first < last) {
            metadata["slide_range"] = serde_json::json!([first, last]);
        }
        if record.blocks.iter().any(|id| self.hidden.contains(id)) {
            metadata["has_hidden_text"] = true.into();
        }
        metadata
    }
}

fn hidden_blocks(paragraphs: &[DocParagraph]) -> std::collections::HashSet<usize> {
    if !paragraphs.iter().any(|p| p.hidden) {
        return Default::default();
    }
    let positioned = crate::formats::doc::context::position(paragraphs.to_vec());
    let hidden = positioned.iter().filter(|p| p.paragraph.hidden);
    hidden.map(|p| p.json_id).collect()
}

fn ppt_records_to_chunks(
    source: &str,
    records: Vec<ChunkRecord>,
    paragraphs: &[DocParagraph],
    live_total: Option<usize>,
) -> Vec<Chunk> {
    let deck = DeckInfo::of(paragraphs, live_total);
    let total = records.len();
    records
        .into_iter()
        .map(|c| {
            let metadata = deck.chunk_metadata(source, &c, c.chunk_index, total);
            Chunk::new(c.content, c.content_type, metadata)
        })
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
    validate_ppt_path(file_path).map_err(ChunkError::InvalidArg)?;
    validate_mode_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let (paragraphs, live_total) = load_ppt_paragraphs(file_path).map_err(ChunkError::Parse)?;
    let records = build_by_mode(
        paragraphs.clone(),
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    Ok(ppt_records_to_chunks(
        file_path,
        records,
        &paragraphs,
        live_total,
    ))
}

fn build_by_mode(
    paragraphs: Vec<crate::formats::doc::text_extractor::DocParagraph>,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<crate::formats::doc::structural::ChunkRecord>> {
    Ok(match mode {
        "default" | "structural" => build_structural_chunks(paragraphs),
        "section" => build_section_chunks(paragraphs),
        "semantic" => build_semantic_chunks(paragraphs),
        "sentence" => build_sentence_chunks(paragraphs, sentences_per_chunk),
        "page_aware" => build_page_aware_chunks(paragraphs, paragraphs_per_page),
        "sliding_window" => build_sliding_window_chunks(paragraphs, window_size, overlap),
        other => return Err(ChunkError::InvalidArg(format!("Unknown PPT mode: {other}"))),
    })
}

/// No-filesystem entry (wasm/browser).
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
    let (paragraphs, live_total) =
        structural::load_ppt_paragraphs_bytes(data).map_err(ChunkError::Parse)?;
    let records = build_by_mode(
        paragraphs.clone(),
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    Ok(ppt_records_to_chunks(
        source,
        records,
        &paragraphs,
        live_total,
    ))
}

pub fn to_markdown_from_bytes(data: &[u8]) -> Result<String> {
    let (paragraphs, _live_total) =
        structural::load_ppt_paragraphs_bytes(data).map_err(ChunkError::Parse)?;
    Ok(crate::formats::doc::to_markdown::render_paragraphs_markdown(paragraphs))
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
                "PPT does not support mode '{}'",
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
    validate_ppt_path(file_path).map_err(ChunkError::InvalidArg)?;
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
        other => return Err(ChunkError::InvalidArg(format!("Unknown PPT mode: {other}"))),
    };
    res.map_err(ChunkError::Parse)
}

pub fn to_markdown(file_path: &str) -> Result<String> {
    validate_ppt_path(file_path).map_err(ChunkError::InvalidArg)?;
    let (paragraphs, _live_total) = load_ppt_paragraphs(file_path).map_err(ChunkError::Parse)?;
    Ok(crate::formats::doc::to_markdown::render_paragraphs_markdown(paragraphs))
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
        other => return Err(ChunkError::InvalidArg(format!("Unknown PPT mode: {other}"))),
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
    let (paragraphs, live_total) =
        structural::load_ppt_paragraphs_bytes(data).map_err(ChunkError::Parse)?;
    let mut doc = crate::formats::doc::json::document(&paragraphs, source, "ppt", live_total);
    // Without a live slide list the slides have no records, and notes live in
    // them: make records up to the last slide that has text or notes.
    if live_total.is_none() && paragraphs.iter().any(|p| p.notes) {
        let last = paragraphs.iter().filter_map(|p| p.page_index).max();
        doc.annotations.slides = (0..=last.unwrap_or(0))
            .map(|i| crate::document::Slide {
                number: i as u32 + 1,
                notes: paragraphs
                    .iter()
                    .find(|p| p.notes && p.page_index == Some(i))
                    .map(|p| {
                        let label = crate::formats::doc::text_extractor::NOTES_LABEL;
                        p.content.trim_start_matches(label).to_string()
                    }),
                ..Default::default()
            })
            .collect();
    }
    Ok(crate::formats::doc::json::with_properties(doc, data))
}

/// Chunk a `.ppt` structured document as [`chunk_from_bytes`] chunks the file.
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
    let (paragraphs, live_total, source) = crate::formats::doc::json::paragraphs(doc);
    let records = build_by_mode(
        paragraphs.clone(),
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    Ok(ppt_records_to_chunks(
        &source,
        records,
        &paragraphs,
        live_total,
    ))
}
