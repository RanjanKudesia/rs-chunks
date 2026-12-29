use crate::entities::read_event_folding_entities;
use std::collections::HashMap;
use std::io::Read;

use calamine::Data;
use quick_xml::events::Event;
use quick_xml::Reader as XmlReader;
use serde_json::json;

use super::common::{
    build_headers, detect_header_row, parse_range_ref, row_is_empty_public, row_line,
    split_lines_below, stamp_last, widest, Title, XlsxChunkRecord, CT_PAGE_AWARE, MAX_SHEET_ROWS,
};

fn clean_range_ref(raw: &str) -> Option<String> {
    let after_exclaim = raw.trim().split('!').next_back()?;
    let clean = after_exclaim.replace('$', "");
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

pub(super) fn col_index_to_letter(mut idx: usize) -> String {
    idx += 1;
    let mut out = String::new();
    while idx > 0 {
        let rem = (idx - 1) % 26;
        out.insert(0, (b'A' + rem as u8) as char);
        idx = (idx - 1) / 26;
    }
    out
}

pub(super) fn range_ref_from_indices(
    start_row: usize,
    start_col: usize,
    end_row: usize,
    end_col: usize,
) -> String {
    format!(
        "{}{}:{}{}",
        col_index_to_letter(start_col),
        start_row + 1,
        col_index_to_letter(end_col),
        end_row + 1
    )
}

fn row_slice_with_fill(row: &[Data], start_col: usize, end_col: usize) -> Vec<Data> {
    (start_col..=end_col)
        .map(|idx| row.get(idx).cloned().unwrap_or(Data::Empty))
        .collect()
}

/// A print area's rectangle; `A:C` is whole columns and `1:3` whole rows.
fn print_rect(area: &str) -> Option<(usize, usize, usize, usize)> {
    parse_range_ref(area).or_else(|| {
        let (a, b) = area.split_once(':')?;
        let all = |is: fn(&u8) -> bool| {
            [a, b]
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|c| is(&c)))
        };
        if all(u8::is_ascii_alphabetic) {
            parse_range_ref(&format!("{a}1:{b}{MAX_SHEET_ROWS}"))
        } else if all(u8::is_ascii_digit) {
            parse_range_ref(&format!("A{a}:XFD{b}"))
        } else {
            None
        }
    })
}

/// How often print areas may cover the used range in all. They hardly overlap
/// in a real workbook; a small file can repeat one thousands of times.
const MAX_COVERS: usize = 8;

/// Whether `areas` cover the used range more often than that.
fn cover_too_much(
    areas: &[(usize, usize, usize, usize)],
    (base_row, base_col): (usize, usize),
    rows: &[&[Data]],
) -> bool {
    let shared = |from: usize, to: usize, base: usize, len: usize| {
        (to + 1).min(base + len).saturating_sub(from.max(base))
    };
    let columns = rows[0].len();
    let covered = areas.iter().fold(0usize, |sum, &(r0, c0, r1, c1)| {
        let cells = shared(r0, r1, base_row, rows.len()) * shared(c0, c1, base_col, columns);
        sum.saturating_add(cells)
    });
    covered > MAX_COVERS * rows.len() * columns
}

/// Empty columns a print area may add beside the data before it is cut to it.
const SPARE_COLS: usize = 256;

/// The part of the print area `(r0, c0, r1, c1)` to read, `None` when it holds
/// no data. Rows are those of the sheet's used range; so are the columns when
/// rows were cut, or the area is far wider than the data.
fn data_in(
    (r0, c0, r1, c1): (usize, usize, usize, usize),
    (base_row, base_col): (usize, usize),
    rows: &[&[Data]],
) -> Option<(usize, usize, usize, usize)> {
    let last_row = base_row + rows.len() - 1;
    let last_col = base_col + rows[0].len().checked_sub(1)?;
    let (top, bottom) = (r0.max(base_row), r1.min(last_row));
    let cut = (top, bottom) != (r0, r1) || c1 > last_col + SPARE_COLS || c0 + SPARE_COLS < base_col;
    let (left, right) = if cut {
        (c0.max(base_col), c1.min(last_col))
    } else {
        (c0, c1)
    };
    let columns = left.max(base_col) - base_col..(right.min(last_col) + 1).saturating_sub(base_col);
    if top > bottom || left > right || columns.is_empty() {
        return None;
    }
    rows[top - base_row..=bottom - base_row]
        .iter()
        .any(|row| !row_is_empty_public(&row[columns.clone()]))
        .then_some((top, left, bottom, right))
}

/// Print areas per sheet index. Each entry is one rectangle as
/// `(first_row, first_col, last_row, last_col)`; a sheet may declare several.
pub(super) type PrintAreasBySheet = HashMap<usize, Vec<(usize, usize, usize, usize)>>;

pub(super) fn parse_print_areas_for_workbook(data: &[u8]) -> Result<PrintAreasBySheet, String> {
    let mut archive =
        match crate::formats::zip_limits::open_workbook(std::io::Cursor::new(data.to_vec()), "") {
            Ok(a) => a,
            Err(_) => return Ok(HashMap::new()), // Not a ZIP archive (e.g. XLS) — no print areas
        };

    let mut workbook_xml = match archive.by_name("xl/workbook.xml") {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(HashMap::new()),
        Err(e) => {
            return Err(format!(
                "Failed to open 'xl/workbook.xml' in xlsx archive: {e}"
            ))
        }
    };

    let mut bytes = Vec::new();
    workbook_xml
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read 'xl/workbook.xml': {e}"))?;

    let mut reader = XmlReader::from_reader(bytes.as_slice());
    let mut buf = Vec::new();

    let mut in_print_area_defined_name = false;
    let mut current_local_sheet_id: Option<usize> = None;
    let mut text_buf = String::new();
    let mut out: HashMap<usize, Vec<(usize, usize, usize, usize)>> = HashMap::new();

    loop {
        // Entity references arrive as their own event; fold them back into text.
        let mut spill = String::new();
        match read_event_folding_entities!(reader, &mut buf, &mut spill) {
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("Failed to parse workbook XML: {e}")),
            Ok(Event::Start(ref e)) => {
                let name_bytes = e.name().as_ref().to_vec();
                let local = name_bytes
                    .rsplit(|b| *b == b':')
                    .next()
                    .unwrap_or(name_bytes.as_slice());
                if local == b"definedName" {
                    let mut is_print_area = false;
                    let mut local_sheet_id = None;
                    for attr in e.attributes().flatten() {
                        let key_bytes = attr.key.as_ref().to_vec();
                        let key_local = key_bytes
                            .rsplit(|b| *b == b':')
                            .next()
                            .unwrap_or(key_bytes.as_slice());
                        let value = String::from_utf8_lossy(attr.value.as_ref()).into_owned();
                        if key_local == b"name" && value == "_xlnm.Print_Area" {
                            is_print_area = true;
                        } else if key_local == b"localSheetId" {
                            local_sheet_id = value.parse::<usize>().ok();
                        }
                    }
                    if is_print_area {
                        in_print_area_defined_name = true;
                        current_local_sheet_id = local_sheet_id;
                        text_buf.clear();
                    }
                }
            }
            Ok(Event::Text(t)) if in_print_area_defined_name => {
                text_buf.push_str(&String::from_utf8_lossy(t.as_ref()));
            }
            Ok(Event::End(ref e)) => {
                let name_bytes = e.name().as_ref().to_vec();
                let local = name_bytes
                    .rsplit(|b| *b == b':')
                    .next()
                    .unwrap_or(name_bytes.as_slice());
                if in_print_area_defined_name && local == b"definedName" {
                    if let Some(sheet_idx) = current_local_sheet_id {
                        for raw_part in text_buf.split(',') {
                            let Some(clean) = clean_range_ref(raw_part) else {
                                continue;
                            };
                            let Some((sr, sc, er, ec)) = print_rect(&clean) else {
                                continue;
                            };
                            out.entry(sheet_idx).or_default().push((sr, sc, er, ec));
                        }
                    }
                    in_print_area_defined_name = false;
                    current_local_sheet_id = None;
                    text_buf.clear();
                }
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(out)
}

pub fn build_page_aware_chunks(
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

    let mut first_sheet_error: Option<String> = None;
    let mut skipped_sheets: Vec<String> = Vec::new();
    for sheet in book.select(&sheet_names)? {
        let sheet_name = sheet.name.clone();
        let sheet_index = sheet.index;

        // A sheet calamine cannot read (chart sheets, XLM macro sheets) must not
        // take the whole workbook down with it — skip it and keep going.
        let range = match sheet.range() {
            Ok(range) => range,
            Err(e) => {
                first_sheet_error.get_or_insert(e);
                skipped_sheets.push(sheet_name.clone());
                continue;
            }
        };
        let (base_row, base_col) = range
            .start()
            .map(|(r, c)| (r as usize, c as usize))
            .unwrap_or((0, 0));

        let rows: Vec<&[Data]> = range.rows().collect();
        if rows.is_empty() {
            continue;
        }

        // Areas with no data in them count for nothing: a sheet left without
        // one is read whole, as if it had none.
        let areas: Vec<_> = sheet
            .print_areas
            .iter()
            .filter(|areas| !cover_too_much(areas, (base_row, base_col), &rows))
            .flatten()
            .filter_map(|&area| Some((area, data_in(area, (base_row, base_col), &rows)?)))
            .collect();
        if !areas.is_empty() {
            let mut region_index = 0usize;
            for (declared, (start_row, start_col, end_row, end_col)) in &areas {
                let local_row_start = start_row - base_row;
                let local_row_end = end_row - base_row;

                let col_count = end_col - start_col + 1;
                let region_rows_owned: Vec<Vec<Data>> = (local_row_start..=local_row_end)
                    .map(|rid| {
                        (*start_col..=*end_col)
                            .map(|c| c.checked_sub(base_col).and_then(|i| rows[rid].get(i)))
                            .map(|cell| cell.cloned().unwrap_or(Data::Empty))
                            .collect()
                    })
                    .collect();
                let region_row_refs: Vec<&[Data]> =
                    region_rows_owned.iter().map(|r| r.as_slice()).collect();

                let mut title = Title::of(&region_row_refs, *start_row);
                let first_row = start_row + title.skip;
                let region_row_refs = &region_row_refs[title.skip..];
                let header_row_index = detect_header_row(region_row_refs);
                let headers =
                    build_headers(region_row_refs, header_row_index, col_count, *start_col);
                let data_start = super::common::data_start_with_header_fallback(
                    region_row_refs,
                    header_row_index,
                    skip_empty_rows,
                );

                let mut data_lines = Vec::new();
                let mut line_rows = Vec::new();
                for (rid, row) in region_row_refs.iter().enumerate().skip(data_start) {
                    if skip_empty_rows && row_is_empty_public(row) {
                        continue;
                    }
                    let line = row_line(&headers, row, include_headers, col_count, &mut allow);
                    data_lines.push(line);
                    line_rows.push(first_row + rid);
                }

                let &(r0, c0, r1, c1) = declared;
                let print_area_ref = range_ref_from_indices(r0, c0, r1, c1);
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
                        content_type: CT_PAGE_AWARE.to_string(),
                        metadata: json!({
                            "sheet_name": allow.label(&sheet_name),
                            "sheet_index": sheet_index,
                            "blocks": [sheet.table_id],
                            "has_print_area": true,
                            "print_area_ref": print_area_ref,
                            "start_row": start_row,
                            "end_row": end_row,
                            "start_col": start_col,
                            "end_col": end_col,
                            "row_count": row_count,
                            "col_count": col_count,
                            "header_row": allow.header_row(&headers, widest(region_row_refs, first_row, &shown, 0)),
                            "region_index": region_index,
                            "chunk_index": chunk_index,
                            "is_split": is_split,
                            "split_part": if is_split { Some(split_part) } else { None::<usize> },
                        }),
                    });
                    stamp_last(&mut chunks, sheet, shown, *start_col, col_count);
                    chunk_index += 1;
                }
                region_index += 1;
            }
        } else {
            if rows.iter().all(|row| row_is_empty_public(row)) {
                continue;
            }

            let col_count = rows.iter().map(|row| row.len()).max().unwrap_or(0);
            if col_count == 0 {
                continue;
            }

            let mut title = Title::of(&rows, base_row);
            let table_rows = &rows[title.skip..];
            let header_row_index = detect_header_row(table_rows);
            let headers = build_headers(table_rows, header_row_index, col_count, base_col);
            let data_start = super::common::data_start_with_header_fallback(
                table_rows,
                header_row_index,
                skip_empty_rows,
            );

            let mut data_lines = Vec::new();
            let mut line_rows = Vec::new();
            let first_row = base_row + title.skip;
            for (rid, row) in table_rows.iter().enumerate().skip(data_start) {
                let filled = row_slice_with_fill(row, 0, col_count - 1);
                if skip_empty_rows && row_is_empty_public(&filled) {
                    continue;
                }
                let line = row_line(&headers, &filled, include_headers, col_count, &mut allow);
                data_lines.push(line);
                line_rows.push(first_row + rid);
            }

            let start_row = base_row;
            let end_row = base_row + rows.len().saturating_sub(1);
            let start_col = base_col;
            let end_col = base_col + col_count.saturating_sub(1);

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
                    content_type: CT_PAGE_AWARE.to_string(),
                    metadata: json!({
                        "sheet_name": allow.label(&sheet_name),
                        "sheet_index": sheet_index,
                        "blocks": [sheet.table_id],
                        "has_print_area": false,
                        "print_area_ref": Option::<String>::None,
                        "start_row": start_row,
                        "end_row": end_row,
                        "start_col": start_col,
                        "end_col": end_col,
                        "row_count": row_count,
                        "col_count": col_count,
                        "header_row": allow.header_row(&headers, widest(table_rows, first_row, &shown, 0)),
                        "region_index": split_part,
                        "chunk_index": chunk_index,
                        "is_split": is_split,
                        "split_part": if is_split { Some(split_part) } else { None::<usize> },
                    }),
                });
                stamp_last(&mut chunks, sheet, shown, base_col, col_count);
                chunk_index += 1;
            }
        }
    }
    // Nothing came out and a sheet failed to read: not an empty workbook,
    // it is an unreadable one — surface the first failure rather than
    // returning success with no chunks.
    if chunks.is_empty() {
        if let Some(e) = first_sheet_error {
            return Err(e);
        }
    }

    super::common::stamp_skipped_sheets(&mut chunks, &skipped_sheets);
    Ok(chunks)
}
