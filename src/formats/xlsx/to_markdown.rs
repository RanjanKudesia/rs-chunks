use calamine::Data;

fn escape_md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn render_sheet_markdown(
    sheet_name: &str,
    title: &str,
    rows: &[Vec<String>],
    has_header: bool,
) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let max_cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    if max_cols == 0 {
        return String::new();
    }

    let mut out = format!("## {}\n\n", sheet_name);
    if !title.is_empty() {
        out.push_str(title);
        out.push_str("\n\n");
    }
    out.push('|');
    for col in 0..max_cols {
        let cell = rows[0].get(col).map(String::as_str).unwrap_or("");
        out.push(' ');
        out.push_str(&escape_md_cell(cell));
        out.push_str(" |");
    }
    out.push('\n');

    if has_header && rows.len() > 1 {
        out.push('|');
        for _ in 0..max_cols {
            out.push_str(" --- |");
        }
        out.push('\n');
    }

    let data_start = if has_header { 1 } else { 0 };
    for row in rows.iter().skip(data_start) {
        out.push('|');
        for col in 0..max_cols {
            let cell = row.get(col).map(String::as_str).unwrap_or("");
            out.push(' ');
            out.push_str(&escape_md_cell(cell));
            out.push_str(" |");
        }
        out.push('\n');
    }

    out.trim_end().to_string()
}

pub(super) fn to_markdown(data: &[u8], ext: &str) -> Result<String, String> {
    markdown_from_book(&super::book::Book::from_bytes(
        data,
        ext,
        Default::default(),
    )?)
}

pub(super) fn markdown_from_book(book: &super::book::Book) -> Result<String, String> {
    use super::common::{detect_header_row, row_is_empty_public, Title};
    let mut parts: Vec<String> = Vec::new();

    let mut readable_sheets = 0usize;
    let mut first_sheet_error: Option<String> = None;
    for sheet in &book.sheets {
        let sheet_name = &sheet.name;
        // A sheet calamine cannot read (chart sheets, XLM macro sheets) must not
        // take the whole workbook down with it — skip it and keep going.
        let range = match sheet.range() {
            Ok(range) => {
                readable_sheets += 1;
                range
            }
            Err(e) => {
                first_sheet_error.get_or_insert(e);
                continue;
            }
        };
        let raw_rows: Vec<&[Data]> = range.rows().collect();
        if raw_rows.is_empty() || raw_rows.iter().all(|r| row_is_empty_public(r)) {
            continue;
        }
        let col_count = raw_rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if col_count == 0 {
            continue;
        }
        let string_rows: Vec<Vec<String>> = raw_rows
            .iter()
            .map(|row| {
                (0..col_count)
                    .map(|i| {
                        row.get(i)
                            .map(super::common::cell_to_string)
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect();
        let title = Title::of(&raw_rows, 0);
        let string_rows = string_rows[title.skip..].to_vec();
        let raw_rows = &raw_rows[title.skip..];
        let header_idx = detect_header_row(raw_rows);
        let has_header = header_idx.map_or(raw_rows.len() > 1, |_| true);
        let ordered_rows: Vec<Vec<String>> = if let Some(h) = header_idx {
            let mut r = vec![string_rows[h].clone()];
            r.extend(string_rows[h + 1..].iter().cloned());
            r
        } else {
            string_rows
        };
        let rendered = render_sheet_markdown(sheet_name, &title.text, &ordered_rows, has_header);
        if !rendered.is_empty() {
            parts.push(rendered);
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
    Ok(parts.join("\n\n---\n\n"))
}

pub(super) fn to_markdown_with_images(
    data: &[u8],
    ext: &str,
) -> Result<crate::chunk::MarkdownWithImages, String> {
    use super::common::{detect_header_row, row_is_empty_public, Title};
    let book = super::book::Book::from_bytes(data, ext, Default::default())?;
    let sheet_names = book.sheet_names();

    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let image_infos =
        super::images::collect_spreadsheet_images(data, ext, &sheet_names, &mut image_out);
    let mut sheet_image_map: std::collections::HashMap<usize, Vec<String>> =
        std::collections::HashMap::new();
    for info in image_infos {
        sheet_image_map
            .entry(info.sheet_index)
            .or_default()
            .push(info.hash_name);
    }

    let mut parts: Vec<String> = Vec::new();
    let mut readable_sheets = 0usize;
    let mut first_sheet_error: Option<String> = None;
    for sheet in &book.sheets {
        let (sheet_idx, sheet_name) = (sheet.index, &sheet.name);
        // A sheet calamine cannot read (chart sheets, XLM macro sheets) must not
        // take the whole workbook down with it — skip it and keep going.
        let range = match sheet.range() {
            Ok(range) => {
                readable_sheets += 1;
                range
            }
            Err(e) => {
                first_sheet_error.get_or_insert(e);
                continue;
            }
        };
        let sheet_images = sheet_image_map.get(&sheet_idx);
        let raw_rows: Vec<&[Data]> = range.rows().collect();
        let no_data = raw_rows.is_empty() || raw_rows.iter().all(|r| row_is_empty_public(r));
        if no_data {
            if let Some(hashes) = sheet_images {
                let mut section = format!("## {sheet_name}");
                for hash_name in hashes {
                    section.push_str(&format!("\n\n![]({hash_name})"));
                }
                parts.push(section);
            }
            continue;
        }
        let col_count = raw_rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if col_count == 0 {
            continue;
        }
        let string_rows: Vec<Vec<String>> = raw_rows
            .iter()
            .map(|row| {
                (0..col_count)
                    .map(|i| {
                        row.get(i)
                            .map(super::common::cell_to_string)
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect();
        let title = Title::of(&raw_rows, 0);
        let string_rows = string_rows[title.skip..].to_vec();
        let raw_rows = &raw_rows[title.skip..];
        let header_idx = detect_header_row(raw_rows);
        let has_header = header_idx.map_or(raw_rows.len() > 1, |_| true);
        let ordered_rows: Vec<Vec<String>> = if let Some(h) = header_idx {
            let mut r = vec![string_rows[h].clone()];
            r.extend(string_rows[h + 1..].iter().cloned());
            r
        } else {
            string_rows
        };
        let rendered = render_sheet_markdown(sheet_name, &title.text, &ordered_rows, has_header);
        if rendered.is_empty() {
            continue;
        }
        let mut section = rendered;
        if let Some(hashes) = sheet_images {
            for hash_name in hashes {
                section.push_str(&format!("\n\n![]({hash_name})"));
            }
        }
        parts.push(section);
    }
    // Every selected sheet failed to read: this is not an empty workbook,
    // it is an unreadable one — surface the first failure rather than
    // returning success with no chunks.
    if readable_sheets == 0 {
        if let Some(e) = first_sheet_error {
            return Err(e);
        }
    }
    Ok((parts.join("\n\n---\n\n"), image_out))
}
