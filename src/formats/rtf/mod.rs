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
use extract::{extract, marked_markdown, to_markdown as rtf_to_markdown};

fn ensure_rtf(file_path: &str) -> Result<()> {
    if file_path.to_ascii_lowercase().ends_with(".rtf") {
        Ok(())
    } else {
        Err(ChunkError::InvalidArg(format!(
            "Expected .rtf file path, got: {file_path}"
        )))
    }
}

/// The markdown, what the chunk modes read where list numbers make it differ,
/// and the page breaks.
struct File {
    loaded: Loaded,
    marked: Option<String>,
    breaks: Vec<usize>,
    end: usize,
}

impl File {
    fn document(&self) -> crate::document::Document {
        let marked = self.marked.as_ref().map(|markdown| Loaded {
            markdown: markdown.clone(),
            images: Vec::new(),
            metadata: self.loaded.metadata.clone(),
            records: None,
            ids: Default::default(),
        });
        let mut doc = crate::formats::pipeline_json::document(
            "rtf",
            marked.as_ref().unwrap_or(&self.loaded),
            &[],
        );
        crate::formats::pipeline_json::unmark(&mut doc);
        crate::formats::pipeline_json::set_pages(
            &mut doc,
            &self.loaded.markdown,
            &self.breaks,
            self.end,
        );
        doc
    }
}

fn load(file_path: &str) -> Result<File> {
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
    Ok(load_paged(data)?.loaded.markdown)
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

/// The text to chunk, and where its page breaks fall ([`extract::RtfDoc`]).
fn load_paged(bytes: &[u8]) -> Result<File> {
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
    Ok(File {
        loaded,
        marked: marked_markdown(&doc),
        breaks,
        end,
    })
}

/// `file` as the chunk modes read it, and the pages of its chunks.
fn chunked(
    mut file: File,
    chunk: impl FnOnce(&Loaded) -> Result<Vec<Chunk>>,
) -> Result<Vec<Chunk>> {
    // The document the pages are read off is built from the same two texts.
    let pages =
        (!file.breaks.is_empty()).then(|| crate::formats::pdf::lower::pages(&file.document()));
    if let Some(marked) = file.marked.take() {
        file.loaded.markdown = crate::list_number::show_headings(&marked).into_owned();
    }
    let chunks = chunk(&file.loaded)?;
    Ok(match pages {
        Some(pages) => crate::formats::pdf::paged(chunks, &pages),
        None => chunks,
    })
}

fn chunk_loaded(
    file: File,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    chunked(file, |loaded| {
        pipeline::chunk(
            loaded,
            mode,
            window_size,
            overlap,
            sentences_per_chunk,
            paragraphs_per_page,
        )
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
    chunked(load(file_path)?, |loaded| {
        pipeline::chunk_opts(loaded, opts)
    })
}

pub fn to_markdown(file_path: &str) -> Result<String> {
    Ok(load(file_path)?.loaded.markdown)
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
    Ok(load_paged(data)?.document())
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
        &crate::formats::pipeline_json::loaded(&crate::formats::pipeline_json::marked(doc)).0,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    let pages = crate::formats::pdf::lower::pages(doc);
    Ok(crate::formats::pdf::paged(chunks, &pages))
}
