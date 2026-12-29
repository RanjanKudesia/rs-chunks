use std::io::Read;

use calamine::Data;
use quick_xml::events::Event;
use quick_xml::name::QName;
use quick_xml::Reader as XmlReader;
use serde_json::json;
use zip::ZipArchive;

use super::common::{
    build_headers, detect_contiguous_regions, header_below_title, parse_range_ref,
    row_is_empty_public, row_line, stamp_last, widest, Title, XlsxChunkRecord, CT_TABLE,
};
use super::merged::fill_header;

#[derive(Debug, Clone)]
pub struct TableInfo {
    pub name: Option<String>,
    pub is_named_table: bool,
    /// Whether the source *declares* where the header row is.
    ///
    /// An OOXML table part does (`headerRowCount`), so its first row is the
    /// header. An ODF named range does not — it is a label over a rectangle and
    /// makes no claim about headers — so an ODS-named region keeps whatever the
    /// heuristic decided and gains only its name (TECH_DEBT #20).
    pub declares_header: bool,
    pub start_row: usize,
    pub end_row: usize,
    pub start_col: usize,
    pub end_col: usize,
    pub headers: Vec<String>,
}

pub(super) fn read_zip_entry(
    archive: &mut ZipArchive<std::io::Cursor<Vec<u8>>>,
    name: &str,
) -> Result<Option<Vec<u8>>, String> {
    match archive.by_name(name) {
        Ok(mut entry) => {
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .map_err(|e| format!("Failed to read '{name}': {e}"))?;
            Ok(Some(buf))
        }
        Err(zip::result::ZipError::FileNotFound) => Ok(None),
        Err(e) => Err(format!("Failed to open '{name}' in xlsx archive: {e}")),
    }
}

fn local_name(name: QName<'_>) -> Vec<u8> {
    let bytes = name.as_ref();
    let idx = bytes
        .iter()
        .rposition(|b| *b == b':')
        .map(|i| i + 1)
        .unwrap_or(0);
    bytes[idx..].to_vec()
}

/// Attribute values are stored escaped (`R&amp;D`, `&quot;`), so every read
/// goes through the shared entity resolver — relationship `Target`s, table and
/// named-range names, and `xlink:href` alike.
fn attr_value(attr: &quick_xml::events::attributes::Attribute<'_>) -> String {
    crate::entities::decode_attr(attr)
}

fn resolve_target(base_dir: &str, target: &str) -> String {
    if target.starts_with('/') {
        return target.trim_start_matches('/').to_string();
    }
    let mut parts: Vec<&str> = base_dir.split('/').collect();
    for segment in target.split('/') {
        match segment {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn parse_table_relationship_targets(rels_xml: &[u8]) -> Result<Vec<String>, String> {
    let mut reader = XmlReader::from_reader(rels_xml);
    let mut buf = Vec::new();
    let mut targets = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("Failed to parse worksheet relationships XML: {e}")),
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e))
                if local_name(e.name()).as_slice() == b"Relationship" =>
            {
                let mut rel_type = String::new();
                let mut target = String::new();
                for attr in e.attributes().flatten() {
                    let key = local_name(QName(attr.key.as_ref()));
                    if key.as_slice() == b"Type" {
                        rel_type = attr_value(&attr);
                    } else if key.as_slice() == b"Target" {
                        target = attr_value(&attr);
                    }
                }
                if rel_type.ends_with("/table") && !target.is_empty() {
                    targets.push(target);
                }
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(targets)
}

fn parse_table_definition(table_xml: &[u8]) -> Result<Option<TableInfo>, String> {
    let mut reader = XmlReader::from_reader(table_xml);
    let mut buf = Vec::new();

    let mut table_name: Option<String> = None;
    let mut display_name: Option<String> = None;
    let mut range_ref: Option<String> = None;
    let mut headers: Vec<String> = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("Failed to parse table XML: {e}")),
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let lname = local_name(e.name());
                if lname.as_slice() == b"table" {
                    for attr in e.attributes().flatten() {
                        let key = local_name(QName(attr.key.as_ref()));
                        let value = attr_value(&attr);
                        if key.as_slice() == b"name" {
                            table_name = Some(value);
                        } else if key.as_slice() == b"displayName" {
                            display_name = Some(value);
                        } else if key.as_slice() == b"ref" {
                            range_ref = Some(value);
                        }
                    }
                } else if lname.as_slice() == b"tableColumn" {
                    for attr in e.attributes().flatten() {
                        let key = local_name(QName(attr.key.as_ref()));
                        if key.as_slice() == b"name" {
                            headers.push(attr_value(&attr));
                        }
                    }
                }
            }
            _ => {}
        }
        buf.clear();
    }

    let Some(range_ref) = range_ref else {
        return Ok(None);
    };
    let Some((start_row, start_col, end_row, end_col)) = parse_range_ref(&range_ref) else {
        return Ok(None);
    };

    Ok(Some(TableInfo {
        name: table_name.or(display_name),
        is_named_table: true,
        declares_header: true,
        start_row,
        end_row,
        start_col,
        end_col,
        headers,
    }))
}

/// The cells of sheet columns `start_col..=end_col` from a row whose first
/// cell is in sheet column `base_col`.
fn get_row_values(row: &[Data], base_col: usize, start_col: usize, end_col: usize) -> Vec<Data> {
    (start_col..=end_col)
        .map(|col| col.checked_sub(base_col).and_then(|i| row.get(i)))
        .map(|cell| cell.cloned().unwrap_or(Data::Empty))
        .collect()
}

fn split_lines_by_max_chars(
    lines: Vec<(usize, String)>,
    max_chunk_chars: usize,
    reserved: usize,
) -> Vec<Vec<(usize, String)>> {
    if lines.is_empty() {
        return Vec::new();
    }

    let mut parts: Vec<Vec<(usize, String)>> = Vec::new();
    let mut current: Vec<(usize, String)> = Vec::new();
    let mut current_len = reserved;

    for (row_index, line) in lines {
        let line_len = line.len();
        let sep_len = if current.is_empty() { 0 } else { 1 };
        let proposed = current_len + sep_len + line_len;
        if !current.is_empty() && proposed > max_chunk_chars {
            parts.push(current);
            current = vec![(row_index, line)];
            current_len = line_len;
        } else {
            current.push((row_index, line));
            current_len = proposed;
        }
    }

    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

pub(super) fn read_named_tables_for_sheet(
    archive: &mut ZipArchive<std::io::Cursor<Vec<u8>>>,
    sheet_index_1based: usize,
    sheet_name: &str,
) -> Result<Vec<TableInfo>, String> {
    // `.xlsx`/`.xlsm`/`.xltx`/`.xltm` name the part `sheetN.xml.rels`; `.xlsb`
    // names it `sheetN.bin.rels`. The referenced table parts are XML either way.
    //
    // This lookup is a second implementation of the one in
    // `common.rs::get_named_table_names_for_sheet`, and it had drifted: only
    // that one knew about `.bin.rels`, so a `.xlsb` workbook with real tables
    // would have `sheet` mode list them while `table` mode reported every
    // region unnamed (TECH_DEBT #20).
    // Prefer the workbook relationship: the sheet's position is not its part
    // number, so the ordinal read tables from the wrong sheet on any workbook
    // whose parts are not in sheet order (see `common::resolve_sheet_part`).
    let resolved = super::common::resolve_sheet_part(archive, sheet_name)
        .map(|p| super::common::sheet_rels_path(&p));
    let xml_rels = resolved
        .clone()
        .unwrap_or_else(|| format!("xl/worksheets/_rels/sheet{}.xml.rels", sheet_index_1based));
    let bin_rels = resolved
        .unwrap_or_else(|| format!("xl/worksheets/_rels/sheet{}.bin.rels", sheet_index_1based));
    let rels_xml = match read_zip_entry(archive, &xml_rels)? {
        Some(x) => x,
        None => match read_zip_entry(archive, &bin_rels)? {
            Some(x) => x,
            None => return Ok(Vec::new()),
        },
    };

    let targets = parse_table_relationship_targets(&rels_xml)?;
    let mut tables = Vec::new();
    for target in targets {
        let full_path = resolve_target("xl/worksheets", &target);
        let Some(table_xml) = read_zip_entry(archive, &full_path)? else {
            continue;
        };
        if let Some(info) = parse_table_definition(&table_xml)? {
            tables.push(info);
        }
    }
    Ok(tables)
}

/// `rows` with every cell of a declared table emptied: what is left is outside
/// them all.
fn outside_tables(
    rows: &[&[Data]],
    base_row: usize,
    base_col: usize,
    tables: &[TableInfo],
) -> Vec<Vec<Data>> {
    let mut rest: Vec<Vec<Data>> = rows.iter().map(|r| r.to_vec()).collect();
    for t in tables {
        let first = t.start_row.saturating_sub(base_row);
        let last = (t.end_row + 1).saturating_sub(base_row);
        for row in rest.iter_mut().take(last).skip(first) {
            let from = t.start_col.saturating_sub(base_col).min(row.len());
            let to = (t.end_col + 1).saturating_sub(base_col).min(row.len());
            if from < to {
                row[from..to].fill(Data::Empty);
            }
        }
    }
    rest
}

/// ODF names that describe the *page*, not a table. `Print_Area` is written by
/// every spreadsheet that has a print range set, and calling it a named table
/// would label an arbitrary rectangle as the user's data.
const ODS_BUILTIN_NAMES: [&str; 4] = ["Print_Area", "Print_Range", "Repeat_Row", "Repeat_Column"];

/// Label each detected region with the named range that covers it, if any.
///
/// "Covers" rather than "equals": a range usually includes the header row that
/// region detection consumes, so requiring an exact match would never fire.
fn apply_ods_names(tables: &mut [TableInfo], ranges: &[super::common::OdsNamedRange]) {
    let ranges: Vec<_> = ranges
        .iter()
        .filter(|r| !ODS_BUILTIN_NAMES.contains(&r.name.as_str()) && !r.name.starts_with('_'))
        .collect();
    for table in tables.iter_mut() {
        if let Some(range) = ranges.iter().find(|r| {
            r.start_row <= table.start_row
                && r.end_row >= table.end_row
                && r.start_col <= table.start_col
                && r.end_col >= table.end_col
        }) {
            table.name = Some(range.name.clone());
            table.is_named_table = true;
        }
    }
}

fn build_heuristic_tables(rows: &[&[Data]], base_row: usize, base_col: usize) -> Vec<TableInfo> {
    detect_contiguous_regions(rows, base_row)
        .into_iter()
        .map(|region| TableInfo {
            name: None,
            is_named_table: false,
            declares_header: false,
            start_row: region.start_row,
            end_row: region.end_row,
            start_col: base_col + region.start_col,
            end_col: base_col + region.end_col,
            headers: Vec::new(),
        })
        .collect()
}

pub fn build_table_chunks(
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
        let (base_row_index, base_col) = range
            .start()
            .map_or((0, 0), |(row, col)| (row as usize, col as usize));
        let rows: Vec<&[Data]> = range.rows().collect();
        if rows.is_empty() {
            continue;
        }

        let mut title = Title::of(&rows, base_row_index);
        let mut tables = sheet.tables.clone()?;
        if tables
            .iter()
            .any(|t| t.start_row < base_row_index + title.skip)
        {
            // A declared table holds those rows itself.
            title = Title::default();
        }
        // What no declared table covers comes out as ordinary regions.
        let rest =
            (!tables.is_empty()).then(|| outside_tables(&rows, base_row_index, base_col, &tables));
        let rest: Option<Vec<&[Data]>> =
            rest.as_ref().map(|r| r.iter().map(Vec::as_slice).collect());
        let free = rest.as_deref().unwrap_or(&rows);
        tables.extend(build_heuristic_tables(
            &free[title.skip..],
            base_row_index + title.skip,
            base_col,
        ));
        tables.sort_by_key(|t| (t.start_row, t.start_col));
        // `read_named_tables_for_sheet` reads OOXML *table parts*, which ODS
        // does not have — its named ranges live in `content.xml`. So `table`
        // mode reported every ODS region unnamed while `sheet` mode listed the
        // names correctly: the same drift #20 closed for `.xlsb`, still open
        // for `.ods`. It stayed invisible until a fixture existed whose named
        // range spans a data region rather than a single cell.
        //
        // ODS names *annotate* the detected regions rather than replace them.
        // An OOXML table part declares what the tables are; an ODF named range
        // is an arbitrary label over arbitrary cells, so emitting one chunk per
        // range would drop every cell outside a range from `table` mode.
        if book.ext == "ods" {
            apply_ods_names(&mut tables, &sheet.ods_ranges.clone()?);
        }

        let mut chunk_index = super::common::continued_index(&chunks, sheet);
        for mut table in tables {
            if table.start_col > table.end_col || table.start_row > table.end_row {
                continue;
            }

            let col_count = table.end_col - table.start_col + 1;
            // A region outside the tables reads none of their cells.
            let rows = match &rest {
                Some(rest) if !table.is_named_table && !table.declares_header => rest,
                _ => &rows,
            };

            let mut header_row_abs = table.start_row;
            // Below the header, or, with no header, every row of the region.
            let mut data_start_row = table.start_row + 1;
            if table.declares_header {
                if table.headers.is_empty() {
                    let header_local = table.start_row.saturating_sub(base_row_index);
                    if let Some(header_row) = rows.get(header_local) {
                        let mut header_values =
                            get_row_values(header_row, base_col, table.start_col, table.end_col);
                        fill_header(
                            &mut header_values,
                            &sheet.hidden.merged,
                            table.start_row,
                            table.start_col,
                        );
                        table.headers =
                            build_headers(&[&header_values], Some(0), col_count, table.start_col);
                    } else {
                        table.headers = build_headers(&[], None, col_count, table.start_col);
                    }
                }
            } else {
                let local_start = table.start_row.saturating_sub(base_row_index);
                let local_end = table.end_row.saturating_sub(base_row_index);
                if local_start >= rows.len() || local_end >= rows.len() || local_start > local_end {
                    continue;
                }

                let region_rows_owned: Vec<Vec<Data>> = (local_start..=local_end)
                    .map(|idx| get_row_values(rows[idx], base_col, table.start_col, table.end_col))
                    .collect();
                let region_row_refs: Vec<&[Data]> =
                    region_rows_owned.iter().map(|r| r.as_slice()).collect();
                // A caption sits directly on top of its region.
                let caption = Title::of(&region_row_refs, table.start_row);
                if !caption.text.is_empty() {
                    if !title.text.is_empty() {
                        title.text.push('\n');
                    }
                    title.text.push_str(&caption.text);
                    title.rows.extend(&caption.rows);
                }
                let header_rel = header_below_title(&region_row_refs, caption.skip);
                header_row_abs = table.start_row + header_rel.unwrap_or(caption.skip);
                data_start_row = header_rel.map_or(header_row_abs, |rel| table.start_row + rel + 1);

                let mut header_cells = header_rel
                    .and_then(|rel| region_rows_owned.get(rel))
                    .cloned()
                    .unwrap_or_else(|| vec![Data::Empty; col_count]);
                fill_header(
                    &mut header_cells,
                    &sheet.hidden.merged,
                    header_row_abs,
                    table.start_col,
                );
                table.headers =
                    build_headers(&[&header_cells], Some(0), col_count, table.start_col);
            }

            if table.headers.len() < col_count {
                let named = table.headers.len();
                table.headers.extend(
                    (table.start_col + named..table.start_col + col_count)
                        .map(|c| format!("Column {}", c + 1)),
                );
            }
            if table.headers.len() > col_count {
                table.headers.truncate(col_count);
            }

            let mut row_lines: Vec<(usize, String)> = Vec::new();
            // `data_start_row > end_row` means the header consumed the region;
            // fall through to the fallback below rather than dropping it here.
            if data_start_row <= table.end_row {
                for abs_row in data_start_row..=table.end_row {
                    let local_row = abs_row.saturating_sub(base_row_index);
                    let Some(row) = rows.get(local_row) else {
                        continue;
                    };
                    let values = get_row_values(row, base_col, table.start_col, table.end_col);
                    if skip_empty_rows && row_is_empty_public(&values) {
                        continue;
                    }
                    let line = row_line(
                        &table.headers,
                        &values,
                        include_headers,
                        table.headers.len(),
                        &mut allow,
                    );
                    row_lines.push((abs_row, line));
                }
            }

            // Header fallback, same rule the row-consuming modes apply via
            // `data_start_with_header_fallback`: a region whose only content was
            // taken as its header still holds that content (TECH_DEBT #80).
            if row_lines.is_empty() {
                let local_header = header_row_abs.saturating_sub(base_row_index);
                if let Some(header_row) = rows.get(local_header) {
                    let values =
                        get_row_values(header_row, base_col, table.start_col, table.end_col);
                    if !row_is_empty_public(&values) {
                        let line = row_line(
                            &table.headers,
                            &values,
                            include_headers,
                            table.headers.len(),
                            &mut allow,
                        );
                        row_lines.push((header_row_abs, line));
                    }
                }
            }

            if row_lines.is_empty() {
                continue;
            }

            // By value: a copy would hold every row's text a second time.
            let split_parts =
                split_lines_by_max_chars(row_lines, max_chunk_chars, title.reserved());
            let is_split = split_parts.len() > 1;
            for (split_part, part_rows) in split_parts.into_iter().enumerate() {
                if part_rows.is_empty() {
                    continue;
                }
                let mut content = part_rows
                    .iter()
                    .map(|(_, line)| line.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let mut shown = title.prefix(&mut content);
                shown.extend(part_rows.iter().map(|(row, _)| *row));
                let row_count = part_rows.len();
                // A table may start left of the sheet's first cell.
                let width = widest(
                    rows,
                    base_row_index,
                    &shown,
                    table.start_col.saturating_sub(base_col),
                ) + base_col.saturating_sub(table.start_col);
                let part_start_row = part_rows
                    .first()
                    .map(|(r, _)| *r)
                    .unwrap_or(table.start_row);
                let part_end_row = part_rows.last().map(|(r, _)| *r).unwrap_or(table.end_row);

                chunks.push(XlsxChunkRecord {
                    content,
                    content_type: CT_TABLE.to_string(),
                    metadata: json!({
                        "sheet_name": allow.label(&sheet_name),
                        "sheet_index": sheet_index,
                        "blocks": [sheet.table_id],
                        "table_name": table.name.as_deref().map(|n| allow.label(n)),
                        "is_named_table": table.is_named_table,
                        "header_row": allow.header_row(&table.headers, width),
                        "start_row": part_start_row,
                        "end_row": part_end_row,
                        "start_col": table.start_col,
                        "end_col": table.end_col,
                        "row_count": row_count,
                        "col_count": col_count,
                        "chunk_index": chunk_index,
                        "is_split": is_split,
                        "split_part": if is_split { Some(split_part) } else { None::<usize> },
                    }),
                });
                stamp_last(&mut chunks, sheet, shown, table.start_col, col_count);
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
