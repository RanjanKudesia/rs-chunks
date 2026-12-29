use calamine::Data;
use serde_json::json;

use super::common::{
    cell_to_string, detect_header_row, row_is_empty_public, row_line, split_lines_below,
    stamp_last, widest, Title, XlsxChunkRecord, CT_SHEET,
};

fn row_slice_with_fill(row: &[Data], col_count: usize) -> Vec<Data> {
    (0..col_count)
        .map(|idx| row.get(idx).cloned().unwrap_or(Data::Empty))
        .collect()
}

fn build_headers(
    rows: &[&[Data]],
    header_row_index: Option<usize>,
    col_count: usize,
) -> Vec<String> {
    let mut headers = Vec::with_capacity(col_count);
    for idx in 0..col_count {
        let header = header_row_index
            .and_then(|row_index| rows.get(row_index))
            .and_then(|row| row.get(idx))
            .map(cell_to_string)
            .unwrap_or_default();
        if header.trim().is_empty() {
            headers.push(format!("Column {}", idx + 1));
        } else {
            headers.push(header);
        }
    }
    headers
}

pub fn build_sheet_chunks(
    book: &super::book::Book,
    include_headers: bool,
    sheet_names: Vec<String>,
    skip_empty_rows: bool,
    max_chunk_chars: usize,
) -> Result<Vec<XlsxChunkRecord>, String> {
    if max_chunk_chars == 0 {
        return Err("max_chunk_chars must be > 0".to_string());
    }

    let mut chunks = Vec::new();
    let mut allow = crate::shared::Allowance::default();
    let mut chunk_index = 0usize;

    let mut readable_sheets = 0usize;
    let mut first_sheet_error: Option<String> = None;
    let mut skipped_sheets: Vec<String> = Vec::new();
    for sheet in book.select(&sheet_names)? {
        let sheet_name = sheet.name.clone();
        let sheet_index = sheet.index;

        // A sheet calamine cannot read (chart sheets, XLM macro sheets) must not
        // take the whole workbook down with it — skip it and keep going.
        let range = match sheet.range() {
            Ok(range) => {
                readable_sheets += 1;
                range
            }
            Err(e) => {
                first_sheet_error.get_or_insert(e);
                skipped_sheets.push(sheet_name.clone());
                continue;
            }
        };

        let rows: Vec<&[Data]> = range.rows().collect();
        if rows.is_empty() {
            continue;
        }
        if rows.iter().all(|row| row_is_empty_public(row)) {
            continue;
        }

        let col_count = rows.iter().map(|row| row.len()).max().unwrap_or(0);
        if col_count == 0 {
            continue;
        }

        let (base_row, base_col) = range
            .start()
            .map_or((0, 0), |(r, c)| (r as usize, c as usize));
        let mut title = Title::of(&rows, base_row);
        let base_row = base_row + title.skip;
        let rows = &rows[title.skip..];
        let header_row_index = detect_header_row(rows);
        let headers = build_headers(rows, header_row_index, col_count);
        let data_start_row = header_row_index.map_or(0, |idx| idx + 1);

        let mut data_lines: Vec<String> = Vec::new();
        let mut line_rows: Vec<usize> = Vec::new();
        for (row_index, row) in rows.iter().enumerate().skip(data_start_row) {
            let values = row_slice_with_fill(row, col_count);
            if skip_empty_rows && row_is_empty_public(&values) {
                continue;
            }
            let line = row_line(&headers, &values, include_headers, col_count, &mut allow);
            data_lines.push(line);
            line_rows.push(base_row + row_index);
        }

        // F2 guard: if the only content was consumed as a header (e.g. a single
        // merged title cell), don't emit an empty sheet — surface that content.
        if data_lines.is_empty() {
            if let Some(hrow) = header_row_index.and_then(|idx| rows.get(idx)) {
                let values = row_slice_with_fill(hrow, col_count);
                if !row_is_empty_public(&values) {
                    data_lines.push(row_line(&headers, &values, false, col_count, &mut allow));
                    line_rows.extend(header_row_index.map(|i| base_row + i));
                }
            }
        }

        let table_names = sheet.table_names.clone()?;
        let split_parts = split_lines_below(data_lines, max_chunk_chars, title.reserved());
        let is_split = split_parts.len() > 1;

        let mut line_rows = line_rows.into_iter();
        for (split_part, part) in split_parts.into_iter().enumerate() {
            if part.is_empty() {
                continue;
            }
            let row_count = part.len();
            let mut content = part.join("\n");
            let mut shown = title.prefix(&mut content);
            shown.extend(line_rows.by_ref().take(row_count));

            chunks.push(XlsxChunkRecord {
                content,
                content_type: CT_SHEET.to_string(),
                metadata: json!({
                    "sheet_name": allow.label(&sheet_name),
                    "sheet_index": sheet_index,
                    "blocks": [sheet.table_id],
                    "row_count": row_count,
                    "col_count": col_count,
                    "header_row": allow.header_row(&headers, widest(rows, base_row, &shown, 0)),
                    "has_named_tables": !table_names.is_empty(),
                    "named_tables": table_names.iter().map(|n| allow.label(n)).collect::<Vec<_>>(),
                    "chunk_index": chunk_index,
                    "is_split": is_split,
                    "split_part": if is_split { Some(split_part) } else { None::<usize> },
                }),
            });
            stamp_last(&mut chunks, sheet, shown, base_col, col_count);
            chunk_index += 1;
        }
    }
    // Every selected sheet failed to read: this is not an empty workbook,
    // it is an unreadable one — surface the first failure rather than
    // returning success with no chunks.
    if readable_sheets == 0 {
        if let Some(e) = first_sheet_error {
            return Err(e);
        }
    }

    super::common::stamp_skipped_sheets(&mut chunks, &skipped_sheets);
    Ok(chunks)
}
