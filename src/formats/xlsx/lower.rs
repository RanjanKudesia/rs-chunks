//! A spreadsheet structured document -> the [`Book`] every mode reads: the
//! inverse of `json.rs`, so `chunk_document` / `render_markdown` on an
//! unedited document equal the file's output.
//!
//! Sheets come from `annotations.sheets` (plus any sheet a block names that
//! has no record). A sheet's `table` block becomes its grid at
//! `location.range`; each cell becomes the calamine value whose display text
//! is `text` and whose kind is `type` — which is all the modes look at.

use calamine::{CellErrorType, Data, Range};

use crate::document::{Block, Document};

use super::book::{Book, BookSheet};
use super::common::{parse_range_ref, OdsNamedRange};
use super::table_region::TableInfo;

pub(super) fn book(doc: &Document) -> Book {
    let ext = doc.format.clone();
    let mut sheets: Vec<BookSheet> = doc
        .annotations
        .sheets
        .iter()
        .map(|s| BookSheet {
            name: s.name.clone(),
            table_id: 0,
            range: s.error.clone().map_or_else(|| Ok(Range::empty()), Err),
            tables: Ok(s
                .tables
                .iter()
                .filter_map(|t| {
                    let (start_row, start_col, end_row, end_col) = parse_range_ref(&t.range)?;
                    Some(TableInfo {
                        name: Some(t.name.clone()),
                        is_named_table: true,
                        declares_header: true,
                        start_row,
                        end_row,
                        start_col,
                        end_col,
                        headers: t.columns.clone(),
                    })
                })
                .collect()),
            ods_ranges: Ok(s
                .named_ranges
                .iter()
                .filter_map(|r| {
                    let (start_row, start_col, end_row, end_col) = parse_range_ref(&r.range)?;
                    Some(OdsNamedRange {
                        name: r.name.clone(),
                        start_row,
                        end_row,
                        start_col,
                        end_col,
                    })
                })
                .collect()),
            table_names: Ok(if ext == "ods" {
                s.named_ranges.iter().map(|r| r.name.clone()).collect()
            } else {
                s.tables.iter().map(|t| t.name.clone()).collect()
            }),
        })
        .collect();
    let print_areas = doc
        .annotations
        .sheets
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.print_areas.is_empty())
        .map(|(i, s)| {
            (
                i,
                s.print_areas
                    .iter()
                    .filter_map(|a| parse_range_ref(a))
                    .collect(),
            )
        })
        .collect();

    for b in &doc.blocks {
        let Block::Table { common, rows } = b else {
            continue;
        };
        let Some(name) = common.location.sheet.clone() else {
            continue;
        };
        let Some((r0, c0, r1, c1)) = common.location.range.as_deref().and_then(parse_range_ref)
        else {
            continue;
        };
        let mut range = Range::new((r0 as u32, c0 as u32), (r1 as u32, c1 as u32));
        for (r, row) in rows.iter().enumerate() {
            for (c, cell) in row.cells.iter().enumerate() {
                let v = value(&cell.text, cell.kind.as_deref());
                if !matches!(v, Data::Empty) && r0 + r <= r1 && c0 + c <= c1 {
                    range.set_value(((r0 + r) as u32, (c0 + c) as u32), v);
                }
            }
        }
        match sheets.iter_mut().find(|s| s.name == name) {
            Some(s) => {
                s.range = Ok(range);
                s.table_id = common.id;
            }
            None => sheets.push(BookSheet {
                name,
                table_id: common.id,
                range: Ok(range),
                tables: Ok(Vec::new()),
                ods_ranges: Ok(Vec::new()),
                table_names: Ok(Vec::new()),
            }),
        }
    }
    Book {
        ext,
        sheets,
        print_areas,
    }
}

/// The calamine value that displays as `text` and has the kind `kind` names.
fn value(text: &str, kind: Option<&str>) -> Data {
    match kind {
        None if text.is_empty() => Data::Empty,
        None | Some("string") => Data::String(text.into()),
        Some("number") => text
            .parse::<i64>()
            .map(Data::Int)
            .unwrap_or_else(|_| Data::Float(text.parse().unwrap_or(f64::NAN))),
        Some("boolean") => Data::Bool(text == "true"),
        Some("duration") => Data::DurationIso(text.into()),
        Some("error") => match text {
            "#DIV/0!" => Data::Error(CellErrorType::Div0),
            "#N/A" => Data::Error(CellErrorType::NA),
            "#NAME?" => Data::Error(CellErrorType::Name),
            "#NULL!" => Data::Error(CellErrorType::Null),
            "#NUM!" => Data::Error(CellErrorType::Num),
            "#REF!" => Data::Error(CellErrorType::Ref),
            "#VALUE!" => Data::Error(CellErrorType::Value),
            "#DATA!" => Data::Error(CellErrorType::GettingData),
            // Same text, same kind (neither string nor number nor empty).
            _ => Data::DateTimeIso(text.into()),
        },
        // `date` and anything unknown: the text as written.
        _ => Data::DateTimeIso(text.into()),
    }
}
