//! CSV/TSV → Markdown pipe table (native).

use super::chunker::{first_row_is_header, synthetic_headers};

use super::chunker::{is_empty_row, normalize_headers};
use crate::error::{ChunkError, Result};
use crate::formats::md::inline::literal_cell;

pub fn csv_to_markdown(file_path: &str, delimiter: Option<u8>, encoding: &str) -> Result<String> {
    let path = std::path::Path::new(file_path);
    if !path.exists() {
        return Err(ChunkError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("CSV file not found: {file_path}"),
        )));
    }
    let data = std::fs::read(file_path).map_err(ChunkError::Io)?;
    csv_to_markdown_from_bytes(&data, delimiter, encoding)
}

/// No-filesystem CSV → Markdown table (wasm/browser).
pub fn csv_to_markdown_from_bytes(
    data: &[u8],
    delimiter: Option<u8>,
    encoding: &str,
) -> Result<String> {
    let table =
        super::table::Table::from_bytes(data, delimiter, encoding).map_err(ChunkError::Parse)?;
    Ok(markdown_from_table(table))
}

/// The markdown pipe table for a [`super::table::Table`].
pub(crate) fn markdown_from_table(table: super::table::Table) -> String {
    if table.no_data_line {
        return String::new();
    }
    let (title, skip) = super::chunker::split_title(&table.records);
    let mut records = table.records.into_iter().skip(skip);
    let Some(header_record) = records.next() else {
        return String::new();
    };
    let mut headers: Vec<String> = header_record;
    let mut data_rows: Vec<Vec<String>> = Vec::new();
    let mut max_width = headers.len();

    for row in records {
        if is_empty_row(&row) {
            continue;
        }
        // One pathological row must not widen every other row: the padding
        // loop below costs `rows x max_width` empty Strings, so a single
        // 1M-field row in a 1M-row file is 10^12 allocations. Excel's column
        // limit is a generous ceiling for a markdown table.
        max_width = max_width
            .max(row.len())
            .min(crate::formats::xlsx::common::MAX_SHEET_COLS);
        data_rows.push(row);
    }

    // A headerless file must not lose its first row to the header slot.
    if !first_row_is_header(&headers, &data_rows) {
        max_width = max_width.max(headers.len());
        data_rows.insert(0, std::mem::take(&mut headers));
        headers = synthetic_headers(max_width);
    }
    headers = normalize_headers(headers, max_width);

    // Cells are added while the padding budget lasts, at three bytes each; a
    // row left short is still a row of the table.
    let mut allow = crate::shared::Allowance::default();
    for row in &mut data_rows {
        allow.earn(row.iter().map(String::len).sum(), row.len());
        let more = max_width.saturating_sub(row.len()).min(allow.0 / 3);
        allow.take(more * 3);
        row.resize(row.len() + more, String::new());
    }

    if max_width == 0 {
        return String::new();
    }

    let mut out = match title.is_empty() {
        true => String::new(),
        false => format!("{}\n\n", literal_cell(&title)),
    };
    push_row(&mut out, &headers);
    // As many cells as the header has, or it is no table.
    out.push_str("\n| ");
    out.push_str(&vec!["---"; headers.len()].join(" | "));
    out.push_str(" |");
    for row in &data_rows {
        out.push('\n');
        push_row(&mut out, row);
    }
    out
}

fn push_row(out: &mut String, cells: &[String]) {
    out.push_str("| ");
    for (i, cell) in cells.iter().enumerate() {
        if i > 0 {
            out.push_str(" | ");
        }
        push_cell(out, cell);
    }
    out.push_str(" |");
}

/// One cell, with nothing in it that ends the cell or, as a line break would,
/// the row. Copied once: most cells have nothing to escape.
fn push_cell(out: &mut String, cell: &str) {
    let cell = literal_cell(cell);
    let mut rest: &str = &cell;
    while let Some(at) = rest.find(['|', '\n', '\r']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix('|') {
            out.push_str("\\|");
            rest = after;
        } else {
            out.push(' ');
            rest = rest.strip_prefix("\r\n").unwrap_or(&rest[1..]);
        }
    }
    out.push_str(rest);
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_cell_stays_in_its_cell() {
        let mut out = String::new();
        super::push_cell(&mut out, "a|b\r\nc\r\rd\n|é<b>\\|");
        assert_eq!(out, "a\\|b c  d \\|é\\<b>\\\\\\|");
    }
}
