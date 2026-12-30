//! Spreadsheet chunking (`.xlsx` / `.xls` / `.xlsm` / `.xlsb` / `.ods` / `.xltx`
//! / `.xltm`) via calamine. Modes: row, table, sheet, semantic, page_aware,
//! sliding_window.

mod book;
mod cell_formats;
mod comments;
pub mod common;
mod grid;
mod hidden;
pub mod images;
mod json;
mod lower;
mod merged;
mod numfmt;
mod ods_formats;
mod package;
mod page_aware;
pub mod repair;
mod semantic;
mod sheet;
mod sliding_window;
pub mod stream;
mod table_region;
mod to_markdown;

pub(crate) use grid::{check_text, text_budget};
pub use stream::{stream_from_bytes, XlsxChunkStream};

use calamine::Reader;

use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::options::{ChunkMode, ChunkOptions};
use common::{build_row_chunks, XlsxChunkRecord};

fn to_chunks(records: Vec<XlsxChunkRecord>) -> Vec<Chunk> {
    records
        .into_iter()
        .map(|c| Chunk::new(c.content, c.content_type, c.metadata))
        .collect()
}

/// Classify a builder error. `Sheet '…' not found` is the caller naming a sheet
/// that is not in the workbook — an argument error, not a parse failure — and
/// the distinction is observable: py_chunks raises `ValueError` for it and
/// `RuntimeError` for everything else, and `sheet_names` is passed through from
/// Python unvalidated. Shared with [`stream`](self::stream), which classified it
/// this way first.
pub(super) fn build_err(err: String) -> ChunkError {
    stream::build_err(err)
}

fn ensure_spreadsheet(file_path: &str) -> Result<()> {
    if common::is_supported_spreadsheet(file_path) {
        Ok(())
    } else {
        Err(ChunkError::InvalidArg(format!(
            "Expected a spreadsheet file ({}), got: {file_path}",
            common::supported_spreadsheet_exts_display()
        )))
    }
}

/// Faithful mirror of the reference `chunk_xlsx`.
#[allow(clippy::too_many_arguments)]
pub fn chunk(
    file_path: &str,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    sheet_names: Vec<String>,
    skip_empty_rows: bool,
    max_chunk_chars: usize,
) -> Result<Vec<Chunk>> {
    ensure_spreadsheet(file_path)?;
    let data = std::fs::read(file_path).map_err(ChunkError::Io)?;
    let ext = ext_of(file_path);
    chunk_from_bytes(
        &data,
        &ext,
        mode,
        rows_per_chunk,
        window_size,
        overlap,
        include_headers,
        sheet_names,
        skip_empty_rows,
        max_chunk_chars,
    )
}

fn ext_of(file_path: &str) -> String {
    std::path::Path::new(file_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// No-filesystem entry (wasm/browser). `ext` (e.g. "xlsx","ods") routes format
/// detection for calamine + the ODS mimetype repair.
#[allow(clippy::too_many_arguments)]
pub fn chunk_from_bytes(
    data: &[u8],
    ext: &str,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    sheet_names: Vec<String>,
    skip_empty_rows: bool,
    max_chunk_chars: usize,
) -> Result<Vec<Chunk>> {
    check_args(mode, rows_per_chunk, window_size, overlap, max_chunk_chars)?;
    records_from_bytes(
        data,
        ext,
        mode,
        rows_per_chunk,
        window_size,
        overlap,
        include_headers,
        sheet_names,
        skip_empty_rows,
        max_chunk_chars,
    )
    .map(to_chunks)
    .map_err(build_err)
}

/// Chunk a spreadsheet structured document as the dispatch chunks the file it
/// came from (headers included, every sheet, empty rows skipped).
pub fn chunk_document(
    doc: &crate::document::Document,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
) -> Result<Vec<Chunk>> {
    check_args(mode, rows_per_chunk, window_size, overlap, 2000)?;
    records(
        &lower::book(doc).map_err(ChunkError::Parse)?,
        mode,
        rows_per_chunk,
        window_size,
        overlap,
        true,
        Vec::new(),
        true,
        2000,
    )
    .map(to_chunks)
    .map_err(build_err)
}

/// Markdown for a spreadsheet structured document.
pub fn markdown_from_document(doc: &crate::document::Document) -> Result<String> {
    lower::book(doc)
        .and_then(|book| to_markdown::markdown_from_book(&book))
        .map_err(ChunkError::Parse)
}

/// The mode and its parameters, checked before the workbook is read.
fn check_args(
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    max_chunk_chars: usize,
) -> Result<()> {
    if rows_per_chunk < 1 {
        return Err(ChunkError::InvalidArg(
            "rows_per_chunk must be greater than 0".into(),
        ));
    }
    if max_chunk_chars < 1 {
        return Err(ChunkError::InvalidArg(
            "max_chunk_chars must be greater than 0".into(),
        ));
    }
    match mode {
        "row" | "default" | "table" | "sheet" | "semantic" | "page_aware" => {}
        "sliding_window" => {
            if window_size < 1 {
                return Err(ChunkError::InvalidArg("window_size must be greater than 0".into()));
            }
            if overlap >= window_size {
                return Err(ChunkError::InvalidArg("overlap must be less than window_size".into()));
            }
        }
        other => return Err(ChunkError::InvalidArg(format!(
            "mode must be one of [default, page_aware, row, semantic, sheet, sliding_window, table] for XLSX, got: '{other}'"
        ))),
    }
    Ok(())
}

/// What each mode reads beyond the grid.
fn needs(mode: &str) -> book::Needs {
    book::Needs {
        tables: mode == "table",
        table_names: mode == "sheet",
        print_areas: mode == "page_aware",
        numbers: false,
        comments: false,
    }
}

/// Build the [`book::Book`] a mode needs, then its records. Mode and
/// parameters are already checked.
#[allow(clippy::too_many_arguments)]
pub(super) fn records_from_bytes(
    data: &[u8],
    ext: &str,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    sheet_names: Vec<String>,
    skip_empty_rows: bool,
    max_chunk_chars: usize,
) -> std::result::Result<Vec<XlsxChunkRecord>, String> {
    let package = package::Package::new(data, ext)?;
    records_from_package(
        &package,
        mode,
        rows_per_chunk,
        window_size,
        overlap,
        include_headers,
        sheet_names,
        skip_empty_rows,
        max_chunk_chars,
    )
}

#[allow(clippy::too_many_arguments)]
fn records_from_package(
    package: &package::Package,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    sheet_names: Vec<String>,
    skip_empty_rows: bool,
    max_chunk_chars: usize,
) -> std::result::Result<Vec<XlsxChunkRecord>, String> {
    let book = book::Book::read(package, needs(mode))?;
    records(
        &book,
        mode,
        rows_per_chunk,
        window_size,
        overlap,
        include_headers,
        sheet_names,
        skip_empty_rows,
        max_chunk_chars,
    )
}

/// One dispatch over a [`book::Book`], whether it was read from the file or
/// built from a JSON document.
#[allow(clippy::too_many_arguments)]
fn records(
    book: &book::Book,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    sheet_names: Vec<String>,
    skip_empty_rows: bool,
    max_chunk_chars: usize,
) -> std::result::Result<Vec<XlsxChunkRecord>, String> {
    let mut records = match mode {
        "table" => table_region::build_table_chunks(
            book,
            include_headers,
            sheet_names,
            skip_empty_rows,
            max_chunk_chars,
        ),
        "sheet" => sheet::build_sheet_chunks(
            book,
            include_headers,
            sheet_names,
            skip_empty_rows,
            max_chunk_chars,
        ),
        "semantic" => semantic::build_semantic_chunks(
            book,
            rows_per_chunk,
            include_headers,
            sheet_names,
            skip_empty_rows,
        ),
        "page_aware" => page_aware::build_page_aware_chunks(
            book,
            include_headers,
            sheet_names,
            skip_empty_rows,
            max_chunk_chars,
        ),
        "sliding_window" => sliding_window::build_sliding_window_chunks(
            book,
            window_size,
            overlap,
            include_headers,
            sheet_names,
            skip_empty_rows,
        ),
        _ => build_row_chunks(
            book,
            rows_per_chunk,
            include_headers,
            sheet_names,
            skip_empty_rows,
        ),
    }?;
    // `blocks` is the last key, after any a mode adds once its sheets are read.
    for r in &mut records {
        if let Some(map) = r.metadata.as_object_mut() {
            if let Some(blocks) = map.shift_remove("blocks") {
                map.insert("blocks".into(), blocks);
            }
        }
    }
    let mut added = 0;
    Ok(records
        .into_iter()
        .flat_map(|r| cap(r, max_chunk_chars, &mut added))
        .collect())
}

/// Cut a record over the size limit on any chunk, or over `max_chunk_chars`
/// where the caller allows more.
pub(super) fn cap(
    r: XlsxChunkRecord,
    max_chunk_chars: usize,
    added: &mut usize,
) -> Vec<XlsxChunkRecord> {
    crate::shared::cap_record(r.content, r.metadata, max_chunk_chars, added)
        .into_iter()
        .map(|(content, metadata)| XlsxChunkRecord {
            content,
            content_type: r.content_type.clone(),
            metadata,
        })
        .collect()
}

/// The structured document for a spreadsheet (`get_json`).
pub fn to_document_from_bytes(data: &[u8], ext: &str) -> Result<crate::document::Document> {
    json::document_from_bytes(data, ext).map_err(ChunkError::Parse)
}

/// Dispatch entry mirroring Python `get_chunks` spreadsheet routing.
pub fn chunk_with_options(file_path: &str, opts: &ChunkOptions) -> Result<Vec<Chunk>> {
    let mode = match opts.mode {
        ChunkMode::Default | ChunkMode::Row => "row",
        ChunkMode::Table => "table",
        ChunkMode::Sheet => "sheet",
        ChunkMode::Semantic => "semantic",
        ChunkMode::PageAware => "page_aware",
        ChunkMode::SlidingWindow => "sliding_window",
        other => {
            return Err(ChunkError::InvalidArg(format!(
                "XLSX does not support mode '{}'",
                other.as_str()
            )))
        }
    };
    // Same rules as the dispatch arms.
    crate::dispatch::check_table_args(
        mode,
        opts.window_size,
        opts.overlap,
        opts.sentences_per_chunk,
        opts.paragraphs_per_page,
    )?;
    let rows_per_chunk = if opts.sentences_per_chunk == 3 {
        1
    } else {
        opts.sentences_per_chunk
    };
    chunk(
        file_path,
        mode,
        rows_per_chunk,
        opts.window_size,
        opts.overlap,
        true,
        Vec::new(),
        true,
        2000,
    )
}

/// Chunk with embedded images: image chunks (with sheet provenance) first, then
/// the text chunks, plus the extracted image bytes. `.xls` yields no images.
#[allow(clippy::too_many_arguments)]
pub fn chunk_with_images(
    file_path: &str,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    sheet_names: Vec<String>,
    skip_empty_rows: bool,
    max_chunk_chars: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    ensure_spreadsheet(file_path)?;
    let data = std::fs::read(file_path).map_err(ChunkError::Io)?;
    let ext = ext_of(file_path);
    chunk_with_images_from_bytes(
        &data,
        &ext,
        mode,
        rows_per_chunk,
        window_size,
        overlap,
        include_headers,
        sheet_names,
        skip_empty_rows,
        max_chunk_chars,
    )
}

/// No-filesystem `chunk_with_images` (wasm/browser).
#[allow(clippy::too_many_arguments)]
pub fn chunk_with_images_from_bytes(
    data: &[u8],
    ext: &str,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    sheet_names: Vec<String>,
    skip_empty_rows: bool,
    max_chunk_chars: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    if rows_per_chunk < 1 {
        return Err(ChunkError::InvalidArg(
            "rows_per_chunk must be greater than 0".into(),
        ));
    }
    if max_chunk_chars < 1 {
        return Err(ChunkError::InvalidArg(
            "max_chunk_chars must be greater than 0".into(),
        ));
    }
    let package = package::Package::new(data, ext).map_err(ChunkError::Parse)?;
    let workbook = common::open_package(&package).map_err(ChunkError::Parse)?;
    let all_sheet_names = workbook.sheet_names().to_vec();
    drop(workbook);

    let normalized = if mode == "default" { "row" } else { mode };
    match normalized {
        "row" | "table" | "sheet" | "semantic" | "page_aware" => {}
        "sliding_window" => {
            if window_size < 1 {
                return Err(ChunkError::InvalidArg(
                    "window_size must be greater than 0".into(),
                ));
            }
            if overlap >= window_size {
                return Err(ChunkError::InvalidArg(
                    "overlap must be less than window_size".into(),
                ));
            }
        }
        other => {
            return Err(ChunkError::InvalidArg(format!(
                "Unknown XLSX mode: {other}"
            )))
        }
    }
    let text_records = records_from_package(
        &package,
        normalized,
        rows_per_chunk,
        window_size,
        overlap,
        include_headers,
        sheet_names,
        skip_empty_rows,
        max_chunk_chars,
    )
    .map_err(build_err)?;

    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let image_infos = images::package_images(&package, &all_sheet_names, &mut image_out);
    let mut chunks: Vec<Chunk> = image_infos
        .into_iter()
        .map(|info| {
            Chunk::new(
                info.hash_name.clone(),
                "image",
                serde_json::json!({
                    "sheet_name": info.sheet_name,
                    "sheet_index": info.sheet_index,
                    "image_name": info.hash_name,
                    "alt_text": info.alt_text,
                }),
            )
        })
        .collect();
    chunks.extend(
        text_records
            .into_iter()
            .map(|r| Chunk::new(r.content, r.content_type, r.metadata)),
    );
    Ok((chunks, image_out))
}

pub fn to_markdown(file_path: &str) -> Result<String> {
    ensure_spreadsheet(file_path)?;
    let data = std::fs::read(file_path).map_err(ChunkError::Io)?;
    to_markdown::to_markdown(&data, &ext_of(file_path)).map_err(ChunkError::Parse)
}

pub fn to_markdown_from_bytes(data: &[u8], ext: &str) -> Result<String> {
    to_markdown::to_markdown(data, ext).map_err(ChunkError::Parse)
}

pub fn to_markdown_with_images(file_path: &str) -> Result<crate::chunk::MarkdownWithImages> {
    ensure_spreadsheet(file_path)?;
    let data = std::fs::read(file_path).map_err(ChunkError::Io)?;
    to_markdown::to_markdown_with_images(&data, &ext_of(file_path)).map_err(ChunkError::Parse)
}

pub fn to_markdown_with_images_from_bytes(
    data: &[u8],
    ext: &str,
) -> Result<crate::chunk::MarkdownWithImages> {
    to_markdown::to_markdown_with_images(data, ext).map_err(ChunkError::Parse)
}

/// Lazily stream chunks from a spreadsheet.
///
/// Unlike every other format's `stream`, this is genuinely incremental for
/// `row` and `sliding_window`: the workbook is parsed once and one chunk is
/// built per `next()`. The remaining modes need whole-sheet analysis and
/// batch-drain. See [`stream`](mod@self::stream) for the details.
///
/// Takes the full option set — an earlier version hardcoded `include_headers`,
/// `sheet_names`, `skip_empty_rows` and `max_chunk_chars`, so it could not
/// express four of the parameters [`chunk`] accepts.
#[allow(clippy::too_many_arguments)]
pub fn stream(
    file_path: &str,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    sheet_names: Vec<String>,
    skip_empty_rows: bool,
    max_chunk_chars: usize,
) -> Result<XlsxChunkStream> {
    ensure_spreadsheet(file_path)?;
    let data = std::fs::read(file_path).map_err(ChunkError::Io)?;
    stream_from_bytes(
        &data,
        &ext_of(file_path),
        mode,
        rows_per_chunk,
        window_size,
        overlap,
        include_headers,
        sheet_names,
        skip_empty_rows,
        max_chunk_chars,
    )
}
