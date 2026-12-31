//! Where a paragraph's footnote and endnote references sit. Chunk text carries
//! no mark for them; markdown and the JSON need the position, so it is kept
//! apart from the block's text.

use super::block_model::DocxBlock;
use super::rich::{CellBlock, RichTable};
use super::runs::Runs;
use super::table_render::{render_table_inline, render_table_markdown, TableState};
use crate::document::{Block, Row};

/// Stands for one reference in [`Noted::marked`]; a noncharacter, so no
/// document text is mistaken for it.
pub(super) const NOTE: char = '\u{FDEF}';

/// One reference: where it sits (a byte offset in the paragraph's runs), and
/// which note (`end`: an endnote).
#[derive(Debug, Clone)]
pub(super) struct NoteRef {
    pub at: usize,
    pub end: bool,
    pub id: String,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Noted {
    /// The block's text with a [`NOTE`] at each reference.
    pub marked: Option<String>,
    /// The note of each [`NOTE`] in `marked`, in order.
    pub refs: Vec<(bool, String)>,
    /// On a paragraph's first block: every reference in the paragraph, as
    /// `(end, id, chars into the paragraph's text)`.
    pub at: Vec<(bool, String, usize)>,
}

/// Record on `blocks`, one per soft-line segment of `runs`, where the
/// paragraph's notes are referenced.
pub(super) fn attach(blocks: &mut [DocxBlock], runs: &Runs, mut refs: Vec<NoteRef>) {
    if refs.is_empty() || blocks.is_empty() {
        return;
    }
    let text = runs.text();
    let lead = text.len() - text.trim_start().len();
    let end = text.trim_end().len().max(lead);
    for r in &mut refs {
        r.at = r.at.clamp(lead, end);
    }
    refs.sort_by_key(|r| (r.at, r.end));
    let mut marked = runs.clone();
    for r in refs.iter().rev() {
        marked.insert(r.at, NOTE);
    }
    // A line holding only references has no block of its own.
    let mut lines: Vec<String> = Vec::new();
    let mut carried = String::new();
    for line in marked.segments() {
        if line.chars().all(|c| c == NOTE || c.is_whitespace()) {
            match lines.last_mut() {
                Some(last) => last.push_str(&line),
                None => carried.push_str(&line),
            }
        } else {
            lines.push(std::mem::take(&mut carried) + &line);
        }
    }
    if lines.is_empty() {
        lines.push(carried);
    }
    // In order of place, so the characters are counted once.
    let (mut from, mut chars) = (lead, 0);
    let at: Vec<_> = refs
        .iter()
        .map(|r| {
            chars += text[from..r.at].chars().count();
            from = r.at;
            (r.end, r.id.clone(), chars)
        })
        .collect();
    let mut refs = refs.into_iter();
    for (block, line) in blocks.iter_mut().zip(lines) {
        let n = line.matches(NOTE).count();
        if n > 0 {
            block.notes = Some(Box::new(Noted {
                refs: refs.by_ref().take(n).map(|r| (r.end, r.id)).collect(),
                marked: Some(line),
                at: Vec::new(),
            }));
        }
    }
    blocks[0].notes.get_or_insert_with(Default::default).at = at;
}

/// `next` is a further line of `head`'s text: one text, a space between.
pub(super) fn join_line(head: &mut DocxBlock, next: DocxBlock) {
    let marked = |b: &DocxBlock| b.notes.as_ref().and_then(|n| n.marked.clone());
    let (a, b) = (marked(head), marked(&next));
    if a.is_some() || b.is_some() {
        let joined = format!(
            "{} {}",
            a.as_deref().unwrap_or(&head.text),
            b.as_deref().unwrap_or(&next.text)
        );
        let notes = head.notes.get_or_insert_with(Default::default);
        notes.marked = Some(joined);
        notes
            .refs
            .extend(next.notes.into_iter().flat_map(|n| n.refs));
    }
    head.text.push(' ');
    head.text.push_str(&next.text);
}

// ── Table cells ───────────────────────────────────────────────────────────────
// A cell's text is part of its table's, so a table carries the marks of all its
// cells. In the JSON a note's `offset` in a table counts the characters of the
// cells' texts in reading order (a nested table's after its cell's own), and one
// more between cells.

/// One reference in a table cell.
#[derive(Debug)]
pub(super) struct CellRef {
    /// Byte offset in the cell as the walker collects it.
    at: usize,
    /// Byte offset in the cell's verbatim text; `None` for a reference in a
    /// nested table, which the JSON has in that table's cell.
    raw: Option<usize>,
    end: bool,
    id: String,
}

impl TableState {
    pub(super) fn note_reference(&mut self, end: bool, id: String) {
        if self.in_cell {
            self.cell_refs.push(CellRef {
                at: self.current_cell.len(),
                raw: Some(self.cell_raw.len()),
                end,
                id,
            });
        }
    }

    /// The current cell with a [`NOTE`] at each reference, and the notes.
    pub(super) fn marked_cell(&mut self) -> Option<(String, Vec<(bool, String)>)> {
        if self.cell_refs.is_empty() {
            return None;
        }
        let refs = std::mem::take(&mut self.cell_refs);
        let cell = &self.current_cell;
        let mut marked = String::with_capacity(cell.len() + refs.len() * NOTE.len_utf8());
        let mut done = 0;
        for r in &refs {
            let at = crate::shared::floor_char_boundary(cell, r.at).max(done);
            marked.push_str(&cell[done..at]);
            marked.push(NOTE);
            done = at;
        }
        marked.push_str(&cell[done..]);
        let refs = refs.into_iter().map(|r| (r.end, r.id)).collect();
        Some((super::runs::plain(&marked), refs))
    }

    /// The current cell's references for the JSON, in characters of its text.
    pub(super) fn rich_notes(&self) -> Vec<(bool, String, usize)> {
        let raw = self.cell_raw.as_str();
        let lead = raw.len() - raw.trim_start().len();
        let (mut done, mut chars) = (lead, 0);
        self.cell_refs
            .iter()
            .filter_map(|r| {
                let at = crate::shared::floor_char_boundary(raw, r.raw?).max(done);
                chars += raw[done..at].chars().count();
                done = at;
                Some((r.end, r.id.clone(), chars))
            })
            .collect()
    }

    /// Take a nested table's references into the cell it is flattened into.
    /// Called before its text is added. `raw_at`: where that text starts in
    /// the cell's verbatim text, when the JSON has it there and not as a table.
    pub(super) fn nested_references(&mut self, nested: &TableState, raw_at: Option<usize>) {
        if nested.marked.is_empty() {
            return;
        }
        let spaced = self.current_cell.is_empty() || self.current_cell.ends_with(' ');
        let base = self.current_cell.len() + usize::from(!spaced);
        let inline = render_table_inline(&nested.with_marks());
        let mut refs = nested.marked.iter().flat_map(|m| &m.3);
        for (n, (at, _)) in inline.match_indices(NOTE).enumerate() {
            if let Some((end, id)) = refs.next() {
                self.cell_refs.push(CellRef {
                    at: base + at - n * NOTE.len_utf8(),
                    raw: raw_at.map(|r| r + at - n * NOTE.len_utf8()),
                    end: *end,
                    id: id.clone(),
                });
            }
        }
    }

    /// The rows with their marked cells.
    fn with_marks(&self) -> TableState {
        let mut rows = self.rows.clone();
        for (row, col, text, _) in &self.marked {
            if let Some(cell) = rows.get_mut(*row).and_then(|r| r.get_mut(*col)) {
                cell.clone_from(text);
            }
        }
        TableState {
            rows,
            header_row_flags: self.header_row_flags.clone(),
            ..TableState::default()
        }
    }
}

/// What a finished top-level table says of the notes it refers to.
pub(super) fn table_notes(table: &TableState, rich: &RichTable) -> Option<Noted> {
    if table.marked.is_empty() {
        return None;
    }
    let mut at = Vec::new();
    offsets(rich, &mut 0, &mut at);
    Some(Noted {
        marked: Some(render_table_markdown(&table.with_marks())),
        refs: table.marked.iter().flat_map(|m| m.3.clone()).collect(),
        at,
    })
}

fn offsets(table: &RichTable, before: &mut usize, out: &mut Vec<(bool, String, usize)>) {
    for cell in table.rows.iter().flat_map(|r| &r.cells) {
        let notes = cell.notes.iter();
        out.extend(notes.map(|(end, id, at)| (*end, id.clone(), *before + at)));
        *before += cell.text.chars().count() + 1;
        for (_, block) in &cell.blocks {
            if let CellBlock::Table(nested) = block {
                offsets(nested, before, out);
            }
        }
    }
}

/// The other direction: put a mark into the JSON cells at each note's offset,
/// as `NOTE index NOTE` (see [`ordered`]). `notes` is `(offset, index)` in
/// order of offset.
pub(super) fn mark_cells(
    rows: &mut [Row],
    notes: &mut std::iter::Peekable<std::slice::Iter<'_, (usize, usize)>>,
    before: &mut usize,
) {
    for cell in rows.iter_mut().flat_map(|r| &mut r.cells) {
        let end = *before + cell.text.chars().count();
        let mut marked = String::new();
        let mut text = cell.text.chars();
        let mut done = *before;
        while let Some(&(at, index)) = notes.next_if(|n| n.0 <= end) {
            marked.extend(text.by_ref().take(at.saturating_sub(done)));
            done = at;
            marked.push_str(&format!("{NOTE}{index}{NOTE}"));
        }
        if !marked.is_empty() {
            marked.extend(text);
            cell.text = marked;
        }
        // One more between cells: an empty cell's mark is its own.
        *before = end + 1;
        for block in &mut cell.blocks {
            if let Block::Table { rows, .. } = block {
                mark_cells(rows, notes, before);
            }
        }
    }
}

/// A rendering of [`mark_cells`]' rows as a marked text: the marks as single
/// [`NOTE`]s, and their indexes in the order the text has them.
pub(super) fn ordered(rendered: &str) -> (String, Vec<usize>) {
    let mut marked = String::with_capacity(rendered.len());
    let mut order = Vec::new();
    for (i, part) in rendered.split(NOTE).enumerate() {
        match (i % 2, part.parse()) {
            (1, Ok(index)) => {
                marked.push(NOTE);
                order.push(index);
            }
            _ => marked.push_str(part),
        }
    }
    (marked, order)
}

/// A copy of a cell's text for a further place it covers: without its marks.
pub(super) fn unmarked(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(NOTE) {
        return text.into();
    }
    text.split(NOTE).step_by(2).collect::<String>().into()
}
