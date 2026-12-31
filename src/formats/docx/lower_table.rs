//! JSON tables -> the walker's table input: the markdown grid and the table's
//! picture slots, exactly as `stream_walker` builds them from the XML.

use std::collections::HashMap;
use std::rc::Rc;

use crate::document::{Block, Cell, Row};
use crate::shared::{repeated, MAX_REPEATED_BYTES};

use super::notes::unmarked;
use super::table_render::{render_table_inline, render_table_markdown, TableState, MAX_COLUMNS};

/// Pictures in a table, in reading order (the order of each cell's blocks):
/// `(slots, count)`. The walker lists each distinct picture once but counts
/// every placement.
pub(super) fn table_images(rows: &[Row], out: &mut Vec<(String, Option<String>)>) -> u32 {
    let mut count = 0;
    for cell in rows.iter().flat_map(|r| &r.cells) {
        for b in &cell.blocks {
            match b {
                Block::Image { name, alt, .. } => {
                    count += 1;
                    let key = name.clone().unwrap_or_default();
                    if name.is_none() || !out.iter().any(|(k, _)| *k == key) {
                        out.push((key, alt.clone()));
                    }
                }
                Block::Table { rows, .. } => count += table_images(rows, out),
                _ => {}
            }
        }
    }
    count
}

/// A drawing's lines: its alt text, unless it says one of them again, then its
/// titles or diagram text. The walker path and the JSON path both write them
/// here.
pub(super) fn drawing_lines(alt: Option<&str>, texts: &[String]) -> Vec<String> {
    let alt = alt
        .map(str::trim)
        .filter(|a| !a.is_empty() && !texts.iter().any(|t| t == a));
    let lines = alt.into_iter().chain(texts.iter().map(String::as_str));
    // Held as text typed in Word is.
    lines.flat_map(|l| super::lower::segments(l, &[])).collect()
}

/// A chart as text: [`drawing_lines`], then its data as a pipe table.
pub(super) fn chart_text(alt: Option<&str>, texts: &[String], rows: &[Row]) -> String {
    let head = drawing_lines(alt, texts);
    let table = render_table_markdown(&grid(rows, &mut { MAX_REPEATED_BYTES }));
    if head.is_empty() {
        table
    } else {
        format!("{}\n\n{table}", head.join("\n"))
    }
}

/// [`grid`]'s cells alone, for the other formats' Markdown.
pub(crate) fn merged_rows(rows: &[Row]) -> Vec<Vec<String>> {
    grid(rows, &mut { MAX_REPEATED_BYTES }).rows
}

/// The walker's markdown grid: a spanned cell repeated into every column it
/// covers, a vertically merged cell repeated down its rows, nested tables
/// flattened inline into their cell.
pub(super) fn grid(rows: &[Row], budget: &mut usize) -> TableState {
    let mut st = TableState::default();
    // Column -> (text, rows still covered below).
    let mut down: HashMap<usize, (Rc<str>, u32)> = HashMap::new();
    for row in rows {
        let before = (row.before as usize).min(MAX_COLUMNS);
        let mut out: Vec<String> = vec![String::new(); before];
        let mut cells = row.cells.iter();
        let mut col = before;
        loop {
            if let Some((text, left)) = down.get_mut(&col).filter(|(_, n)| *n > 0) {
                out.push(repeated(&unmarked(text), budget).unwrap_or_default());
                *left -= 1;
                col += 1;
                continue;
            }
            let Some(c) = cells.next() else { break };
            let text: Rc<str> = cell_text(c, budget).into();
            // The JSON may come from anywhere: a span is bounded here too.
            for i in 0..(c.colspan as usize).clamp(1, MAX_COLUMNS) {
                if c.rowspan > 1 {
                    down.insert(col, (text.clone(), c.rowspan - 1));
                }
                out.push(match i {
                    0 => text.to_string(),
                    _ => repeated(&unmarked(&text), budget).unwrap_or_default(),
                });
                col += 1;
            }
        }
        if out.len() > before {
            st.header_row_flags.push(row.header);
            st.rows.push(out);
        }
    }
    st
}

/// A cell as the walker reads it: its lines, with each nested table inline at
/// the place `cell_line` names (after all the text when absent).
fn cell_text(c: &Cell, budget: &mut usize) -> String {
    let lines: Vec<&str> = match c.text.as_str() {
        "" => Vec::new(),
        t => t.split('\n').collect(),
    };
    let tables: Vec<(usize, &[Row])> = c
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Table { common, rows } => {
                let at = common.cell_line.map_or(lines.len(), |n| n as usize);
                Some((at.min(lines.len()), rows.as_slice()))
            }
            _ => None,
        })
        .collect();
    let mut s = String::new();
    let space = |s: &mut String| {
        if !s.is_empty() && !s.ends_with(' ') {
            s.push(' ');
        }
    };
    for i in 0..=lines.len() {
        for (_, rows) in tables.iter().filter(|(at, _)| *at == i) {
            let inline = render_table_inline(&grid(rows, budget));
            if !inline.is_empty() {
                space(&mut s);
                s.push_str(&inline);
                s.push(' ');
            }
        }
        if let Some(line) = lines.get(i) {
            space(&mut s);
            s.push_str(line);
        }
    }
    super::runs::plain(&s)
}
