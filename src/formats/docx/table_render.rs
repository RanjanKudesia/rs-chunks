//! Table state accumulation and table -> Markdown pipe-table rendering.

/// Word's own limit on a table's columns, and so on a span.
pub(super) const MAX_COLUMNS: usize = 63;

use crate::shared::row_width;

/// Per-table accumulator used by [`parse_document_xml_blocks_streaming`].
/// A stack of these supports nested tables.
#[derive(Default)]
pub(super) struct TableState {
    pub(super) rows: Vec<Vec<String>>,
    pub(super) current_row: Vec<String>,
    pub(super) current_cell: String,
    pub(super) in_cell: bool,
    /// The table's style, which can hide its text.
    pub(super) style: Option<String>,
    /// Some of the current cell's text is hidden.
    pub(super) cell_hidden: bool,
    pub(super) in_tr_pr: bool,
    pub(super) in_header_row: bool,
    /// Column span of the current cell (`<w:gridSpan w:val="N"/>`). Defaults
    /// to 1 (no span). When > 1 the cell text is repeated into each spanned
    /// column position so the rendered markdown stays correctly aligned and
    /// every column retains its group-header context.
    pub(super) cell_span: usize,
    /// `<w:gridCol>`s declared: the table's real number of columns.
    pub(super) grid_cols: usize,
    /// One flag per completed row indicating whether `<w:tblHeader/>` was
    /// present in its `<w:trPr>`.
    pub(super) header_row_flags: Vec<bool>,
    /// Cell content from the most recently completed row, indexed by column.
    /// Used to repeat content in vertically-merged continuation cells.
    /// The text of the merged cell each column is under, while it is under one.
    pub(super) vmerge_col_content: Vec<Option<std::rc::Rc<str>>>,
    /// The outer table's picture list length and count when the current cell
    /// opened, to take back the pictures of a cell Word does not show.
    pub(super) pictures_mark: (usize, u32),
    /// Whether the current cell is a vMerge continuation (no "restart").
    pub(super) cur_cell_is_vmerge_continuation: bool,
    // ── rich capture for the JSON document (see rich.rs) ──
    /// Rows as a real grid: one cell per `<w:tc>` with its colspan and merge
    /// state, instead of the markdown rows' repeated-into-every-column text.
    pub(super) rich_rows: Vec<super::rich::RichRow>,
    pub(super) rich_row: Vec<super::rich::RichCell>,
    /// Current cell's text, verbatim; paragraphs inside a cell join with "\n".
    pub(super) cell_raw: String,
    /// Next grid column in the current row (advanced by gridBefore and spans).
    pub(super) col: u32,
    pub(super) vmerge: super::rich::VMerge,
    /// Nested tables and images of the current cell, as `RichCell::blocks`.
    pub(super) cell_blocks: Vec<(u32, super::rich::CellBlock)>,
    /// Note references of the current cell.
    pub(super) cell_refs: Vec<super::notes::CellRef>,
    /// The cells that refer to notes, as `(row, column, text with a mark at
    /// each reference, the notes in the marks' order)`.
    pub(super) marked: Vec<MarkedCell>,
}

/// A cell that refers to notes: row, column, its text with a mark at each
/// reference, and the notes in the marks' order.
pub(super) type MarkedCell = (usize, usize, String, Vec<(bool, String)>);

impl TableState {
    /// The most columns a span can cover here.
    pub(super) fn max_span(&self) -> usize {
        match self.grid_cols {
            0 => MAX_COLUMNS,
            n => n.min(MAX_COLUMNS),
        }
    }

    /// Record a nested table or picture at this point of the current cell.
    pub(super) fn push_cell_block(&mut self, block: super::rich::CellBlock) {
        let started = !self.cell_raw.is_empty() && !self.cell_raw.ends_with('\n');
        let lines = self.cell_raw.matches('\n').count() + usize::from(started);
        self.cell_blocks.push((lines as u32, block));
    }

    /// Take a table too deep to be one into the current cell: its text, and
    /// its pictures as the cell's own. Returns where the text starts.
    pub(super) fn flatten_rich(&mut self, table: super::rich::RichTable, inline: &str) -> usize {
        for cell in table.rows.into_iter().flat_map(|r| r.cells) {
            self.cell_hidden |= cell.hidden;
            for (_, block) in cell.blocks {
                self.push_cell_block(block);
            }
        }
        if !self.cell_raw.is_empty() && !self.cell_raw.ends_with('\n') {
            self.cell_raw.push('\n');
        }
        let at = self.cell_raw.len();
        if !inline.is_empty() {
            self.cell_raw.push_str(inline);
            self.cell_raw.push('\n');
        }
        at
    }

    /// The current cell's verbatim text and blocks. The text is trimmed, so
    /// leading blank lines no longer count before a block.
    pub(super) fn take_rich_cell(&mut self) -> (String, Vec<(u32, super::rich::CellBlock)>) {
        let raw = std::mem::take(&mut self.cell_raw);
        let lead = &raw[..raw.len() - raw.trim_start().len()];
        let lead = lead.matches('\n').count() as u32;
        let mut blocks = std::mem::take(&mut self.cell_blocks);
        for (lines, _) in &mut blocks {
            *lines = lines.saturating_sub(lead);
        }
        (raw.trim().to_string(), blocks)
    }
}

fn escape_md_cell(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '|' => out.push_str("\\|"),
            '\n' | '\r' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

pub(super) fn render_table_markdown(state: &TableState) -> String {
    if state.rows.is_empty() {
        return String::new();
    }
    let max_cols = state.rows.iter().map(|r| r.len()).max().unwrap_or(0);
    if max_cols == 0 {
        return String::new();
    }

    // The separator follows the leading rows marked as header, or the first
    // row when none is, or all are: a table without one does not read as one.
    let mut header_count = state.header_row_flags.iter().take_while(|f| **f).count();
    if header_count == 0 || header_count >= state.rows.len() {
        header_count = 1;
    }

    let mut out = String::new();
    for (i, row) in state.rows.iter().enumerate() {
        out.push('|');
        for col in 0..row_width(row.len(), state.rows.len(), max_cols) {
            let cell = row.get(col).map(String::as_str).unwrap_or("");
            out.push(' ');
            out.push_str(&escape_md_cell(cell));
            out.push_str(" |");
        }
        out.push('\n');
        if i + 1 == header_count {
            out.push('|');
            for _ in 0..max_cols {
                out.push_str(" --- |");
            }
            out.push('\n');
        }
    }
    while out.ends_with('\n') {
        out.pop();
    }
    out
}

/// A nested table as one line. A row with no text (and no note) writes nothing.
pub(super) fn render_table_inline(state: &TableState) -> String {
    let mut rows: Vec<String> = Vec::with_capacity(state.rows.len());
    let mut noted = state.marked.iter().map(|m| m.0).peekable();
    for (i, row) in state.rows.iter().enumerate() {
        let mut marked = false;
        while noted
            .next_if(|&n| n <= i)
            .inspect(|&n| marked |= n == i)
            .is_some()
        {}
        if !marked && row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let cells: Vec<String> = row.iter().map(|c| c.replace(['\n', '\r'], " ")).collect();
        rows.push(cells.join(" | "));
    }
    rows.join("; ")
}
