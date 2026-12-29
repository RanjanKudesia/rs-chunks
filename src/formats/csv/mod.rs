//! CSV / TSV chunking.
//!
//! Native entry points:
//! - [`chunk`] — faithful, format-specific signature (mirrors the old pyfunction).
//! - [`chunk_with_options`] — the dispatch-layer entry from [`ChunkOptions`].
//! - [`stream`] — a native streaming [`CsvStreamIterator`].
//! - [`to_markdown`] — CSV → Markdown pipe table.

pub(crate) mod chunker;
pub mod common;
mod json;
mod lower;
mod sliding_window;
mod stream;
mod table;
mod to_markdown;
mod tsv_quotes;

/// CSV/TSV rendered as a markdown table. Public because the bindings expose it
/// directly (`csv_to_markdown` in Python); the module itself stays private.
pub use to_markdown::{csv_to_markdown, csv_to_markdown_from_bytes};

pub use stream::{stream, CsvStreamIterator};
pub use to_markdown::csv_to_markdown as to_markdown;
pub use to_markdown::csv_to_markdown_from_bytes as to_markdown_from_bytes;

use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::options::{ChunkMode, ChunkOptions};
use common::CsvChunkRecord;

fn to_chunks(records: Vec<CsvChunkRecord>) -> Vec<Chunk> {
    records
        .into_iter()
        .map(|r| Chunk::new(r.content, r.content_type, r.metadata))
        .collect()
}

/// Chunk a CSV/TSV file. `mode` is one of `row` | `default` | `sliding_window`
/// | `page_aware`.
#[allow(clippy::too_many_arguments)]
pub fn chunk(
    file_path: &str,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    delimiter: Option<u8>,
    encoding: &str,
    skip_empty_rows: bool,
) -> Result<Vec<Chunk>> {
    let lower = file_path.to_ascii_lowercase();
    if !lower.ends_with(".csv") && !lower.ends_with(".tsv") {
        return Err(ChunkError::InvalidArg(format!(
            "Expected .csv or .tsv file path, got: {file_path}"
        )));
    }
    match mode {
        "row" | "default" | "sliding_window" | "page_aware" => {}
        _ => {
            return Err(ChunkError::InvalidArg(
                "mode must be 'row', 'default', 'sliding_window', or 'page_aware' for CSV"
                    .to_string(),
            ))
        }
    }
    if rows_per_chunk == 0 {
        return Err(ChunkError::InvalidArg(
            "rows_per_chunk must be greater than 0".to_string(),
        ));
    }
    if window_size == 0 {
        return Err(ChunkError::InvalidArg(
            "window_size must be greater than 0".to_string(),
        ));
    }
    if overlap >= window_size {
        return Err(ChunkError::InvalidArg(
            "overlap must be less than window_size".to_string(),
        ));
    }
    let data = std::fs::read(file_path).map_err(ChunkError::Io)?;
    build_chunks(
        &data,
        mode,
        rows_per_chunk,
        window_size,
        overlap,
        include_headers,
        delimiter,
        encoding,
        skip_empty_rows,
    )
}

/// No-filesystem entry (wasm/browser). `delimiter=None` auto-detects; for `.tsv`
/// the dispatch layer passes a tab delimiter.
#[allow(clippy::too_many_arguments)]
pub fn chunk_from_bytes(
    data: &[u8],
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    delimiter: Option<u8>,
    encoding: &str,
    skip_empty_rows: bool,
) -> Result<Vec<Chunk>> {
    check_args(mode, rows_per_chunk, window_size, overlap)?;
    build_chunks(
        data,
        mode,
        rows_per_chunk,
        window_size,
        overlap,
        include_headers,
        delimiter,
        encoding,
        skip_empty_rows,
    )
}

/// Chunk a CSV/TSV structured document as the dispatch chunks the file it
/// came from (headers included, empty rows skipped).
pub fn chunk_document(
    doc: &crate::document::Document,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
) -> Result<Vec<Chunk>> {
    check_args(mode, rows_per_chunk, window_size, overlap)?;
    let table = lower::table(doc);
    let ids = data_row_blocks(doc, &table);
    let records = records(
        table,
        mode,
        rows_per_chunk,
        window_size,
        overlap,
        true,
        true,
    )
    .map_err(ChunkError::Parse)?;
    let mut chunks = to_chunks(records);
    // A document may be edited to hold several tables: name those whose rows
    // the chunk shows.
    for c in &mut chunks {
        let row = |key: &str| c.metadata.get(key).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let (first, last) = (row("row_start").max(1), row("row_end").min(ids.len()));
        let blocks = ids.get(first - 1..last).unwrap_or_default().to_vec();
        crate::shared::put_blocks(&mut c.metadata, blocks);
    }
    Ok(chunks)
}

/// The block id of each data row the chunk builders number: every table's rows
/// in order, less the header row and the empty rows they skip.
fn data_row_blocks(doc: &crate::document::Document, table: &table::Table) -> Vec<usize> {
    let has_header = chunker::parse_csv_to_rows(table.clone(), true).3;
    let skip = chunker::split_title(&table.records).1;
    doc.blocks
        .iter()
        .filter_map(|b| match b {
            crate::document::Block::Table { common, rows } => {
                Some(rows.iter().map(move |_| common.id))
            }
            _ => None,
        })
        .flatten()
        .zip(&table.records)
        .enumerate()
        .skip(skip)
        .filter(|(i, (_, record))| match i - skip {
            0 => !has_header,
            _ => !chunker::is_empty_row(record),
        })
        .map(|(_, (id, _))| id)
        .collect()
}

/// Markdown for a CSV/TSV structured document.
pub fn markdown_from_document(doc: &crate::document::Document) -> String {
    to_markdown::markdown_from_table(lower::table(doc))
}

/// The mode and ranges, checked before anything is read.
fn check_args(mode: &str, rows_per_chunk: usize, window_size: usize, overlap: usize) -> Result<()> {
    match mode {
        "row" | "default" | "sliding_window" | "page_aware" => {}
        _ => {
            return Err(ChunkError::InvalidArg(
                "mode must be 'row', 'default', 'sliding_window', or 'page_aware' for CSV"
                    .to_string(),
            ))
        }
    }
    // The same range checks `chunk` runs. They were missing here, so the
    // no-filesystem entry point — the only one js-chunks ever calls — let
    // `overlap >= window_size` fall through to the builder and come back as
    // `Parse` instead of `InvalidArg`.
    if rows_per_chunk == 0 {
        return Err(ChunkError::InvalidArg(
            "rows_per_chunk must be greater than 0".to_string(),
        ));
    }
    if window_size == 0 {
        return Err(ChunkError::InvalidArg(
            "window_size must be greater than 0".to_string(),
        ));
    }
    if overlap >= window_size {
        return Err(ChunkError::InvalidArg(
            "overlap must be less than window_size".to_string(),
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_chunks(
    data: &[u8],
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    delimiter: Option<u8>,
    encoding: &str,
    skip_empty_rows: bool,
) -> Result<Vec<Chunk>> {
    let table = table::Table::from_bytes(data, delimiter, encoding).map_err(ChunkError::Parse)?;
    let records = records(
        table,
        mode,
        rows_per_chunk,
        window_size,
        overlap,
        include_headers,
        skip_empty_rows,
    )
    .map_err(ChunkError::Parse)?;

    Ok(to_chunks(records))
}

/// The structured document for a CSV/TSV file (`get_json`).
pub fn to_document_from_bytes(
    data: &[u8],
    delimiter: Option<u8>,
) -> Result<crate::document::Document> {
    json::document_from_bytes(data, delimiter).map_err(ChunkError::Parse)
}

/// One dispatch over a [`table::Table`], read from the file or built from a
/// JSON document.
fn records(
    table: table::Table,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    skip_empty_rows: bool,
) -> std::result::Result<Vec<CsvChunkRecord>, String> {
    let records = match mode {
        "page_aware" => chunker::build_page_aware_chunks(
            table,
            rows_per_chunk,
            include_headers,
            skip_empty_rows,
        ),
        "sliding_window" => sliding_window::build_sliding_window_chunks(
            table,
            window_size,
            overlap,
            include_headers,
            skip_empty_rows,
        ),
        _ => chunker::build_row_chunks(table, rows_per_chunk, include_headers, skip_empty_rows),
    }?;
    let mut added = 0;
    Ok(records
        .into_iter()
        .flat_map(|r| {
            crate::shared::cap_record(r.content, r.metadata, 0, &mut added)
                .into_iter()
                .map(move |(content, metadata)| CsvChunkRecord {
                    content,
                    content_type: r.content_type.clone(),
                    metadata,
                })
        })
        .collect())
}

/// Dispatch-layer entry: map a unified [`ChunkOptions`] onto CSV's strategies.
pub fn chunk_with_options(file_path: &str, opts: &ChunkOptions) -> Result<Vec<Chunk>> {
    let mode = match opts.mode {
        ChunkMode::Default | ChunkMode::Row => "row",
        ChunkMode::SlidingWindow => "sliding_window",
        ChunkMode::PageAware => "page_aware",
        other => {
            return Err(ChunkError::InvalidArg(format!(
                "CSV does not support mode '{}'",
                other.as_str()
            )))
        }
    };
    chunk(
        file_path,
        mode,
        opts.rows_per_chunk,
        opts.window_size,
        opts.overlap,
        opts.include_headers,
        opts.delimiter,
        &opts.encoding,
        opts.skip_empty_rows,
    )
}
