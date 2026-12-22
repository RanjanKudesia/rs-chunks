//! JSON tables -> the walker's table input: the markdown grid and the table's
//! picture slots, exactly as `stream_walker` builds them from the XML.

use std::collections::HashMap;

use crate::document::{Block, Cell, Row};

use super::table_render::{render_table_inline, render_table_markdown, TableState};

/// Pictures in a table, in reading order (a nested table's before its
/// cell's own, as the JSON orders a cell's blocks): `(slots, count)`. The
/// walker lists each distinct picture once but counts every placement.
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

/// A chart as text: its alt text and title, then its data as a pipe table.
/// The walker path and the JSON path both write it here.
pub(super) fn chart_text(alt: Option<&str>, title: Option<&str>, rows: &[Row]) -> String {
    let alt = alt
        .map(str::trim)
        .filter(|a| !a.is_empty() && Some(*a) != title);
    let head: Vec<&str> = alt.into_iter().chain(title).collect();
    let table = render_table_markdown(&grid(rows));
    if head.is_empty() {
        table
    } else {
        format!("{}\n\n{table}", head.join("\n"))
    }
}

/// The walker's markdown grid: a spanned cell repeated into every column it
/// covers, a vertically merged cell repeated down its rows, nested tables
/// flattened inline into their cell.
pub(super) fn grid(rows: &[Row]) -> TableState {
    let mut st = TableState::default();
    // Column -> (text, rows still covered below).
    let mut down: HashMap<usize, (String, u32)> = HashMap::new();
    for row in rows {
        let mut out: Vec<String> = Vec::new();
        let mut cells = row.cells.iter();
        let mut col = 0usize;
        loop {
            if let Some((text, left)) = down.get_mut(&col).filter(|(_, n)| *n > 0) {
                out.push(text.clone());
                *left -= 1;
                col += 1;
                continue;
            }
            let Some(c) = cells.next() else { break };
            let text = cell_text(c);
            for _ in 0..c.colspan.max(1) {
                if c.rowspan > 1 {
                    down.insert(col, (text.clone(), c.rowspan - 1));
                }
                out.push(text.clone());
                col += 1;
            }
        }
        if !out.is_empty() {
            st.header_row_flags.push(row.header);
            st.rows.push(out);
        }
    }
    st
}

fn cell_text(c: &Cell) -> String {
    let mut s = c.text.replace('\n', " ");
    for b in &c.blocks {
        if let Block::Table { rows, .. } = b {
            let inline = render_table_inline(&grid(rows));
            if !inline.is_empty() {
                if !s.is_empty() && !s.ends_with(' ') {
                    s.push(' ');
                }
                s.push_str(&inline);
            }
        }
    }
    super::runs::plain(&s)
}
