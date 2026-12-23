//! Streaming CSV/TSV chunker. A worker thread parses + decodes incrementally and
//! sends chunks over an `mpsc` channel; the public `CsvStreamIterator` wraps the
//! receiver as a native `Iterator`. Ported from the Python engine's streaming
//! path minus the `#[pyclass]` boundary.

use super::chunker::{prefix_title, read_header_with_lookahead};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::sync::mpsc;
use std::thread;

use csv::ReaderBuilder;
use encoding_rs::WINDOWS_1252;
use serde_json::json;

use super::common::{
    decode_to_utf8, detect_delimiter, serialize_row_kv, serialize_row_values, CsvEncoding,
    CT_ROW_GROUP, CT_ROW_WINDOW,
};
use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::text_encoding::{decode_ebcdic, sniffs_utf16, SNIFF_BYTES};

struct RawCsvChunk {
    content: String,
    content_type: &'static str,
    metadata: serde_json::Value,
}

/// Native streaming iterator over CSV/TSV chunks.
pub struct CsvStreamIterator {
    receiver: mpsc::Receiver<std::result::Result<RawCsvChunk, String>>,
    _thread: thread::JoinHandle<()>,
    done: bool,
    /// Parts of the last record not handed out yet, and the parts so far
    /// beyond one per record.
    parts: std::vec::IntoIter<Chunk>,
    added: usize,
}

impl Iterator for CsvStreamIterator {
    type Item = Result<Chunk>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(part) = self.parts.next() {
            return Some(Ok(part));
        }
        if self.done {
            return None;
        }
        match self.receiver.recv() {
            Ok(Ok(raw)) => {
                self.parts =
                    crate::shared::cap_record(raw.content, raw.metadata, 0, &mut self.added)
                        .into_iter()
                        .map(|(content, metadata)| Chunk::new(content, raw.content_type, metadata))
                        .collect::<Vec<_>>()
                        .into_iter();
                self.parts.next().map(Ok)
            }
            Ok(Err(err)) => {
                self.done = true;
                Some(Err(ChunkError::Parse(err)))
            }
            Err(_) => {
                self.done = true;
                None
            }
        }
    }
}

/// Decodes a file to UTF-8 as it is read.
struct DecodingReader<R: Read> {
    inner: R,
    encoding: CsvEncoding,
    at_start: bool,
    utf8_carry: Vec<u8>,
    pending: Vec<u8>,
    pending_pos: usize,
}

impl<R: Read> DecodingReader<R> {
    /// `encoding` is any but `Auto`, which [`open_decoded`] settles first.
    fn new(inner: R, encoding: CsvEncoding) -> Self {
        Self {
            inner,
            encoding,
            at_start: true,
            utf8_carry: Vec::new(),
            pending: Vec::new(),
            pending_pos: 0,
        }
    }

    fn invalid(&self, err: impl std::fmt::Display) -> io::Error {
        let name = match self.encoding {
            CsvEncoding::Utf8Bom => "utf-8-bom",
            _ => "utf-8",
        };
        let message = format!("Failed to decode CSV bytes as {name}: {err}");
        io::Error::new(io::ErrorKind::InvalidData, message)
    }

    fn fill_pending(&mut self) -> io::Result<bool> {
        // A read may hold only part of a character, and decodes to nothing yet.
        while self.pending_pos >= self.pending.len() {
            self.pending.clear();
            self.pending_pos = 0;

            let mut raw_buf = [0u8; 8192];
            let read = self.inner.read(&mut raw_buf)?;
            if read == 0 {
                if self.utf8_carry.is_empty() {
                    return Ok(false);
                }
                return Err(self.invalid("incomplete character at the end of the file"));
            }

            let raw = &raw_buf[..read];
            self.pending = match self.encoding {
                // The Encoding Standard reads the label latin-1 as windows-1252.
                CsvEncoding::Latin1 | CsvEncoding::Windows1252 => WINDOWS_1252
                    .decode_without_bom_handling(raw)
                    .0
                    .into_owned()
                    .into_bytes(),
                CsvEncoding::Cp037 => decode_ebcdic(raw, false).into_bytes(),
                CsvEncoding::Cp500 => decode_ebcdic(raw, true).into_bytes(),
                CsvEncoding::Utf8 | CsvEncoding::Utf8Bom | CsvEncoding::Auto => {
                    self.utf8_carry.extend_from_slice(raw);
                    let valid = match std::str::from_utf8(&self.utf8_carry) {
                        Ok(text) => text.len(),
                        Err(err) if err.error_len().is_none() => err.valid_up_to(),
                        Err(err) => return Err(self.invalid(err)),
                    };
                    let rest = self.utf8_carry.split_off(valid);
                    let mut text = std::mem::replace(&mut self.utf8_carry, rest);
                    if self.at_start && !text.is_empty() {
                        self.at_start = false;
                        if self.encoding == CsvEncoding::Utf8Bom
                            && text.starts_with(b"\xEF\xBB\xBF")
                        {
                            text.drain(..3);
                        }
                    }
                    text
                }
            };
        }
        Ok(true)
    }
}

/// The file as UTF-8, in the encoding the caller named. A file whose encoding
/// only all of it can settle is read whole and decoded as the batch path
/// decodes it: under `auto` one that is not plain UTF-8, and under any
/// single-byte or UTF-8 name one with a byte-order mark, which overrides the
/// name (a UTF-8 mark on a UTF-8 name is just skipped).
fn open_decoded(
    file_path: &str,
    encoding: &str,
) -> std::result::Result<Box<dyn Read + Send>, String> {
    use CsvEncoding::{Auto, Cp037, Cp500, Utf8, Utf8Bom};
    let open = || File::open(file_path).map_err(|e| format!("Failed to open file: {e}"));
    let mut resolved = CsvEncoding::parse(encoding)?;
    // As far as the UTF-16 sniff looks.
    let mut start = Vec::new();
    open()?
        .take(SNIFF_BYTES as u64)
        .read_to_end(&mut start)
        .map_err(|e| format!("Failed to open file: {e}"))?;
    let utf8_bom = start.starts_with(b"\xEF\xBB\xBF");
    let utf16_bom = start.starts_with(b"\xFF\xFE") || start.starts_with(b"\xFE\xFF");
    let whole = match resolved {
        Cp037 | Cp500 => false,
        Utf8 | Utf8Bom => utf16_bom,
        Auto => {
            let mut check = DecodingReader::new(open()?, Utf8);
            sniffs_utf16(&start) || io::copy(&mut check, &mut io::sink()).is_err()
        }
        _ => utf8_bom || utf16_bom,
    };
    if whole {
        let bytes = std::fs::read(file_path).map_err(|e| format!("Failed to open file: {e}"))?;
        let text = decode_to_utf8(&bytes, encoding)?;
        return Ok(Box::new(io::Cursor::new(text.into_bytes())));
    }
    if resolved == Auto || (resolved == Utf8 && utf8_bom) {
        resolved = Utf8Bom;
    }
    Ok(Box::new(DecodingReader::new(open()?, resolved)))
}

impl<R: Read> Read for DecodingReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if !self.fill_pending()? {
            return Ok(0);
        }
        let available = self.pending.len() - self.pending_pos;
        let count = available.min(out.len());
        out[..count].copy_from_slice(&self.pending[self.pending_pos..self.pending_pos + count]);
        self.pending_pos += count;
        Ok(count)
    }
}

fn titled(mut chunk: RawCsvChunk, title: &mut String) -> RawCsvChunk {
    prefix_title(title, &mut chunk.content);
    chunk
}

fn normalize_headers(mut headers: Vec<String>, width: usize) -> Vec<String> {
    if headers.len() < width {
        headers.extend((headers.len()..width).map(|idx| format!("Column {}", idx + 1)));
    }
    headers
}

fn is_empty_row(row: &[String]) -> bool {
    row.iter().all(|value| value.trim().is_empty())
}

fn detect_delimiter_from_file(file_path: &str, encoding: &str) -> std::result::Result<u8, String> {
    let mut reader = BufReader::new(open_decoded(file_path, encoding)?);
    let mut line = String::new();
    // As the batch path: the first line that is not a `#` one, else the first
    // line. A file of blank lines has nothing to sniff, and no rows either.
    let mut fallback = None;

    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| format!("Failed to read CSV line: {e}"))?;
        if read == 0 {
            return Ok(fallback.unwrap_or(b','));
        }
        if line.trim().is_empty() {
            continue;
        }
        if !line.trim_start().starts_with('#') {
            return Ok(detect_delimiter(&line));
        }
        fallback.get_or_insert_with(|| detect_delimiter(&line));
    }
}

fn open_csv_reader(
    file_path: &str,
    delimiter: Option<u8>,
    encoding: &str,
) -> std::result::Result<(csv::Reader<Box<dyn Read + Send>>, u8), String> {
    let delimiter = match delimiter {
        Some(byte) => byte,
        None => detect_delimiter_from_file(file_path, encoding)?,
    };
    let boxed = open_decoded(file_path, encoding)?;
    let reader = ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(false)
        // No `.comment(...)`: RFC 4180 defines no comment convention, and neither
        // does the `text/tab-separated-values` registration. `#` is ordinary
        // TEXTDATA. Treating a leading `#` as a comment silently DELETED whole
        // records — measured, a row `#4,legacy sku,archived` vanished with no
        // error and no metadata trace, while the same character mid-field
        // survived. Any file whose first column holds issue numbers, SKUs, hex
        // colours or hashtags lost exactly those rows. A `#` preamble now
        // arrives as data, which is the honest reading: it IS in the file.
        .from_reader(boxed);
    Ok((reader, delimiter))
}

// Eight independent values with no natural grouping; bundling them into a
// struct would add a type whose only purpose is to satisfy the lint.
#[allow(clippy::too_many_arguments)]
fn build_row_group_chunk(
    headers: &[String],
    has_header: bool,
    rows: &[Vec<String>],
    include_headers: bool,
    delimiter: u8,
    encoding: &str,
    chunk_index: usize,
    row_start: usize,
) -> RawCsvChunk {
    let row_end = row_start + rows.len() - 1;
    let content = rows
        .iter()
        .map(|row| {
            if include_headers {
                serialize_row_kv(headers, row)
            } else {
                serialize_row_values(row)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    RawCsvChunk {
        content,
        content_type: CT_ROW_GROUP,
        metadata: json!({
            "row_start": row_start,
            "row_end": row_end,
            "row_count": rows.len(),
            "col_count": headers.len(),
            "header_row": headers,
            "has_header": has_header,
            "delimiter_detected": char::from(delimiter).to_string(),
            "encoding": encoding.to_ascii_lowercase(),
            "chunk_index": chunk_index,
            // The file is one table block, id 0 (phase 5.1).
            "blocks": [0],
        }),
    }
}

fn build_row_streaming(
    file_path: &str,
    rows_per_chunk: usize,
    include_headers: bool,
    delimiter: Option<u8>,
    encoding: &str,
    skip_empty_rows: bool,
    sender: mpsc::Sender<std::result::Result<RawCsvChunk, String>>,
) -> std::result::Result<(), String> {
    if rows_per_chunk == 0 {
        return Err("rows_per_chunk must be greater than 0".to_string());
    }

    let (mut reader, used_delimiter) = open_csv_reader(file_path, delimiter, encoding)?;
    let mut records = reader.records();
    let Some((mut headers, has_header, prelude, mut title)) =
        read_header_with_lookahead(&mut records, skip_empty_rows)?
    else {
        // Empty input is not a failure (TECH_DEBT T6). Send nothing and return
        // cleanly, so streaming stays byte-identical to batch — the guarantee
        // `streaming_matches_batch_row_mode` pins, which no fixture exercised
        // for the empty case.
        return Ok(());
    };
    let mut buffer: Vec<Vec<String>> = Vec::new();
    let mut row_start = 1usize;
    let mut chunk_index = 0usize;

    // Process the lookahead rows before the rest of the reader, so deciding
    // header-vs-data costs nothing in output order.
    let rest = records.map(|r| {
        r.map(|rec| rec.iter().map(|v| v.to_string()).collect::<Vec<String>>())
            .map_err(|err| format!("Failed to read CSV row: {err}"))
    });
    for row in prelude.into_iter().map(Ok).chain(rest) {
        let row: Vec<String> = row?;
        if skip_empty_rows && is_empty_row(&row) {
            continue;
        }
        if row.len() > headers.len() {
            headers = normalize_headers(headers, row.len());
        }
        buffer.push(row);
        if buffer.len() == rows_per_chunk {
            let chunk = build_row_group_chunk(
                &headers,
                has_header,
                &buffer,
                include_headers,
                used_delimiter,
                encoding,
                chunk_index,
                row_start,
            );
            sender
                .send(Ok(titled(chunk, &mut title)))
                .map_err(|err| err.to_string())?;
            row_start += buffer.len();
            buffer.clear();
            chunk_index += 1;
        }
    }

    if !buffer.is_empty() {
        let chunk = build_row_group_chunk(
            &headers,
            has_header,
            &buffer,
            include_headers,
            used_delimiter,
            encoding,
            chunk_index,
            row_start,
        );
        sender
            .send(Ok(titled(chunk, &mut title)))
            .map_err(|err| err.to_string())?;
    }

    Ok(())
}

// Mirrors the public `csv::chunk` parameter list one-for-one; regrouping here
// would only move the argument count to the call site.
#[allow(clippy::too_many_arguments)]
fn build_sliding_window_streaming(
    file_path: &str,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    delimiter: Option<u8>,
    encoding: &str,
    skip_empty_rows: bool,
    sender: mpsc::Sender<std::result::Result<RawCsvChunk, String>>,
) -> std::result::Result<(), String> {
    if window_size == 0 {
        return Err("window_size must be greater than 0".to_string());
    }
    if overlap >= window_size {
        return Err("overlap must be less than window_size".to_string());
    }

    let (mut reader, used_delimiter) = open_csv_reader(file_path, delimiter, encoding)?;
    let mut records = reader.records();
    let Some((mut headers, has_header, prelude, mut title)) =
        read_header_with_lookahead(&mut records, skip_empty_rows)?
    else {
        // Empty input is not a failure (TECH_DEBT T6). Send nothing and return
        // cleanly, so streaming stays byte-identical to batch — the guarantee
        // `streaming_matches_batch_row_mode` pins, which no fixture exercised
        // for the empty case.
        return Ok(());
    };
    let mut buffer: VecDeque<Vec<String>> = VecDeque::new();
    let mut row_start = 1usize;
    let mut chunk_index = 0usize;
    let mut window_index = 0usize;
    let step = window_size - overlap;

    // Process the lookahead rows before the rest of the reader, so deciding
    // header-vs-data costs nothing in output order.
    let rest = records.map(|r| {
        r.map(|rec| rec.iter().map(|v| v.to_string()).collect::<Vec<String>>())
            .map_err(|err| format!("Failed to read CSV row: {err}"))
    });
    for row in prelude.into_iter().map(Ok).chain(rest) {
        let row: Vec<String> = row?;
        if skip_empty_rows && is_empty_row(&row) {
            continue;
        }
        if row.len() > headers.len() {
            headers = normalize_headers(headers, row.len());
        }
        buffer.push_back(row);
        if buffer.len() == window_size {
            let rows: Vec<Vec<String>> = buffer.iter().cloned().collect();
            let row_end = row_start + rows.len() - 1;
            let content = rows
                .iter()
                .map(|row| {
                    if include_headers {
                        serialize_row_kv(&headers, row)
                    } else {
                        serialize_row_values(row)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            let mut content = content;
            prefix_title(&mut title, &mut content);

            sender
                .send(Ok(RawCsvChunk {
                    content,
                    content_type: CT_ROW_WINDOW,
                    metadata: json!({
                                "window_index": window_index,
                                "window_size": window_size,
                                "overlap": overlap,
                                "row_start": row_start,
                                "row_end": row_end,
                                "actual_row_count": rows.len(),
                                "header_row": headers,
                    "has_header": has_header,
                                "col_count": headers.len(),
                                "delimiter_detected": char::from(used_delimiter).to_string(),
                                "encoding": encoding.to_ascii_lowercase(),
                                "chunk_index": chunk_index,
                                // The file is one table block, id 0 (phase 5.1).
                                "blocks": [0],
                            }),
                }))
                .map_err(|err| err.to_string())?;

            row_start += step;
            chunk_index += 1;
            window_index += 1;
            for _ in 0..step {
                buffer.pop_front();
            }
        }
    }

    if !buffer.is_empty() {
        let rows: Vec<Vec<String>> = buffer.iter().cloned().collect();
        let row_end = row_start + rows.len() - 1;
        let content = rows
            .iter()
            .map(|row| {
                if include_headers {
                    serialize_row_kv(&headers, row)
                } else {
                    serialize_row_values(row)
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut content = content;
        prefix_title(&mut title, &mut content);

        sender
            .send(Ok(RawCsvChunk {
                content,
                content_type: CT_ROW_WINDOW,
                metadata: json!({
                        "window_index": window_index,
                        "window_size": window_size,
                        "overlap": overlap,
                        "row_start": row_start,
                        "row_end": row_end,
                        "actual_row_count": rows.len(),
                        "header_row": headers,
                "has_header": has_header,
                        "col_count": headers.len(),
                        "delimiter_detected": char::from(used_delimiter).to_string(),
                        "encoding": encoding.to_ascii_lowercase(),
                        "chunk_index": chunk_index,
                        // The file is one table block, id 0 (phase 5.1).
                        "blocks": [0],
                    }),
            }))
            .map_err(|err| err.to_string())?;
    }

    Ok(())
}

// Owns one thread's copy of the public parameter list — see the note above.
#[allow(clippy::too_many_arguments)]
fn run_worker(
    file_path: String,
    mode: String,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    delimiter: Option<u8>,
    encoding: String,
    skip_empty_rows: bool,
    sender: mpsc::Sender<std::result::Result<RawCsvChunk, String>>,
) -> std::result::Result<(), String> {
    match mode.as_str() {
        "row" | "default" | "page_aware" => build_row_streaming(
            &file_path,
            rows_per_chunk,
            include_headers,
            delimiter,
            &encoding,
            skip_empty_rows,
            sender,
        ),
        "sliding_window" => build_sliding_window_streaming(
            &file_path,
            window_size,
            overlap,
            include_headers,
            delimiter,
            &encoding,
            skip_empty_rows,
            sender,
        ),
        _ => Err(
            "mode must be 'row', 'default', 'sliding_window', or 'page_aware' for CSV streaming"
                .to_string(),
        ),
    }
}

/// Create a streaming iterator over CSV/TSV chunks.
#[allow(clippy::too_many_arguments)]
pub fn stream(
    file_path: &str,
    mode: &str,
    rows_per_chunk: usize,
    window_size: usize,
    overlap: usize,
    include_headers: bool,
    delimiter: Option<u8>,
    encoding: &str,
    skip_empty_rows: bool,
) -> Result<CsvStreamIterator> {
    let lower_ext = file_path.to_ascii_lowercase();
    if !lower_ext.ends_with(".csv") && !lower_ext.ends_with(".tsv") {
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

    let (sender, receiver) = mpsc::channel();
    let worker_sender = sender.clone();
    let file_path = file_path.to_string();
    let mode = mode.to_string();
    let encoding = encoding.to_string();
    let thread = thread::spawn(move || {
        let result = run_worker(
            file_path,
            mode,
            rows_per_chunk,
            window_size,
            overlap,
            include_headers,
            delimiter,
            encoding,
            skip_empty_rows,
            worker_sender,
        );
        if let Err(err) = result {
            let _ = sender.send(Err(err));
        }
    });

    Ok(CsvStreamIterator {
        receiver,
        _thread: thread,
        done: false,
        parts: Vec::new().into_iter(),
        added: 0,
    })
}
