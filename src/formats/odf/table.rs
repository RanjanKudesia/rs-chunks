//! A table of `content.xml` as it is read: repeated rows and columns are
//! written out, and a merged cell is repeated into every place it covers, as
//! DOCX tables are. The JSON keeps the merge itself (`colspan`, `rowspan`).

use quick_xml::events::BytesStart;

use super::text::attr;
use crate::document::Block;
use crate::formats::xlsx::common::{MAX_SHEET_COLS, MAX_SHEET_ROWS};
use crate::shared::repeated;

/// ODF's grid ceiling for a repeated cell, borrowed from the spreadsheet side
/// so one attacker-controlled count cannot allocate without bound.
const MAX_TABLE_COLS: usize = MAX_SHEET_COLS;
/// Trailing empty cells past this are grid padding, not authored columns.
/// A row may legitimately declare `number-columns-repeated="16384"` on its last
/// empty cell purely to fill the sheet; materialising that is pointless.
const MAX_TRAILING_EMPTY_COLS: usize = 64;

/// A merged cell of the written grid.
#[derive(Debug, Clone, Copy)]
pub(super) struct Merge {
    row: usize,
    col: usize,
    cols: usize,
    rows: usize,
}

struct Row {
    cells: Vec<String>,
    /// `(column, columns, rows)` of each cell that declares a span.
    spans: Vec<(usize, usize, usize)>,
    repeat: usize,
}

#[derive(Default)]
pub(super) struct TableState {
    rows: Vec<Row>,
    current_row: Vec<String>,
    spans: Vec<(usize, usize, usize)>,
    /// `table:number-rows-repeated` on the row being read.
    row_repeat: usize,
    pub in_cell: bool,
    pub cell_text: String,
    /// `table:number-columns-repeated` on the cell being read.
    pub cell_repeat: usize,
    /// Columns and rows the cell being read spans.
    pub cell_span: (usize, usize),
    /// Empty cells seen but not yet materialised — see `push_cell`.
    pending_empty: usize,
}

impl TableState {
    pub fn has_rows(&self) -> bool {
        !self.rows.is_empty()
    }

    pub fn start_row(&mut self, repeat: usize) {
        self.current_row.clear();
        self.spans.clear();
        self.row_repeat = repeat;
    }

    /// Add a cell, honouring `table:number-columns-repeated`.
    ///
    /// Empty cells are deferred rather than pushed: a run of them at the end of
    /// a row is grid padding, and a declared repeat of 16,384 would otherwise
    /// build a row no document actually has.
    pub fn push_cell(
        &mut self,
        cell: String,
        repeat: usize,
        span: (usize, usize),
        budget: &mut usize,
    ) {
        let repeat = repeat.max(1);
        let col = self.current_row.len().saturating_add(self.pending_empty);
        if repeat == 1 && (span.0 > 1 || span.1 > 1) && col < MAX_TABLE_COLS {
            self.spans.push((col, span.0, span.1));
        }
        if cell.is_empty() {
            self.pending_empty = self.pending_empty.saturating_add(repeat);
            return;
        }
        let pending = std::mem::take(&mut self.pending_empty);
        self.pad(pending, budget);
        if self.current_row.len() >= MAX_TABLE_COLS {
            return;
        }
        let room = MAX_TABLE_COLS - self.current_row.len() - 1;
        let copies = (1..repeat)
            .take(room)
            .map_while(|_| repeated(&cell, budget));
        let copies: Vec<String> = copies.collect();
        self.current_row.push(cell);
        self.current_row.extend(copies);
    }

    /// `count` empty cells: repeats too.
    fn pad(&mut self, count: usize, budget: &mut usize) {
        let room = MAX_TABLE_COLS.saturating_sub(self.current_row.len());
        let empty = (0..count.min(room)).map_while(|_| repeated("", budget));
        self.current_row.extend(empty);
    }

    /// Close a row, keeping authored trailing columns and dropping padding.
    ///
    /// `pending_empty > 0` means the row HAD cells, they were merely empty — so
    /// they are materialised even when nothing non-empty followed. Dropping the
    /// row in that case made a table of entirely empty cells disappear:
    /// caught on `odftoolkit_simple-table.odt`, one row, one empty cell,
    /// n 1 -> 0.
    pub fn end_row(&mut self, budget: &mut usize) {
        let pad = std::mem::take(&mut self.pending_empty).min(MAX_TRAILING_EMPTY_COLS);
        self.pad(pad, budget);
        if !self.current_row.is_empty() {
            // A span of a dropped cell goes with it: a repeated row must not
            // multiply more spans than it has cells.
            let width = self.current_row.len();
            self.spans.retain(|s| s.0 < width);
            self.rows.push(Row {
                cells: std::mem::take(&mut self.current_row),
                spans: std::mem::take(&mut self.spans),
                repeat: self.row_repeat,
            });
        }
    }

    /// The grid: rows repeated (empty ones only if something follows them),
    /// merged values copied into the cells they cover.
    pub fn expand(self, budget: &mut usize) -> (Vec<Vec<String>>, Vec<Merge>) {
        let filled = |r: &Row| r.cells.iter().any(|c| !c.is_empty());
        let last = self.rows.iter().rposition(filled);
        let mut grid: Vec<Vec<String>> = Vec::new();
        let mut spans = Vec::new();
        for (i, row) in self.rows.into_iter().enumerate() {
            let repeat = if last.is_some_and(|l| i <= l) {
                row.repeat
            } else {
                1
            };
            let at = grid.len();
            for _ in 1..repeat {
                let copy: Option<Vec<String>> =
                    row.cells.iter().map(|c| repeated(c, budget)).collect();
                let Some(copy) = copy else { break };
                grid.push(copy);
            }
            grid.push(row.cells);
            for r in at..grid.len() {
                spans.extend(row.spans.iter().map(|&(c, w, h)| (r, c, w, h)));
            }
        }

        let mut merges = Vec::new();
        let mut covered = std::collections::HashSet::new();
        'spans: for (row, col, cols, rows) in spans {
            if col >= grid[row].len() || covered.contains(&(row, col)) {
                continue;
            }
            let cols = cols.min(grid[row].len() - col);
            let rows = rows.min(grid.len() - row);
            // A covered cell holds nothing. Where one does (or two spans
            // overlap) the cells are left as they are.
            let mut places = Vec::new();
            for (r, cells) in grid.iter().enumerate().skip(row).take(rows) {
                for c in col..col + cols {
                    if (r, c) == (row, col) {
                        continue;
                    }
                    // Charged per place looked at: spans cannot be quadratic.
                    if repeated("", budget).is_none() {
                        break 'spans;
                    }
                    if cells.get(c).is_none_or(|t| !t.is_empty()) || covered.contains(&(r, c)) {
                        places.clear();
                        continue 'spans;
                    }
                    places.push((r, c));
                }
            }
            if places.is_empty() {
                continue;
            }
            let text = grid[row][col].clone();
            for (r, c) in places {
                covered.insert((r, c));
                grid[r][c] = repeated(&text, budget).unwrap_or_default();
            }
            merges.push(Merge {
                row,
                col,
                cols,
                rows,
            });
        }
        (grid, merges)
    }
}

/// Make the JSON table's cells say what is merged: the covering cell carries
/// the spans, the covered ones are not listed (as for DOCX).
pub(super) fn apply(block: &mut Block, merges: &[Merge]) {
    let Block::Table { rows, .. } = block else {
        return;
    };
    let mut covered = std::collections::HashSet::new();
    for m in merges {
        let Some(cell) = rows.get_mut(m.row).and_then(|r| r.cells.get_mut(m.col)) else {
            continue;
        };
        cell.colspan = m.cols as u32;
        cell.rowspan = m.rows as u32;
        for r in m.row..m.row + m.rows {
            for c in m.col..m.col + m.cols {
                if (r, c) != (m.row, m.col) {
                    covered.insert((r, c));
                }
            }
        }
    }
    for (r, row) in rows.iter_mut().enumerate() {
        let mut c = 0;
        row.cells.retain(|_| {
            c += 1;
            !covered.contains(&(r, c - 1))
        });
    }
}

fn count(e: &BytesStart, name: &[u8], max: usize) -> usize {
    // `attr` matches on the local name alone; these names are unambiguous.
    attr(e, name)
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, max)
}

/// `table:number-columns-repeated` on a cell element, clamped.
pub(super) fn cell_repeat(e: &BytesStart) -> usize {
    count(e, b"table:number-columns-repeated", MAX_TABLE_COLS)
}

pub(super) fn row_repeat(e: &BytesStart) -> usize {
    count(e, b"table:number-rows-repeated", MAX_SHEET_ROWS)
}

/// Columns and rows a cell spans.
pub(super) fn cell_span(e: &BytesStart) -> (usize, usize) {
    (
        count(e, b"table:number-columns-spanned", MAX_TABLE_COLS),
        count(e, b"table:number-rows-spanned", MAX_SHEET_ROWS),
    )
}
