//! A captured cell grid -> the JSON table: real cells, real spans.
//!
//! The markdown table repeats a spanned cell's text into every column it
//! covers, because a pipe table has no spans. Here each `<w:tc>` is one cell:
//! `colspan` from gridSpan, `rowspan` from counting the vMerge continuations
//! below a restart cell in the SAME GRID COLUMN — not the same cell index,
//! since gridBefore and earlier spans shift where a cell sits (poi_bug65649
//! has 146 gridBefore/gridAfter rows).

use std::collections::HashMap;

use crate::document::{Block, Cell, Common, Row};

use super::super::rich::{CellBlock, RichCell, RichTable, VMerge};

/// `header` is reported only where the source says so (`<w:tblHeader/>`), and
/// only for the leading run of such rows: the spec defines repeating headers
/// as the table's first rows, and a flag further down is not a header. A table
/// with no flag gets no header row — its first row may look like one, but
/// asserting it would be inventing structure.
/// `image_names`: image relationship id -> published name (as `list_images`).
pub(super) fn build(
    t: &RichTable,
    next_id: &mut usize,
    image_names: &HashMap<String, String>,
) -> Block {
    let id = *next_id;
    *next_id += 1;

    let mut leading = true;
    let mut rows = Vec::with_capacity(t.rows.len());
    for (r, row) in t.rows.iter().enumerate() {
        leading &= row.header;
        let mut cells = Vec::with_capacity(row.cells.len());
        for c in &row.cells {
            if covered(t, r, c) {
                continue; // covered by the restart cell's rowspan
            }
            let rowspan = if c.vmerge == VMerge::Restart {
                1 + continuations_below(t, r, c.col)
            } else {
                1
            };
            let text_lines = match c.text.as_str() {
                "" => 0,
                t => t.split('\n').count() as u32,
            };
            let mut blocks = Vec::with_capacity(c.blocks.len());
            for (lines, inner) in &c.blocks {
                let mut b = match inner {
                    CellBlock::Table(n) => build(n, next_id, image_names),
                    CellBlock::Image(rid, alt) => {
                        let id = *next_id;
                        *next_id += 1;
                        Block::Image {
                            common: Common {
                                id,
                                ..Common::default()
                            },
                            alt: alt.clone().filter(|a| !a.trim().is_empty()),
                            name: image_names.get(rid).cloned(),
                        }
                    }
                };
                b.common_mut().cell_line = (*lines < text_lines).then_some(*lines);
                blocks.push(b);
            }
            cells.push(Cell {
                value: None,
                text: c.text.clone(),
                kind: None,
                colspan: c.colspan.max(1),
                rowspan,
                blocks,
                hidden: c.hidden,
            });
        }
        rows.push(Row {
            // Every `<w:tc>` is in `row`, so the first one says where it starts.
            before: row.cells.first().map_or(0, |c| c.col),
            cells,
            header: leading,
        });
    }
    Block::Table {
        common: Common {
            id,
            ..Common::default()
        },
        rows,
    }
}

/// Whether the JSON leaves this cell out, for the one merged down onto it.
pub(in crate::formats::docx) fn covered(t: &RichTable, r: usize, c: &RichCell) -> bool {
    c.vmerge == VMerge::Continue && has_restart_above(t, r, c.col)
}

fn cell_at(t: &RichTable, r: usize, col: u32) -> Option<VMerge> {
    t.rows
        .get(r)?
        .cells
        .iter()
        .find(|c| c.col == col)
        .map(|c| c.vmerge)
}

fn continuations_below(t: &RichTable, r: usize, col: u32) -> u32 {
    (r + 1..t.rows.len())
        .take_while(|&k| cell_at(t, k, col) == Some(VMerge::Continue))
        .count() as u32
}

/// A continuation with no restart above it is malformed; keep its content as
/// an ordinary cell rather than silently dropping it.
fn has_restart_above(t: &RichTable, r: usize, col: u32) -> bool {
    (0..r)
        .rev()
        .map(|k| cell_at(t, k, col))
        .find(|v| *v != Some(VMerge::Continue))
        == Some(Some(VMerge::Restart))
}

#[cfg(test)]
mod tests {
    use super::super::super::rich::RichRow;
    use super::*;

    fn cell(text: &str, col: u32, colspan: u32, vmerge: VMerge) -> RichCell {
        RichCell {
            text: text.into(),
            colspan,
            vmerge,
            col,
            blocks: Vec::new(),
            hidden: false,
            notes: Vec::new(),
        }
    }

    fn rows_of(b: &Block) -> &Vec<Row> {
        match b {
            Block::Table { rows, .. } => rows,
            _ => panic!("not a table"),
        }
    }

    #[test]
    fn vertical_merge_becomes_rowspan_and_covered_cells_disappear() {
        // tables.docx shape: "Engineering" restarts, the row below continues.
        let t = RichTable {
            rows: vec![
                RichRow {
                    cells: vec![
                        cell("Engineering", 0, 1, VMerge::Restart),
                        cell("Ana", 1, 1, VMerge::None),
                    ],
                    header: false,
                },
                RichRow {
                    cells: vec![
                        cell("", 0, 1, VMerge::Continue),
                        cell("Bo", 1, 1, VMerge::None),
                    ],
                    header: false,
                },
            ],
        };
        let b = build(&t, &mut 0, &HashMap::new());
        let rows = rows_of(&b);
        assert_eq!(rows[0].cells[0].rowspan, 2);
        assert_eq!(
            rows[1].cells.len(),
            1,
            "continuation cell is covered, not repeated"
        );
        assert_eq!(rows[1].cells[0].text, "Bo");
    }

    #[test]
    fn merges_match_by_grid_column_not_cell_index() {
        // gridBefore=1 on the second row: its first <w:tc> sits in column 1.
        let t = RichTable {
            rows: vec![
                RichRow {
                    cells: vec![
                        cell("a", 0, 1, VMerge::None),
                        cell("b", 1, 1, VMerge::Restart),
                    ],
                    header: false,
                },
                RichRow {
                    cells: vec![cell("", 1, 1, VMerge::Continue)],
                    header: false,
                },
            ],
        };
        let rows = rows_of(&build(&t, &mut 0, &HashMap::new())).clone();
        assert_eq!(rows[0].cells[1].rowspan, 2);
        assert!(rows[1].cells.is_empty());
    }

    #[test]
    fn header_is_only_the_leading_flagged_run() {
        let t = RichTable {
            rows: vec![
                RichRow {
                    cells: vec![cell("H", 0, 1, VMerge::None)],
                    header: true,
                },
                RichRow {
                    cells: vec![cell("x", 0, 1, VMerge::None)],
                    header: false,
                },
                RichRow {
                    cells: vec![cell("y", 0, 1, VMerge::None)],
                    header: true,
                },
            ],
        };
        let rows = rows_of(&build(&t, &mut 0, &HashMap::new())).clone();
        assert_eq!(
            rows.iter().map(|r| r.header).collect::<Vec<_>>(),
            [true, false, false]
        );
    }

    #[test]
    fn orphan_continuation_keeps_its_content() {
        let t = RichTable {
            rows: vec![RichRow {
                cells: vec![cell("kept", 0, 1, VMerge::Continue)],
                header: false,
            }],
        };
        assert_eq!(
            rows_of(&build(&t, &mut 0, &HashMap::new()))[0].cells[0].text,
            "kept"
        );
    }
}
