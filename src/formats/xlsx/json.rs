//! Spreadsheet -> the structured document (`crate::document`).
//!
//! Built from the [`Book`] every mode reads. Each sheet with cells is one
//! `table` block (`location.sheet`, `location.range` = the grid's real extent),
//! in sheet order, its id the sheet's index — so a mode knows a chunk's table
//! id from its sheet alone, and a sheet with no cells leaves a gap. The
//! workbook's pictures follow all the tables (`location.sheet` says whose).
//! Workbook facts the modes read — named tables, ODS named ranges, print
//! areas, unreadable sheets — are `annotations.sheets`, one record per sheet.
//!
//! Cells carry their display text (what chunks show) and, where the text does
//! not say it, their `type`: header detection and semantic grouping depend
//! on it, and an empty-string cell is not an empty cell to either.

use calamine::Data;

use crate::document::{
    Block, Cell, Comment, Common, Document, Location, NamedRange, Row, Sheet, SheetTable, SCHEMA,
};

use super::book::{Book, Needs};
use super::common::{cell_to_string, header_below_title, Title};
use super::page_aware::range_ref_from_indices;

pub(crate) fn document_from_bytes(data: &[u8], ext: &str) -> Result<Document, String> {
    let book = Book::from_bytes(
        data,
        ext,
        Needs {
            tables: true,
            table_names: false,
            print_areas: true,
            numbers: true,
            comments: true,
        },
    )?;
    let names = book.sheet_names();
    let mut image_out = Vec::new();
    let images = super::images::collect_spreadsheet_images(data, ext, &names, &mut image_out);
    let metadata = match ext {
        "xlsx" | "xlsm" | "xlsb" | "xltx" | "xltm" => {
            crate::formats::zip_limits::open_workbook(std::io::Cursor::new(data), "")
                .map(|mut a| crate::formats::opc_props::read(&mut a))
                .unwrap_or_default()
        }
        "ods" => crate::formats::odf::container::properties(data),
        _ => crate::formats::ole_props::read(data),
    };

    let mut blocks = Vec::new();
    let mut sheets = Vec::new();
    let mut comments = Vec::new();
    for (i, s) in book.sheets.iter().enumerate() {
        let location = |range: Option<String>| Location {
            sheet: Some(s.name.clone()),
            range,
            ..Location::default()
        };
        if let Ok(range) = &s.range {
            if let (Some((r0, c0)), Some((r1, c1))) = (range.start(), range.end()) {
                let rows: Vec<&[Data]> = range.rows().collect();
                let header = header_below_title(&rows, Title::of(&rows, 0).skip);
                let rows = rows
                    .iter()
                    .enumerate()
                    .map(|(r, cells)| {
                        // The grid as the file has it: no copies of merged
                        // cells, which `merged_cells` lets a reader make.
                        let in_file = |c: usize| {
                            let at = (r0 + r as u32, c0 + c as u32);
                            s.repeated.binary_search(&at).is_err()
                        };
                        let used = (0..cells.len())
                            .rposition(|c| !matches!(cells[c], Data::Empty) && in_file(c))
                            .map_or(0, |p| p + 1);
                        Row {
                            before: 0,
                            cells: (0..used)
                                .map(|c| {
                                    if !in_file(c) {
                                        return cell(&Data::Empty, None);
                                    }
                                    let at = (r0 + r as u32, c0 + c as u32);
                                    cell(&cells[c], s.numbers.get(&at))
                                })
                                .collect(),
                            header: header == Some(r),
                        }
                    })
                    .collect();
                let range =
                    range_ref_from_indices(r0 as usize, c0 as usize, r1 as usize, c1 as usize);
                blocks.push(Block::Table {
                    common: Common {
                        id: i,
                        location: location(Some(range)),
                        ..Common::default()
                    },
                    rows,
                });
            }
        }
        // A sheet's comments name its table block, as a Word comment names
        // its paragraphs; a sheet without cells has none to name.
        let table = blocks.last_mut().filter(|b| b.common().id == i);
        let ids: Vec<String> = s.hidden.comments.iter().map(|c| c.id.clone()).collect();
        let block: Vec<usize> = table
            .map(|b| {
                b.common_mut().comments = ids;
                vec![i]
            })
            .unwrap_or_default();
        comments.extend(s.hidden.comments.iter().map(|c| Comment {
            sheet: Some(s.name.clone()),
            blocks: block.clone(),
            ..c.clone()
        }));
        sheets.push(Sheet {
            name: s.name.clone(),
            hidden: s.hidden.sheet.clone(),
            hidden_rows: s.hidden.row_names(),
            hidden_columns: s.hidden.column_names(),
            merged_cells: super::merged::names(&s.hidden.merged),
            error: s.range.as_ref().err().cloned(),
            tables: s
                .tables
                .as_ref()
                .map(|t| {
                    t.iter()
                        .map(|t| SheetTable {
                            name: t.name.clone().unwrap_or_default(),
                            range: range_ref_from_indices(
                                t.start_row,
                                t.start_col,
                                t.end_row,
                                t.end_col,
                            ),
                            columns: t.headers.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            named_ranges: s
                .ods_ranges
                .as_ref()
                .map(|r| {
                    r.iter()
                        .map(|r| NamedRange {
                            name: r.name.clone(),
                            range: range_ref_from_indices(
                                r.start_row,
                                r.start_col,
                                r.end_row,
                                r.end_col,
                            ),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            print_areas: s
                .print_areas
                .as_ref()
                .map(|a| {
                    a.iter()
                        .map(|&(r0, c0, r1, c1)| range_ref_from_indices(r0, c0, r1, c1))
                        .collect()
                })
                .unwrap_or_default(),
        });
    }
    for (k, img) in images.iter().enumerate() {
        let location = Location {
            sheet: Some(img.sheet_name.clone()),
            ..Location::default()
        };
        blocks.push(Block::Image {
            common: Common {
                id: book.sheets.len() + k,
                location,
                ..Common::default()
            },
            alt: img.alt_text.clone(),
            name: Some(img.hash_name.clone()),
        });
    }
    let mut doc = Document {
        schema: SCHEMA.into(),
        format: ext.into(),
        metadata,
        pagination: None,
        blocks,
        annotations: Default::default(),
    };
    doc.annotations.sheets = sheets;
    doc.annotations.comments = comments;
    Ok(doc)
}

/// A cell's display text, and its type where the text does not say it.
/// `number` is the plain one behind a formatted text.
fn cell(c: &Data, number: Option<&String>) -> Cell {
    let kind = match c {
        _ if number.is_some() => Some("number"),
        Data::String(s) if s.is_empty() => Some("string"),
        Data::String(_) | Data::Empty => None,
        Data::Float(_) | Data::Int(_) => Some("number"),
        Data::Bool(_) => Some("boolean"),
        Data::DateTime(_) | Data::DateTimeIso(_) => Some("date"),
        Data::DurationIso(_) => Some("duration"),
        Data::Error(_) => Some("error"),
    };
    Cell {
        hidden: false,
        text: cell_to_string(c),
        value: number.cloned(),
        kind: kind.map(str::to_string),
        colspan: 1,
        rowspan: 1,
        blocks: Vec::new(),
    }
}
