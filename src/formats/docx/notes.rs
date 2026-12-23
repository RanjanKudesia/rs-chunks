//! Where a paragraph's footnote and endnote references sit. Chunk text carries
//! no mark for them; markdown and the JSON need the position, so it is kept
//! apart from the block's text.

use super::block_model::DocxBlock;
use super::runs::Runs;

/// Stands for one reference in [`Noted::marked`]; a noncharacter, so no
/// document text is mistaken for it.
pub(super) const NOTE: char = '\u{FDEF}';

/// One reference: where it sits (a byte offset in the paragraph's runs), and
/// which note (`end`: an endnote).
#[derive(Debug)]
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
    let at: Vec<_> = refs
        .iter()
        .map(|r| (r.end, r.id.clone(), text[lead..r.at].chars().count()))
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
