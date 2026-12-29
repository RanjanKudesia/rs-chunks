use crate::shared::Allowance;
use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};
use serde_json::Value;
use std::borrow::Cow;

use crate::formats::xlsx::common::TITLE_SEARCH_ROWS;
use crate::text_encoding::{decode_text, sniffs_utf16};
use std::fs;

pub const CT_ROW_GROUP: &str = "row_group";
pub const CT_ROW_WINDOW: &str = "row_window";

#[derive(Debug, Clone)]
pub struct CsvChunkRecord {
    pub content: String,
    pub content_type: String,
    pub metadata: Value,
}

fn strip_bom(bytes: &[u8]) -> &[u8] {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &bytes[3..]
    } else {
        bytes
    }
}

/// An encoding name a CSV/TSV caller may pass, resolved in one place for the
/// batch and streaming readers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CsvEncoding {
    Auto,
    Utf8,
    Utf8Bom,
    Latin1,
    Windows1252,
    Cp037,
    Cp500,
}

impl CsvEncoding {
    pub(super) fn parse(label: &str) -> Result<Self, String> {
        Ok(match label.to_ascii_lowercase().as_str() {
            "auto" => Self::Auto,
            "utf-8" => Self::Utf8,
            "utf-8-bom" => Self::Utf8Bom,
            "latin-1" => Self::Latin1,
            "windows-1252" => Self::Windows1252,
            "cp037" => Self::Cp037,
            "cp500" => Self::Cp500,
            other => return Err(format!("Unsupported encoding: {other}")),
        })
    }
}

/// A whole file's bytes as text.
pub(super) fn decode_to_utf8(bytes: &[u8], encoding: &str) -> Result<String, String> {
    let strict = |codec: &'static Encoding, bytes: &[u8], name: &str| {
        let (decoded, _, had_errors) = codec.decode(bytes);
        if had_errors {
            return Err(format!(
                "Failed to decode CSV bytes as {name} without replacement"
            ));
        }
        Ok(decoded.into_owned())
    };
    match CsvEncoding::parse(encoding)? {
        // Detect like the `.txt` path does. The same latin-1 bytes decoded fine
        // as `.txt` and raised `Failed to decode CSV bytes as utf-8` as `.csv` —
        // an inconsistency between the two.
        //
        // UTF-8 is attempted **strictly first**, so every file that already
        // decoded keeps byte-identical output; detection only runs where the old
        // code would have returned an error. That makes this strictly more
        // permissive: no previously-succeeding call changes.
        // BOM-less UTF-16 of ASCII text is also valid UTF-8, NULs and all, so
        // it has to be asked about first.
        CsvEncoding::Auto if sniffs_utf16(bytes) => Ok(decode_text(bytes).0),
        CsvEncoding::Auto => {
            Ok(strict(UTF_8, strip_bom(bytes), "utf-8").unwrap_or_else(|_| decode_text(bytes).0))
        }
        CsvEncoding::Utf8 => strict(UTF_8, bytes, "utf-8"),
        CsvEncoding::Utf8Bom => strict(UTF_8, strip_bom(bytes), "utf-8-bom"),
        // The Encoding Standard reads the label latin-1 as windows-1252.
        CsvEncoding::Latin1 => strict(WINDOWS_1252, bytes, "latin-1"),
        CsvEncoding::Windows1252 => strict(WINDOWS_1252, bytes, "windows-1252"),
        CsvEncoding::Cp037 => Ok(crate::text_encoding::decode_ebcdic(bytes, false)),
        CsvEncoding::Cp500 => Ok(crate::text_encoding::decode_ebcdic(bytes, true)),
    }
}

fn is_comment_or_empty_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.is_empty() || trimmed.starts_with('#')
}

pub(crate) fn first_data_line(text: &str) -> Option<&str> {
    text.lines().find(|line| !is_comment_or_empty_line(line))
}

/// The delimiter of the first line that has one, a title above the table having
/// none. Below such a line a `;`, `|` or tab must be in the next line too: one
/// alone may be the text of a one-column file. A `#` line counts only when there
/// is nothing else. `None`: every line is blank.
pub(crate) fn sniff_delimiter<S: AsRef<str>, E>(
    lines: impl Iterator<Item = Result<S, E>>,
) -> Result<Option<u8>, E> {
    let mut only_hash = None;
    let mut seen = 0;
    let mut before = None;
    for line in lines {
        let line = line?;
        let line = line.as_ref();
        if line.trim().is_empty() {
            continue;
        }
        if is_comment_or_empty_line(line) {
            only_hash.get_or_insert_with(|| detect_delimiter(line));
            continue;
        }
        if before.is_some_and(|d| line.contains(d as char)) {
            return Ok(before);
        }
        let found = delimiter_in(line);
        if found.is_some() && (seen == 0 || found == Some(b',')) {
            return Ok(found);
        }
        before = found;
        seen += 1;
        if seen > TITLE_SEARCH_ROWS + 1 {
            break;
        }
    }
    Ok(if seen > 0 { Some(b',') } else { only_hash })
}

pub fn detect_delimiter(first_line: &str) -> u8 {
    delimiter_in(first_line).unwrap_or(b',')
}

fn delimiter_in(first_line: &str) -> Option<u8> {
    let candidates = [(',', 0usize), ('\t', 1usize), (';', 2usize), ('|', 3usize)];
    let mut counts = [0usize; 4];
    let mut in_quotes = false;
    let chars: Vec<char> = first_line.chars().collect();
    let mut idx = 0usize;

    while idx < chars.len() {
        let ch = chars[idx];
        if ch == '"' {
            if idx + 1 < chars.len() && chars[idx + 1] == '"' {
                idx += 2;
                continue;
            }
            in_quotes = !in_quotes;
            idx += 1;
            continue;
        }
        if !in_quotes {
            for (candidate, slot) in candidates {
                if ch == candidate {
                    counts[slot] += 1;
                }
            }
        }
        idx += 1;
    }

    let mut winner = 0usize;
    for i in 1..counts.len() {
        if counts[i] > counts[winner] {
            winner = i;
        }
    }
    (counts[winner] > 0).then_some(candidates[winner].0 as u8)
}

pub fn read_to_utf8(file_path: &str, encoding: &str) -> Result<String, String> {
    let bytes = fs::read(file_path).map_err(|e| format!("Failed to read file: {e}"))?;
    decode_to_utf8(&bytes, encoding)
}

pub fn read_first_data_line(file_path: &str, encoding: &str) -> Result<Option<String>, String> {
    let bytes = fs::read(file_path).map_err(|e| format!("Failed to read file: {e}"))?;
    let text = decode_to_utf8(&bytes, encoding)?;
    Ok(first_data_line(&text).map(|line| line.to_string()))
}

/// Decode raw CSV bytes to UTF-8 (no filesystem) — the wasm/bytes path.
/// First non-comment/non-empty line of raw CSV bytes (for delimiter detection).
pub fn first_data_line_of(bytes: &[u8], encoding: &str) -> Result<Option<String>, String> {
    let text = decode_to_utf8(bytes, encoding)?;
    Ok(first_data_line(&text).map(|line| line.to_string()))
}

fn row_label(headers: &[String], idx: usize) -> Cow<'_, str> {
    match headers.get(idx) {
        // The length first: trimming a long blank name on every row is slow.
        Some(name) if name.len() > 256 || !name.trim().is_empty() => name.into(),
        _ => format!("Column {}", idx + 1).into(),
    }
}

pub fn serialize_row_kv(headers: &[String], row: &[String]) -> String {
    kv_row(headers, row, &mut Allowance(usize::MAX, usize::MAX))
}

/// `row` as `label: value` entries, then empty ones for the columns it lacks
/// while the allowance lasts: a wide header over many short rows is else
/// columns times rows of output.
fn kv_row(headers: &[String], row: &[String], allow: &mut Allowance) -> String {
    let mut entries: Vec<String> = row
        .iter()
        .enumerate()
        .map(|(idx, value)| format!("{}: {value}", allow.label(&row_label(headers, idx))))
        .collect();
    for idx in row.len()..headers.len() {
        let name = row_label(headers, idx);
        // With the ": " after it and the " | " before it.
        if !allow.take(name.len().min(256) + 5) {
            break;
        }
        entries.push(format!("{}: ", allow.label(&name)));
    }
    entries.join(" | ")
}

/// The rows of one chunk as text.
pub(crate) fn rows_text(
    headers: &[String],
    rows: &[Vec<String>],
    include_headers: bool,
    allow: &mut Allowance,
) -> String {
    rows.iter()
        .map(|row| {
            allow.earn(row.iter().map(String::len).sum(), row.len());
            if include_headers {
                kv_row(headers, row, allow)
            } else {
                serialize_row_values(row)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn serialize_row_values(row: &[String]) -> String {
    row.join(" | ")
}

/// The records of `reader`, each as its cells. Not `Reader::records`: that
/// copies the whole buffer of the widest record so far for every record after
/// it, which is that width times the number of rows.
pub(crate) fn cell_records<R: std::io::Read>(
    mut reader: csv::Reader<R>,
) -> impl Iterator<Item = csv::Result<Vec<String>>> {
    let mut record = csv::StringRecord::new();
    std::iter::from_fn(move || match reader.read_record(&mut record) {
        Ok(false) => None,
        Ok(true) => {
            let cells = record.iter().map(str::to_string).collect();
            if record.len() > 1024 || record.as_slice().len() > 64 << 10 {
                record = csv::StringRecord::new();
            }
            Some(Ok(cells))
        }
        Err(err) => Some(Err(err)),
    })
}
