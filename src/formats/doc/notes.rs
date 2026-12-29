//! Footnote and endnote marks, `[^1]` / `[^e1]` as DOCX writes them.
//!
//! A note's reference is one character of the main text and its text a run of
//! the footnote (or endnote) story; `PlcffndRef` and `PlcffndTxt` say where
//! each is ([MS-DOC] 2.8.11, 2.8.12). The mark is read into the story between
//! two [`SENTINEL`]s and taken out again, so a paragraph's `content` is what it
//! would be without it, and only Markdown and the JSON show it.

use std::borrow::Cow;

use super::fib::Fib;

/// Around a mark in a story's text. A noncharacter, and dropped from the
/// document's own text.
pub(super) const SENTINEL: char = '\u{FDEF}';

/// Marks to read into the CP space: `(cp, label)`, in CP order.
pub(super) type Marks = Vec<(u32, String)>;

/// A story's reference marks (in the main text) and definition labels (in the
/// note story, `start` being its first CP).
fn story_notes(
    table: &[u8],
    refs: (u32, u32),
    texts: (u32, u32),
    start: u32,
    prefix: &str,
) -> (Marks, Marks) {
    let cps = |(at, len): (u32, u32)| -> &[u8] {
        table
            .get(at as usize..)
            .and_then(|t| t.get(..len as usize))
            .unwrap_or(&[])
    };
    let cp = |plc: &[u8], i: usize| {
        plc.get(i * 4..i * 4 + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (refs, texts) = (cps(refs), cps(texts));
    // n + 1 CPs, then n two-byte descriptors.
    let n = refs.len().saturating_sub(4) / 6;
    let mut marks = Marks::new();
    let mut defs = Marks::new();
    for i in 0..n {
        let label = format!("[^{prefix}{}]", i + 1);
        if let Some(at) = cp(texts, i).and_then(|at| start.checked_add(at)) {
            defs.push((at, format!("{label}: ")));
        }
        if let Some(at) = cp(refs, i) {
            marks.push((at, label));
        }
    }
    (marks, defs)
}

/// The reference marks of the main text, and the definition labels of the
/// footnote and endnote stories.
pub(super) fn marks(table: &[u8], fib: &Fib) -> (Marks, Marks) {
    let len = |n: i32| n.max(0) as u32;
    let footnotes = len(fib.ccp_text);
    let endnotes = [fib.ccp_ftn, fib.ccp_hdd, fib.ccp_mcr, fib.ccp_atn]
        .into_iter()
        .fold(footnotes, |at, n| at.saturating_add(len(n)));
    let (mut refs, mut defs) =
        story_notes(table, fib.plcf_fnd_ref, fib.plcf_fnd_txt, footnotes, "");
    let (end_refs, end_defs) =
        story_notes(table, fib.plcf_end_ref, fib.plcf_end_txt, endnotes, "e");
    refs.extend(end_refs);
    defs.extend(end_defs);
    refs.sort_by_key(|m| m.0);
    defs.sort_by_key(|m| m.0);
    (refs, defs)
}

/// `text` without its marks.
pub(super) fn strip(text: &str) -> Cow<'_, str> {
    if !text.contains(SENTINEL) {
        return Cow::Borrowed(text);
    }
    text.split(SENTINEL).step_by(2).collect::<String>().into()
}

/// The marks of `text` as `(chars of unmarked text before it, label)`.
/// `collapse`: count as `collapse_whitespace` leaves the text.
pub(super) fn positions(text: &str, collapse: bool) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let (mut at, mut space) = (0, false);
    for (i, part) in text.split(SENTINEL).enumerate() {
        if i % 2 == 1 {
            out.push((at + usize::from(space), part.to_string()));
            continue;
        }
        for c in part.chars() {
            if collapse && c.is_whitespace() {
                space = at > 0;
            } else {
                at += 1 + usize::from(std::mem::take(&mut space));
            }
        }
    }
    out
}

/// `text` with each mark at its char offset (at the end if past it). `marks`
/// are in order of offset.
pub(super) fn insert(text: &str, marks: &[(usize, String)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    let mut at = 0;
    for (offset, label) in marks {
        out.extend(chars.by_ref().take(offset.saturating_sub(at)));
        at = (*offset).max(at);
        out.push_str(label);
    }
    out.extend(chars);
    out
}

/// A table's marks, into its cells. Offsets count the cells' texts in reading
/// order and one more between cells.
pub(super) fn insert_cells(rows: &mut [Vec<String>], marks: &[(usize, String)]) {
    let mut marks = marks.iter().peekable();
    let mut start = 0;
    let mut cells = rows.iter_mut().flatten().peekable();
    while let Some(cell) = cells.next() {
        let end = start + cell.chars().count();
        let mut own = Vec::new();
        // A mark between two cells ends the one; the last cell takes the rest.
        while let Some((at, label)) = marks.next_if(|m| m.0 <= end || cells.peek().is_none()) {
            own.push((at - start, label.clone()));
        }
        if !own.is_empty() {
            *cell = insert(cell, &own);
        }
        // One more between cells: an empty cell's mark is its own.
        start = end + 1;
    }
}

/// The label that makes a paragraph a note's definition, if it starts with one.
pub(super) fn definition(marks: &[(usize, String)]) -> Option<&str> {
    marks
        .first()
        .filter(|(at, label)| *at == 0 && label.ends_with(": "))
        .map(|m| m.1.as_str())
}
