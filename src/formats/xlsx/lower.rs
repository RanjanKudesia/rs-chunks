//! A spreadsheet structured document -> the [`Book`] every mode reads: the
//! inverse of `json.rs`, so `chunk_document` / `render_markdown` on an
//! unedited document equal the file's output.
//!
//! Sheets come from `annotations.sheets` (plus any sheet a block names that
//! has no record). A sheet's `table` block becomes its grid at
//! `location.range`; each cell becomes the calamine value whose display text
//! is `text` and whose kind is `type` — which is all the modes look at.
//!
//! A document edited to hold several tables on one sheet keeps them all, each
//! its own [`BookSheet`] in block order, and a table with more rows or columns
//! than its range says keeps those too.
//!
//! Ranges are the caller's words, not a size to believe: past [`CellBudget`]
//! a grid is cut to the rows the document holds.

use std::collections::HashMap;

use calamine::{CellErrorType, Data, Range};

use crate::document::{Block, Comment, Document};

use super::book::{Book, BookSheet};
use super::common::{
    cell_to_string, parse_range_ref, OdsNamedRange, MAX_SHEET_COLS, MAX_SHEET_ROWS,
};
use super::grid::grid_budget;
use super::hidden::Hidden;
use super::table_region::TableInfo;

/// The cells still to be had.
struct CellBudget(usize);

impl CellBudget {
    fn take(&mut self, (r0, c0, r1, c1): Rect) -> bool {
        // A range cut short may end before it starts: it covers nothing.
        let cells = (r1 + 1)
            .saturating_sub(r0)
            .saturating_mul((c1 + 1).saturating_sub(c0));
        let fits = cells <= self.0;
        if fits {
            self.0 -= cells;
        }
        fits
    }
}

pub(super) fn book(doc: &Document) -> Result<Book, String> {
    let ext = doc.format.clone();
    let mut comments = comments_by_sheet(doc);
    let mut sheets: Vec<BookSheet> = doc
        .annotations
        .sheets
        .iter()
        .enumerate()
        .map(|(index, s)| BookSheet {
            index,
            name: s.name.clone(),
            table_id: 0,
            hidden: Hidden {
                merged: super::merged::from_names(&s.merged_cells),
                comments: std::mem::take(&mut comments[index]),
                ..Hidden::from_names(s.hidden.clone(), &s.hidden_rows, &s.hidden_columns)
            },
            repeated: Vec::new(),
            numbers: Default::default(),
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
            print_areas: (!s.print_areas.is_empty()).then(|| {
                s.print_areas
                    .iter()
                    .filter_map(|a| parse_range_ref(a))
                    .collect()
            }),
        })
        .collect();
    let mut budget_of_copies = super::grid::GridBudget::default();
    let mut grids: Vec<Vec<Grid>> = sheets.iter().map(|_| Vec::new()).collect();
    let listed: usize = doc
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Table { rows, .. } => Some(rows.iter().map(|r| r.cells.len()).sum::<usize>()),
            _ => None,
        })
        .sum();
    let budget = grid_budget(listed);
    let mut cells = CellBudget(budget);
    // Named tables, named ranges and print areas are sizes the modes walk too.
    let mut fact_cells = CellBudget(budget);
    // A table that names no sheet is on the one of the table before it.
    let mut last_sheet = sheets
        .first()
        .map_or_else(|| "Sheet1".to_string(), |s| s.name.clone());
    for b in &doc.blocks {
        let Block::Table { common, rows } = b else {
            continue;
        };
        if let Some(sheet) = &common.location.sheet {
            last_sheet.clone_from(sheet);
        }
        let name = last_sheet.clone();
        let declared = common.location.range.as_deref().and_then(parse_range_ref);
        let (r0, c0, r1, c1) = declared.unwrap_or_default();
        // Rows and cells beyond the range are part of the table too.
        let width = rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
        let held = (
            (r0 + rows.len().max(1) - 1).min(MAX_SHEET_ROWS - 1),
            (c0 + width.max(1) - 1).min(MAX_SHEET_COLS - 1),
        );
        let mut end = (r1.max(held.0), c1.max(held.1));
        if !cells.take((r0, c0, end.0, end.1)) {
            end = held;
            if !cells.take((r0, c0, end.0, end.1)) {
                return Err(format!(
                    "Table block {} is too large: {} rows by {} columns",
                    common.id,
                    end.0 - r0 + 1,
                    end.1 - c0 + 1
                ));
            }
        }
        let mut range = Range::new((r0 as u32, c0 as u32), (end.0 as u32, end.1 as u32));
        for (r, row) in rows.iter().enumerate().take(end.0 - r0 + 1) {
            for (c, cell) in row.cells.iter().enumerate().take(end.1 - c0 + 1) {
                // A number kept apart from its text is shown, not read.
                let kind = match cell.value {
                    Some(_) => Some("duration"),
                    None => cell.kind.as_deref(),
                };
                let v = value(&cell.text, kind);
                if !matches!(v, Data::Empty) {
                    range.set_value(((r0 + r) as u32, (c0 + c) as u32), v);
                }
            }
        }
        let i = sheets
            .iter()
            .position(|s| s.name == name)
            .unwrap_or_else(|| {
                sheets.push(BookSheet {
                    index: sheets.len(),
                    name,
                    table_id: 0,
                    numbers: Default::default(),
                    range: Ok(Range::empty()),
                    tables: Ok(Vec::new()),
                    ods_ranges: Ok(Vec::new()),
                    table_names: Ok(Vec::new()),
                    print_areas: None,
                    hidden: Hidden::default(),
                    repeated: Vec::new(),
                });
                grids.push(Vec::new());
                sheets.len() - 1
            });
        grids[i].push(Grid {
            id: common.id,
            declared,
            end,
            range,
        });
    }
    let sheets = sheets
        .into_iter()
        .zip(grids)
        .flat_map(|(sheet, grids)| tables_of(sheet, grids, &mut fact_cells))
        .map(|mut sheet| {
            sheet.repeat_merged(&mut budget_of_copies);
            sheet
        })
        .collect();
    Ok(Book { ext, sheets })
}

/// The comments of each sheet record: those that name its sheet, or no sheet
/// but a block on it. The first record of a name takes them.
fn comments_by_sheet(doc: &Document) -> Vec<Vec<Comment>> {
    let mut record = HashMap::new();
    for (i, s) in doc.annotations.sheets.iter().enumerate() {
        record.entry(s.name.as_str()).or_insert(i);
    }
    let mut sheet_of = HashMap::new();
    for b in &doc.blocks {
        if let Some(sheet) = &b.common().location.sheet {
            sheet_of.entry(b.common().id).or_insert(sheet.as_str());
        }
    }
    let mut out = vec![Vec::new(); doc.annotations.sheets.len()];
    for c in &doc.annotations.comments {
        let on_block = || sheet_of.get(c.blocks.first()?).copied();
        let sheet = c.sheet.as_deref().or_else(on_block);
        if let Some(&i) = sheet.and_then(|name| record.get(name)) {
            out[i].push(c.clone());
        }
    }
    out
}

/// One `table` block, placed.
struct Grid {
    id: usize,
    declared: Option<Rect>,
    /// Last row and column, at or beyond the declared ones.
    end: (usize, usize),
    range: Range<Data>,
}

type Rect = (usize, usize, usize, usize);

/// A sheet as one [`BookSheet`] per table block (itself if it has none). A
/// named table, named range or print area goes with the block whose range
/// holds its first cell, and grows with that block if it reached its edge.
fn tables_of(mut sheet: BookSheet, grids: Vec<Grid>, cells: &mut CellBudget) -> Vec<BookSheet> {
    if grids.is_empty() {
        return vec![sheet];
    }
    let declared: Vec<Option<Rect>> = grids.iter().map(|g| g.declared).collect();
    // The merges and comments are shared out, not copied to every block.
    let merged = std::mem::take(&mut sheet.hidden.merged);
    let mut block_at = HashMap::new();
    for (i, g) in grids.iter().enumerate() {
        block_at.entry(g.id).or_insert(i);
    }
    // A comment follows the block it names, or the sheet's first.
    let mut comments = vec![Vec::new(); grids.len()];
    for c in std::mem::take(&mut sheet.hidden.comments) {
        let at = c.blocks.first().and_then(|id| block_at.get(id));
        comments[at.copied().unwrap_or(0)].push(c);
    }
    let only = grids.len() == 1;
    grids
        .into_iter()
        .zip(comments)
        .enumerate()
        .map(|(i, (g, comments))| {
            let fit = |(r0, c0, r1, c1): Rect| {
                let owner = declared.iter().position(|d| {
                    d.is_some_and(|d| (d.0..=d.2).contains(&r0) && (d.1..=d.3).contains(&c0))
                });
                (only || owner == Some(i)).then_some(match g.declared {
                    Some(d) => (
                        r0,
                        c0,
                        if r1 == d.2 { g.end.0 } else { r1 },
                        if c1 == d.3 { g.end.1 } else { c1 },
                    ),
                    None => (r0, c0, r1, c1),
                })
            };
            // A range too large to believe ends where the block's rows do.
            let mut bound = |rect: Rect| {
                if cells.take(rect) {
                    rect
                } else {
                    (rect.0, rect.1, rect.2.min(g.end.0), rect.3.min(g.end.1))
                }
            };
            let mut part = sheet.clone();
            part.hidden.comments = comments;
            if let (Some(a), Some(b)) = (g.range.start(), g.range.end()) {
                let inside = |m: &&Rect| {
                    (a.0 as usize..=b.0 as usize).contains(&m.0)
                        && (a.1 as usize..=b.1 as usize).contains(&m.1)
                };
                part.hidden.merged = merged.iter().filter(inside).copied().collect();
            }
            part.table_id = g.id;
            part.range = Ok(g.range);
            if let Ok(tables) = &mut part.tables {
                tables.retain_mut(|t| {
                    let rect =
                        fit((t.start_row, t.start_col, t.end_row, t.end_col)).map(&mut bound);
                    if let Some(r) = rect {
                        (t.end_row, t.end_col) = (r.2, r.3);
                    }
                    rect.is_some()
                });
            }
            if let Ok(names) = &mut part.ods_ranges {
                names.retain_mut(|n| {
                    let rect =
                        fit((n.start_row, n.start_col, n.end_row, n.end_col)).map(&mut bound);
                    if let Some(r) = rect {
                        (n.end_row, n.end_col) = (r.2, r.3);
                    }
                    rect.is_some()
                });
            }
            part.print_areas = part
                .print_areas
                .map(|a| {
                    a.into_iter()
                        .filter_map(fit)
                        .map(&mut bound)
                        .collect::<Vec<_>>()
                })
                .filter(|a| !a.is_empty());
            part
        })
        .collect()
}

/// The calamine value that displays as `text` and has the kind `kind` names.
fn value(text: &str, kind: Option<&str>) -> Data {
    match kind {
        None if text.is_empty() => Data::Empty,
        None | Some("string") => Data::String(text.into()),
        Some("number") => {
            let n = text
                .parse::<i64>()
                .map(Data::Int)
                .or_else(|_| text.parse().map(Data::Float));
            // A text that no number writes (`00501`, `25%`) stays as typed.
            match n {
                Ok(n) if cell_to_string(&n) == text => n,
                _ => Data::DurationIso(text.into()),
            }
        }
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
