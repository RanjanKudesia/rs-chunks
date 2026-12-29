//! EPUB chunking: walk the spine (reading order) and reuse the HTML chunker on
//! each content document.

pub mod extract;
mod json;
mod lower;
pub mod package;

use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::options::{self, ChunkMode, ChunkOptions};
use extract::{chunk_package, package_to_markdown};
use package::{parse, EpubPackage};

fn ensure_epub(file_path: &str) -> Result<()> {
    if file_path.to_ascii_lowercase().ends_with(".epub") {
        Ok(())
    } else {
        Err(ChunkError::InvalidArg(format!(
            "Expected .epub file path, got: {file_path}"
        )))
    }
}

const VALID_MODES: &[&str] = &[
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

/// Reject a bad `mode` or an argument the mode cannot use, before any parsing.
///
/// EPUB reuses the HTML builders directly instead of routing through the
/// markdown pipeline, so it never picked up the shared check every other format
/// gets. Worse, `extract::chunk_package` deliberately swallows per-spine-document
/// builder failures with `.unwrap_or_default()` — an image-only cover page must
/// not abort a whole book — so an invalid argument did not surface as an error
/// at all: it produced an **empty chunk list**. A silent wrong answer is worse
/// than a loud one, hence the guard here rather than in the builders.
///
/// Ordering matters: this runs before `load`/`parse`, so the bytes route rejects
/// a bad argument without first spending the parse on it.
fn validate_args(
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<()> {
    if !VALID_MODES.contains(&mode) {
        return Err(ChunkError::InvalidArg(format!(
            "mode must be one of {VALID_MODES:?} for EPUB, got: '{mode}'"
        )));
    }
    options::validate_mode_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

/// The package's images as `(name, path, bytes)`. The name is the file name,
/// numbered where a different image in another folder already has it.
fn named_images(pkg: &EpubPackage) -> Vec<(String, &str, &[u8])> {
    let mut taken = std::collections::HashMap::new();
    // The last number given to each file name.
    let mut last = std::collections::HashMap::new();
    let mut out = Vec::with_capacity(pkg.images.len());
    for (href, bytes) in &pkg.images {
        let file = href.rsplit('/').next().unwrap_or(href);
        let mut name = file.to_string();
        let n = last.entry(file).or_insert(1);
        while taken.get(&name).is_some_and(|&other| other != bytes) {
            *n += 1;
            name = match file.rsplit_once('.') {
                Some((stem, ext)) => format!("{stem}-{n}.{ext}"),
                None => format!("{file}-{n}"),
            };
        }
        taken.insert(name.clone(), bytes);
        out.push((name, href.as_str(), bytes.as_slice()));
    }
    out
}

fn load(file_path: &str) -> Result<EpubPackage> {
    ensure_epub(file_path)?;
    let bytes = std::fs::read(file_path).map_err(ChunkError::Io)?;
    parse(bytes).map_err(ChunkError::Parse)
}

pub fn chunk(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    ensure_epub(file_path)?;
    validate_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let pkg = load(file_path)?;
    chunk_pkg(
        &pkg,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

fn chunk_pkg(
    pkg: &EpubPackage,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    let records = chunk_package(
        pkg,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
    .map_err(ChunkError::Parse)?;
    Ok(records
        .into_iter()
        .map(|r| Chunk::new(r.content, r.content_type.as_str(), r.metadata))
        .collect())
}

/// No-filesystem entry (wasm/browser).
pub fn chunk_from_bytes(
    data: &[u8],
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    validate_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let pkg = parse(data.to_vec()).map_err(ChunkError::Parse)?;
    chunk_pkg(
        &pkg,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

pub fn to_markdown_from_bytes(data: &[u8]) -> Result<String> {
    let pkg = parse(data.to_vec()).map_err(ChunkError::Parse)?;
    Ok(package_to_markdown(&pkg))
}

/// The structured document for an EPUB (`get_json`).
pub fn to_document_from_bytes(data: &[u8]) -> Result<crate::document::Document> {
    Ok(json::document(
        &parse(data.to_vec()).map_err(ChunkError::Parse)?,
    ))
}

/// Chunk an EPUB structured document as [`chunk_from_bytes`] chunks the book.
pub fn chunk_document(
    doc: &crate::document::Document,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    validate_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let (pkg, chapters) = lower::book(doc);
    let meta = extract::doc_metadata(&pkg, chapters.len());
    let records = extract::chunk_chapters(
        &meta,
        chapters,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
    .map_err(ChunkError::Parse)?;
    Ok(records
        .into_iter()
        .map(|r| Chunk::new(r.content, r.content_type.as_str(), r.metadata))
        .collect())
}

/// Markdown for an EPUB structured document.
pub fn markdown_from_document(doc: &crate::document::Document) -> String {
    let (pkg, chapters) = lower::book(doc);
    extract::book_markdown(pkg.title.as_deref(), chapters.into_iter().map(|c| c.blocks))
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
                "EPUB does not support mode '{}'",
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
    ensure_epub(file_path)?;
    validate_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let pkg = load(file_path)?;
    let records = chunk_package(
        &pkg,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
    .map_err(ChunkError::Parse)?;

    let images = named_images(&pkg);
    let mut chunks: Vec<Chunk> = images
        .iter()
        .map(|(name, href, _)| {
            Chunk::new(
                name.clone(),
                "image",
                serde_json::json!({ "image_name": name, "href": href }),
            )
        })
        .collect();
    chunks.extend(
        records
            .into_iter()
            .map(|r| Chunk::new(r.content, r.content_type.as_str(), r.metadata)),
    );
    let images = images
        .into_iter()
        .map(|(n, _, b)| (n, b.to_vec()))
        .collect();
    Ok((chunks, images))
}

pub fn to_markdown(file_path: &str) -> Result<String> {
    Ok(package_to_markdown(&load(file_path)?))
}

pub fn to_markdown_with_images(file_path: &str) -> Result<crate::chunk::MarkdownWithImages> {
    let pkg = load(file_path)?;
    let md = package_to_markdown(&pkg);
    let images = named_images(&pkg)
        .into_iter()
        .map(|(n, _, b)| (n, b.to_vec()))
        .collect();
    Ok((md, images))
}

/// No-filesystem `chunk_with_images` (wasm/browser).
pub fn chunk_with_images_from_bytes(
    data: &[u8],
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    validate_args(
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let pkg = parse(data.to_vec()).map_err(ChunkError::Parse)?;
    let records = chunk_package(
        &pkg,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
    .map_err(ChunkError::Parse)?;
    let images = named_images(&pkg);
    let mut chunks: Vec<Chunk> = images
        .iter()
        .map(|(name, href, _)| {
            Chunk::new(
                name.clone(),
                "image",
                serde_json::json!({ "image_name": name, "href": href }),
            )
        })
        .collect();
    chunks.extend(
        records
            .into_iter()
            .map(|r| Chunk::new(r.content, r.content_type.as_str(), r.metadata)),
    );
    let images = images
        .into_iter()
        .map(|(n, _, b)| (n, b.to_vec()))
        .collect();
    Ok((chunks, images))
}

pub fn to_markdown_with_images_from_bytes(data: &[u8]) -> Result<crate::chunk::MarkdownWithImages> {
    let pkg = parse(data.to_vec()).map_err(ChunkError::Parse)?;
    let md = package_to_markdown(&pkg);
    let images = named_images(&pkg)
        .into_iter()
        .map(|(n, _, b)| (n, b.to_vec()))
        .collect();
    Ok((md, images))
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
