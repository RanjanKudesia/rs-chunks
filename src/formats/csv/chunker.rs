//! CSV/TSV row + page-aware chunk builders (pure logic, ported verbatim from the
//! Python engine minus the PyO3 boundary).

use serde_json::json;

use crate::formats::xlsx::common::TITLE_SEARCH_ROWS;

use super::common::{serialize_row_kv, serialize_row_values, CsvChunkRecord, CT_ROW_GROUP};

pub(crate) fn normalize_headers(mut headers: Vec<String>, width: usize) -> Vec<String> {
    if headers.len() < width {
        headers.extend((headers.len()..width).map(|idx| format!("Column {}", idx + 1)));
    }
    headers
}

/// How many data rows the header heuristic looks at.
pub(crate) const HEADER_SNIFF_ROWS: usize = 20;

fn looks_numeric(value: &str) -> bool {
    let v = value.trim().trim_start_matches(['+', '-', '$', '£', '€']);
    let v = v.replace(',', "");
    !v.is_empty() && v.trim_end_matches('%').parse::<f64>().is_ok()
}

/// Decide whether the first record is a header row or just the first data row.
///
/// CSV has no way to say. Assuming "always a header" silently *deletes* the
/// first row of every headerless file, and with `include_headers=True` it then
/// stamps that row's values onto every other row as column labels.
///
/// The vote is per column, following the approach in Python's `csv.Sniffer`:
/// if a column's data is numeric and the first row's cell is not, that is a
/// header; if the column is textual, a first-row cell whose length differs from
/// the data's typical length is a header. Ties go to "not a header", because
/// treating data as a header loses content while the reverse only adds a
/// synthetic label.
pub(crate) fn first_row_is_header(first: &[String], data_rows: &[Vec<String>]) -> bool {
    // A file with no data rows is one row of data, not a lone header. Calling it
    // a header would return zero chunks — total content loss on a valid file.
    if data_rows.is_empty() || first.is_empty() {
        return false;
    }
    // An index column, or a spacer, may have no label. With one, the labels
    // must be the greater part and none a number, or this is a data row with a
    // value missing.
    let blank = first.iter().filter(|c| c.trim().is_empty()).count();
    if blank > 0 && (blank * 2 >= first.len() || first.iter().any(|c| looks_numeric(c))) {
        return false;
    }
    // A header cell that is itself a number is data.
    if first.iter().all(|c| looks_numeric(c)) {
        return false;
    }

    let sample: &[Vec<String>] = &data_rows[..data_rows.len().min(HEADER_SNIFF_ROWS)];
    let mut votes: i32 = 0;

    for (col, head) in first.iter().enumerate() {
        let values: Vec<&String> = sample.iter().filter_map(|r| r.get(col)).collect();
        if values.is_empty() || head.trim().is_empty() {
            continue;
        }
        let numeric = values.iter().filter(|v| looks_numeric(v)).count();
        if numeric * 2 > values.len() {
            // Numeric column: a non-numeric label above it is a header.
            votes += if looks_numeric(head) { -1 } else { 1 };
        } else {
            // Textual column: compare against the typical data length.
            let mut lengths: Vec<usize> = values.iter().map(|v| v.trim().chars().count()).collect();
            lengths.sort_unstable();
            let median = lengths[lengths.len() / 2];
            let head_len = head.trim().chars().count();
            votes += if head_len == median { -1 } else { 1 };
        }
    }
    votes > 0
}

/// Positional labels for a file whose first row is data.
pub(crate) fn synthetic_headers(width: usize) -> Vec<String> {
    (1..=width).map(|i| format!("Column {i}")).collect()
}

pub(crate) fn is_empty_row(row: &[String]) -> bool {
    row.iter().all(|value| value.trim().is_empty())
}

/// The title above the table (see the spreadsheet `Title`): its text, and the
/// number of records before the table.
pub(crate) fn split_title(records: &[Vec<String>]) -> (String, usize) {
    let mut text: Vec<&str> = Vec::new();
    for (i, record) in records.iter().take(TITLE_SEARCH_ROWS + 1).enumerate() {
        let mut filled = record.iter().filter(|v| !v.trim().is_empty());
        match (filled.next(), filled.next()) {
            (None, _) => {}
            (Some(value), None) => text.push(value),
            (Some(_), Some(_)) if text.is_empty() => break,
            (Some(_), Some(_)) => return (text.join("\n"), i),
        }
    }
    (String::new(), 0)
}

/// Read the first record plus a short lookahead, then decide whether that first
/// record was a header or the first row of data.
///
/// Streaming cannot look at the whole file, but it must reach the *same*
/// conclusion the batch path does or the two disagree about the same input
/// (#25). Buffering `HEADER_SNIFF_ROWS` rows is enough for the heuristic and
/// bounded regardless of file size.
///
/// Returns the headers to use, whether they came from the file, and the rows
/// that must be processed before the rest of the reader. `None` means the file
/// held no records at all.
pub(crate) type HeaderDecision = (Vec<String>, bool, Vec<Vec<String>>, String);

pub(crate) fn read_header_with_lookahead<R: std::io::Read>(
    records: &mut csv::StringRecordsIter<'_, R>,
    skip_empty_rows: bool,
) -> Result<Option<HeaderDecision>, String> {
    let strings = |record: csv::StringRecord| record.iter().map(str::to_string).collect();
    let mut head: Vec<Vec<String>> = Vec::new();
    for record in records.by_ref().take(TITLE_SEARCH_ROWS + 1) {
        let what = if head.is_empty() { "header" } else { "row" };
        head.push(strings(
            record.map_err(|err| format!("Failed to read CSV {what}: {err}"))?,
        ));
    }
    let (title, skip) = split_title(&head);
    let mut head = head.into_iter().skip(skip);
    let Some(mut headers): Option<Vec<String>> = head.next() else {
        return Ok(None);
    };

    let mut lookahead: Vec<Vec<String>> = Vec::new();
    // Not `chain`: every record already read must reach the caller, even the
    // ones past a full lookahead.
    let mut head = head.peekable();
    while head.peek().is_some() || lookahead.len() < HEADER_SNIFF_ROWS {
        let row: Vec<String> = match head.next() {
            Some(row) => row,
            None => match records.next() {
                Some(record) => {
                    strings(record.map_err(|err| format!("Failed to read CSV row: {err}"))?)
                }
                None => break,
            },
        };
        if skip_empty_rows && is_empty_row(&row) {
            continue;
        }
        lookahead.push(row);
    }

    let sniff = &lookahead[..lookahead.len().min(HEADER_SNIFF_ROWS)];
    let has_header = first_row_is_header(&headers, sniff);
    if !has_header {
        let width = headers
            .len()
            .max(sniff.iter().map(Vec::len).max().unwrap_or(0));
        lookahead.insert(0, std::mem::take(&mut headers));
        headers = synthetic_headers(width);
    }
    Ok(Some((headers, has_header, lookahead, title)))
}

/// A parsed delimited file: the header cells, the data rows, the delimiter byte
/// actually used (which may have been sniffed), and whether the first record was
/// treated as a header, and any title above it.
pub(crate) type ParsedCsv = (Vec<String>, Vec<Vec<String>>, u8, bool, String);

pub(crate) fn parse_csv_to_rows(table: super::table::Table, skip_empty_rows: bool) -> ParsedCsv {
    let delimiter = table.delimiter;
    let (title, skip) = split_title(&table.records);
    let mut records = table.records.into_iter().skip(skip);
    let Some(header_record) = records.next() else {
        return (Vec::new(), Vec::new(), delimiter, false, title);
    };
    let mut headers: Vec<String> = header_record;
    let mut data_rows: Vec<Vec<String>> = Vec::new();

    for row in records {
        if skip_empty_rows && is_empty_row(&row) {
            continue;
        }
        data_rows.push(row);
    }

    // CSV cannot say whether row 1 is a header. Assuming it always is deletes
    // the first row of every headerless file — and with include_headers=True,
    // stamps its values onto every other row as labels. (#26)
    // Decide from the same short lookahead streaming uses, and do NOT pad to a
    // global maximum — streaming cannot see the whole file, so any use of
    // whole-file knowledge here makes the two paths disagree on a ragged file
    // and breaks the "streaming output is identical to batch" guarantee (#25).
    // Widths are grown per emitted chunk instead, exactly as streaming does.
    let sniff = &data_rows[..data_rows.len().min(HEADER_SNIFF_ROWS)];
    let has_header = first_row_is_header(&headers, sniff);
    if !has_header {
        let width = headers
            .len()
            .max(sniff.iter().map(Vec::len).max().unwrap_or(0));
        data_rows.insert(0, std::mem::take(&mut headers));
        headers = synthetic_headers(width);
    }
    (headers, data_rows, delimiter, has_header, title)
}

/// Put the title before the first chunk's rows, once.
pub(crate) fn prefix_title(title: &mut String, content: &mut String) {
    let text = std::mem::take(title);
    if !text.is_empty() {
        *content = format!("{text}\n{content}");
    }
}

fn build_content(headers: &[String], rows: &[Vec<String>], include_headers: bool) -> String {
    rows.iter()
        .map(|row| {
            if include_headers {
                serialize_row_kv(headers, row)
            } else {
                serialize_row_values(row)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn delimiter_str(delimiter: u8) -> String {
    char::from(delimiter).to_string()
}

pub(crate) fn build_row_chunks(
    table: super::table::Table,
    rows_per_chunk: usize,
    include_headers: bool,
    skip_empty_rows: bool,
) -> Result<Vec<CsvChunkRecord>, String> {
    if rows_per_chunk == 0 {
        return Err("rows_per_chunk must be greater than 0".to_string());
    }

    let encoding = table.encoding.clone();
    let encoding = encoding.as_str();
    let (headers, data_rows, delimiter, has_header, mut title) =
        parse_csv_to_rows(table, skip_empty_rows);

    let mut chunks = Vec::new();
    let mut row_start = 1usize;
    let mut headers = headers;

    for (chunk_index, group) in data_rows.chunks(rows_per_chunk).enumerate() {
        let row_count = group.len();
        let row_end = row_start + row_count - 1;
        // Grow to the widest row seen SO FAR, not the widest in the file —
        // that is all streaming can know at this point. (#25)
        let widest = group.iter().map(Vec::len).max().unwrap_or(0);
        if widest > headers.len() {
            headers = normalize_headers(headers, widest);
        }
        let mut content = build_content(&headers, group, include_headers);
        prefix_title(&mut title, &mut content);
        chunks.push(CsvChunkRecord {
            content,
            content_type: CT_ROW_GROUP.to_string(),
            metadata: json!({
                "row_start": row_start,
                "row_end": row_end,
                "row_count": row_count,
                "col_count": headers.len(),
                "header_row": headers,
                "has_header": has_header,
                "delimiter_detected": delimiter_str(delimiter),
                "encoding": encoding.to_ascii_lowercase(),
                "chunk_index": chunk_index,
                // The file is one table block, id 0 (phase 5.1).
                "blocks": [0],
            }),
        });
        row_start = row_end + 1;
    }

    Ok(chunks)
}

pub(crate) fn build_page_aware_chunks(
    table: super::table::Table,
    rows_per_page: usize,
    include_headers: bool,
    skip_empty_rows: bool,
) -> Result<Vec<CsvChunkRecord>, String> {
    build_row_chunks(table, rows_per_page, include_headers, skip_empty_rows)
}
