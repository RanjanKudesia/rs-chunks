use super::package::Package;
use crate::formats::md::inline::literal_cell;
use calamine::Data;
use std::borrow::Cow;

fn escape_md_cell(s: &str) -> Cow<'_, str> {
    let text = literal_cell(s);
    // Most cells have neither, and need no copies.
    if !text.contains(['|', '\n', '\r']) {
        return text;
    }
    text.replace('|', "\\|").replace(['\n', '\r'], " ").into()
}

/// One sheet as a Markdown table, written straight from the grid: a `String`
/// held for every cell would cost far more than a sparse sheet's grid.
/// Empty when the sheet has nothing to show.
fn sheet_markdown(sheet_name: &str, rows: &[&[Data]]) -> String {
    use super::common::{cell_to_string, detect_header_row, row_is_empty_public, Title};
    let max_cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    if max_cols == 0 || rows.iter().all(|r| row_is_empty_public(r)) {
        return String::new();
    }
    let title = Title::of(rows, 0);
    let rows = &rows[title.skip..];
    // Rows above the header row are not shown.
    let rows = &rows[detect_header_row(rows).unwrap_or(0)..];
    if rows.is_empty() {
        return String::new();
    }

    let mut out = format!("## {}\n\n", sheet_name);
    if !title.text.is_empty() {
        out.push_str(&literal_cell(&title.text));
        out.push_str("\n\n");
    }
    for (r, row) in rows.iter().enumerate() {
        out.push('|');
        for col in 0..max_cols {
            out.push(' ');
            if let Some(cell) = row.get(col) {
                match cell {
                    Data::String(s) => out.push_str(&escape_md_cell(s)),
                    _ => out.push_str(&escape_md_cell(&cell_to_string(cell))),
                }
            }
            out.push_str(" |");
        }
        out.push('\n');
        if r == 0 {
            out.push('|');
            for _ in 0..max_cols {
                out.push_str(" --- |");
            }
            out.push('\n');
        }
    }

    out.truncate(out.trim_end().len());
    out
}

/// A sheet's table and, below it, its comments, one quoted line each. A sheet
/// with comments and no cells still has them.
fn sheet_section(sheet: &super::book::BookSheet, rows: &[&[Data]]) -> String {
    let mut out = sheet_markdown(&sheet.name, rows);
    let lines = sheet.hidden.comments.iter().filter_map(|c| {
        let by = c
            .author
            .as_ref()
            .map_or(String::new(), |a| format!(" by {a}"));
        let cell = c.cell.as_ref().map_or(String::new(), |a| format!(" ({a})"));
        crate::formats::docx::comment_quote(&format!("Comment{by}{cell}"), &c.text)
    });
    for line in lines {
        if out.is_empty() {
            out = format!("## {}", sheet.name);
        }
        out.push_str("\n\n");
        out.push_str(&line);
    }
    out
}

pub(super) fn to_markdown(data: &[u8], ext: &str) -> Result<String, String> {
    let package = Package::new(data, ext)?;
    markdown_from_book(&super::book::Book::read(&package, NEEDS)?)
}

const NEEDS: super::book::Needs = super::book::Needs {
    tables: false,
    table_names: false,
    print_areas: false,
    numbers: false,
    comments: true,
};

pub(super) fn markdown_from_book(book: &super::book::Book) -> Result<String, String> {
    let mut parts: Vec<String> = Vec::new();

    let mut first_sheet_error: Option<String> = None;
    for sheet in &book.sheets {
        // A sheet calamine cannot read (chart sheets, XLM macro sheets) must not
        // take the whole workbook down with it — skip it and keep going.
        let range = match sheet.range() {
            Ok(range) => range,
            Err(e) => {
                first_sheet_error.get_or_insert(e);
                continue;
            }
        };
        let raw_rows: Vec<&[Data]> = range.rows().collect();
        let rendered = sheet_section(sheet, &raw_rows);
        if !rendered.is_empty() {
            parts.push(rendered);
        }
    }
    // Nothing came out and a sheet failed to read: not an empty workbook,
    // it is an unreadable one — surface the first failure rather than
    // returning success with no chunks.
    if parts.is_empty() {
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
    use super::common::row_is_empty_public;
    let package = Package::new(data, ext)?;
    let book = super::book::Book::read(&package, NEEDS)?;
    let sheet_names = book.sheet_names();

    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let image_infos = super::images::package_images(&package, &sheet_names, &mut image_out);
    let mut sheet_image_map: std::collections::HashMap<usize, Vec<String>> =
        std::collections::HashMap::new();
    for info in image_infos {
        sheet_image_map
            .entry(info.sheet_index)
            .or_default()
            .push(info.hash_name);
    }

    let mut parts: Vec<String> = Vec::new();
    let mut first_sheet_error: Option<String> = None;
    for sheet in &book.sheets {
        let (sheet_idx, sheet_name) = (sheet.index, &sheet.name);
        // A sheet calamine cannot read (chart sheets, XLM macro sheets) must not
        // take the whole workbook down with it — skip it and keep going.
        let range = match sheet.range() {
            Ok(range) => range,
            Err(e) => {
                first_sheet_error.get_or_insert(e);
                continue;
            }
        };
        let sheet_images = sheet_image_map.get(&sheet_idx);
        let raw_rows: Vec<&[Data]> = range.rows().collect();
        let no_data = raw_rows.is_empty() || raw_rows.iter().all(|r| row_is_empty_public(r));
        if no_data && sheet.hidden.comments.is_empty() {
            if let Some(hashes) = sheet_images {
                let mut section = format!("## {sheet_name}");
                for hash_name in hashes {
                    section.push_str(&format!("\n\n![]({hash_name})"));
                }
                parts.push(section);
            }
            continue;
        }
        let rendered = sheet_section(sheet, &raw_rows);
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
    // Nothing came out and a sheet failed to read: not an empty workbook,
    // it is an unreadable one — surface the first failure rather than
    // returning success with no chunks.
    if parts.is_empty() {
        if let Some(e) = first_sheet_error {
            return Err(e);
        }
    }
    Ok((parts.join("\n\n---\n\n"), image_out))
}
