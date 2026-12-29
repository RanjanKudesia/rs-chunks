//! `.rtf` Rich Text Format chunking (markdown pipeline).

pub mod encoding;
pub mod extract;
pub mod fonts;
pub mod lists;
pub mod meta;
pub mod scan;
pub mod styles;
pub mod writer;

use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::formats::pipeline::{self, Loaded};
use crate::options::ChunkOptions;
use extract::{extract, to_markdown as rtf_to_markdown};

fn ensure_rtf(file_path: &str) -> Result<()> {
    if file_path.to_ascii_lowercase().ends_with(".rtf") {
        Ok(())
    } else {
        Err(ChunkError::InvalidArg(format!(
            "Expected .rtf file path, got: {file_path}"
        )))
    }
}

fn load(file_path: &str) -> Result<(Loaded, Vec<usize>, usize)> {
    ensure_rtf(file_path)?;
    let bytes = std::fs::read(file_path).map_err(ChunkError::Io)?;
    load_paged(&bytes)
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
    chunk_loaded(
        load_paged(data)?,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

pub fn to_markdown_from_bytes(data: &[u8]) -> Result<String> {
    Ok(load_bytes(data)?.markdown)
}

/// Every RTF document begins `{\rtf` (RTF spec, "RTF Version"). Without this
/// check the reader simply walked whatever bytes it was given: a JPEG or PNG
/// renamed `.rtf` came back as **one chunk of binary noise, reported as
/// success** (measured). Returning garbage that looks like content is worse
/// than failing — a caller can handle an error but cannot detect this.
///
/// Lenient about what may precede it: a UTF-8 BOM and leading whitespace are
/// both tolerated. Verified against all 16 corpus fixtures, every one of which
/// starts with `{\rtf` once those are skipped.
fn has_rtf_magic(bytes: &[u8]) -> bool {
    let start = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let start = start
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|i| &start[i..])
        .unwrap_or(&[]);
    start.starts_with(br"{\rtf")
}

fn load_bytes(bytes: &[u8]) -> Result<Loaded> {
    Ok(load_paged(bytes)?.0)
}

/// The text to chunk, and where its page breaks fall ([`extract::RtfDoc`]).
fn load_paged(bytes: &[u8]) -> Result<(Loaded, Vec<usize>, usize)> {
    if !has_rtf_magic(bytes) {
        return Err(ChunkError::Parse(
            r"Not an RTF document: the file does not begin with '{\rtf'".to_string(),
        ));
    }
    let doc = extract(bytes);
    let markdown = rtf_to_markdown(&doc);
    let metadata = serde_json::json!({
        "source_type": "rtf",
        "title": doc.title,
        "author": doc.author,
    });
    let (breaks, end) = doc.page_breaks();
    let loaded = Loaded {
        markdown,
        images: Vec::new(),
        metadata,
        records: None,
        ids: Default::default(),
    };
    Ok((loaded, breaks, end))
}

fn chunk_loaded(
    (loaded, breaks, end): (Loaded, Vec<usize>, usize),
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    let chunks = pipeline::chunk(
        &loaded,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    Ok(paged(chunks, &loaded, &breaks, end))
}

/// Name each chunk's pages, as a PDF's chunks do, where the file has breaks.
fn paged(chunks: Vec<Chunk>, loaded: &Loaded, breaks: &[usize], end: usize) -> Vec<Chunk> {
    if breaks.is_empty() {
        return chunks;
    }
    let doc = document(loaded, breaks, end);
    crate::formats::pdf::paged(chunks, &crate::formats::pdf::lower::pages(&doc))
}

fn document(loaded: &Loaded, breaks: &[usize], end: usize) -> crate::document::Document {
    let mut doc = crate::formats::pipeline_json::document("rtf", loaded, &[]);
    crate::formats::pipeline_json::set_pages(&mut doc, &loaded.markdown, breaks, end);
    doc
}

pub fn chunk(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    chunk_loaded(
        load(file_path)?,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

pub fn chunk_with_options(file_path: &str, opts: &ChunkOptions) -> Result<Vec<Chunk>> {
    let (loaded, breaks, end) = load(file_path)?;
    let chunks = pipeline::chunk_opts(&loaded, opts)?;
    Ok(paged(chunks, &loaded, &breaks, end))
}

pub fn to_markdown(file_path: &str) -> Result<String> {
    Ok(load(file_path)?.0.markdown)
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

/// The structured document (`get_json`): see `formats::pipeline_json`.
pub fn to_document_from_bytes(data: &[u8]) -> Result<crate::document::Document> {
    let (loaded, breaks, end) = load_paged(data)?;
    Ok(document(&loaded, &breaks, end))
}

/// Chunk a structured document as the file it came from is chunked.
pub fn chunk_document(
    doc: &crate::document::Document,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    let chunks = pipeline::chunk(
        &crate::formats::pipeline_json::loaded(doc).0,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let pages = crate::formats::pdf::lower::pages(doc);
    Ok(crate::formats::pdf::paged(chunks, &pages))
}
