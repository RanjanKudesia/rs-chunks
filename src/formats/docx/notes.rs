//! Where a paragraph's footnote and endnote references sit. Chunk text carries
//! no mark for them; markdown and the JSON need the position, so it is kept
//! apart from the block's text.

use super::block_model::DocxBlock;
use super::json::covered;
use super::rich::{CellBlock, RichTable};
use super::runs::{Runs, Stands};
use super::table_render::{render_table_inline, render_table_markdown, TableState};
use crate::document::{Block, Row};

/// Stands for one reference in [`Noted::marked`]; a noncharacter, so no
/// document text is mistaken for it.
pub(super) const NOTE: char = '\u{FDEF}';
/// Stand around a link's words in [`Noted::marked`].
pub(super) const LINK_OPEN: char = '\u{FDEC}';
pub(super) const LINK_CLOSE: char = '\u{FDED}';

/// A link: its bytes in the paragraph's runs, and its target's key.
pub(super) type Link = (usize, usize, String);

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
    /// The target of each [`LINK_OPEN`] in `marked`, in order.
    pub links: Vec<String>,
    /// On a paragraph's first block: every reference in the paragraph, as
    /// `(end, id, chars into the paragraph's text)`.
    pub at: Vec<(bool, String, usize)>,
}

/// Record on `blocks`, one per soft-line segment of `runs`, where the
/// paragraph's notes are referenced and its links sit.
pub(super) fn attach(
    blocks: &mut [DocxBlock],
    runs: &Runs,
    mut refs: Vec<NoteRef>,
    links: Vec<Link>,
) {
    if refs.is_empty() && links.is_empty() || blocks.is_empty() {
        return;
    }
    let text = runs.text();
    let lead = text.len() - text.trim_start().len();
    let end = text.trim_end().len().max(lead);
    for r in &mut refs {
        r.at = r.at.clamp(lead, end);
    }
    refs.sort_by_key(|r| (r.at, r.end));
    // `(at, rank, mark, plain)`: at one place a link closes, then the notes
    // stand, then the next link opens.
    let mut marks: Vec<(usize, u8, char, bool)> =
        refs.iter().map(|r| (r.at, 1, NOTE, false)).collect();
    let mut targets = Vec::new();
    for (from, to, key) in links {
        // A link over several lines is one on each.
        let mut at = from;
        for line in text.get(from..to).unwrap_or_default().split('\n') {
            let start = at + line.len() - line.trim_start().len();
            let stop = at + line.trim_end().len();
            at += line.len() + 1;
            if start >= stop {
                continue;
            }
            // Brackets go inside the emphasis when it is all one, else around it.
            let plain = !runs.uniform(start, stop);
            marks.push((start, 2, LINK_OPEN, plain));
            marks.push((stop, 0, LINK_CLOSE, plain));
            targets.push(key.clone());
        }
    }
    marks.sort_by_key(|m| (m.0, m.1));
    // A mark takes no emphasis from the spaces at a paragraph's edges, which
    // the JSON does not keep.
    let wordless = text.trim().is_empty();
    let marks = marks.iter().map(|&(at, _, c, plain)| {
        let stands = match plain || wordless {
            true => Stands::Alone,
            false if c == LINK_OPEN || at <= lead => Stands::RunAfter,
            false => Stands::RunBefore,
        };
        (at, c, stands)
    });
    let marked = runs.with(marks.collect());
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
    let mut targets = targets.into_iter();
    for (block, line) in blocks.iter_mut().zip(lines) {
        let n = line.matches(NOTE).count();
        let linked = line.matches(LINK_OPEN).count();
        if n + linked > 0 {
            block.notes = Some(Box::new(Noted {
                refs: refs.by_ref().take(n).map(|r| (r.end, r.id)).collect(),
                links: targets.by_ref().take(linked).collect(),
                marked: Some(line),
                at: Vec::new(),
            }));
        }
    }
    if !at.is_empty() {
        blocks[0].notes.get_or_insert_with(Default::default).at = at;
    }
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
        if let Some(next) = next.notes {
            notes.refs.extend(next.refs);
            notes.links.extend(next.links);
        }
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

    /// A nested table opens in the current cell, which may be mid-paragraph
    /// (a text box). The file and the JSON part the words around it alike:
    /// no white space but the one, or the one line break.
    pub(super) fn before_nested(&mut self, rich: bool) {
        // A no-break space is the file's to keep.
        let blank = |c: char| c.is_ascii_whitespace() && c != '\n';
        let kept = self.current_cell.trim_end_matches(blank).len();
        self.current_cell.truncate(kept);
        if kept > 0 {
            self.current_cell.push(' ');
        }
        // The JSON places a table only between lines.
        let raw = self.cell_raw.trim_end_matches(blank).len();
        self.cell_raw.truncate(raw);
        if rich && raw > 0 && !self.cell_raw.ends_with('\n') {
            self.cell_raw.push('\n');
        }
        for r in &mut self.cell_refs {
            r.at = r.at.min(kept);
            r.raw = r.raw.map(|at| at.min(raw));
        }
    }

    /// Whether a reference stands at the end of the cell's text so far: the
    /// space before it does not then separate what follows.
    pub(super) fn noted_at_end(&self) -> bool {
        let at = self.current_cell.len();
        self.cell_refs.last().is_some_and(|r| r.at == at)
    }

    /// The same of the verbatim text.
    pub(super) fn noted_at_raw_end(&self) -> bool {
        let at = Some(self.cell_raw.len());
        self.cell_refs.last().is_some_and(|r| r.raw == at)
    }

    /// The current cell with a [`NOTE`] at each reference, and the notes.
    pub(super) fn marked_cell(&mut self) -> Option<(String, Vec<(bool, String)>)> {
        if self.cell_refs.is_empty() {
            return None;
        }
        let mut refs = std::mem::take(&mut self.cell_refs);
        // At one place a footnote goes first, as the JSON keeps the two kinds
        // apart.
        let cell = &self.current_cell;
        let mut marked = String::with_capacity(cell.len() + refs.len() * NOTE.len_utf8());
        // No mark among the spaces at the cell's ends, which the JSON trims.
        let lead = cell.len() - cell.trim_start().len();
        let end = cell.trim_end().len().max(lead);
        refs.sort_by_key(|r| (r.at.clamp(lead, end), r.end));
        let mut done = 0;
        for r in &refs {
            let at = crate::shared::floor_char_boundary(cell, r.at.clamp(lead, end)).max(done);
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
        // A mark past the text would fall into the next cell.
        let end = raw.trim_end().len().max(lead);
        let (mut done, mut chars) = (lead, 0);
        self.cell_refs
            .iter()
            .filter_map(|r| {
                let at = crate::shared::floor_char_boundary(raw, r.raw?.min(end)).max(done);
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
        links: Vec::new(),
        at,
    })
}

fn offsets(table: &RichTable, before: &mut usize, out: &mut Vec<(bool, String, usize)>) {
    let rows = table.rows.iter().enumerate();
    let cells = rows.flat_map(|(r, row)| row.cells.iter().map(move |c| (r, c)));
    for (_, cell) in cells.filter(|&(r, c)| !covered(table, r, c)) {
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
    // The spaces that stood either side of a mark become one.
    super::runs::plain(&text.split(NOTE).step_by(2).collect::<String>()).into()
}
