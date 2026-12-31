//! Chunk → block provenance for Word: which of the structured document's
//! (`get_json`) blocks a chunk holds.
//!
//! The document is built from the rich walk; the chunk modes read the plain
//! one. [`assign_ids`] gives each plain-walk block the id `json::assemble`
//! gives it, from facts both walks have. A block rebuilt from a JSON document
//! already carries its own (`lower.rs`). The modes keep the ids beside the
//! text they came with.

use super::block_model::{docx_heading_level, DocxBlock, DocxBlockKind};

/// The blocks behind one paragraph's or table's text: its own, and — where
/// the text ends in an "[Image…]" line — the picture's.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Prov {
    pub id: usize,
    pub image: Option<usize>,
}

impl Prov {
    pub fn ids(&self) -> Vec<usize> {
        std::iter::once(self.id).chain(self.image).collect()
    }

    /// `text` split by the block that holds it.
    pub fn parts<'a>(&self, text: &'a str) -> Vec<(usize, &'a str)> {
        match self
            .image
            .and_then(|i| text.rsplit_once('\n').map(|(t, marker)| (i, t, marker)))
        {
            Some((i, t, marker)) => vec![(self.id, t), (i, marker)],
            None => vec![(self.id, text)],
        }
    }
}

impl DocxBlock {
    /// The block of this paragraph's or table's `k`th picture.
    pub(super) fn image_id(&self, k: usize) -> usize {
        self.image_ids.get(k).copied().unwrap_or(self.json_id)
    }

    /// The `drawing` block a paragraph has in the JSON, if it has one; `true`
    /// for a bare shape.
    pub(super) fn drawing_block(&self) -> Option<bool> {
        if self.has_drawing {
            (self.images.is_empty() || self.object.is_some()).then_some(false)
        } else {
            (self.shape && self.images.is_empty()).then_some(true)
        }
    }

    /// For the block's text, marker line included (`text_with_image_marker`).
    pub(super) fn prov(&self) -> Prov {
        let marked = self.kind == DocxBlockKind::Paragraph
            && self.has_drawing
            && !self.text.trim().is_empty();
        Prov {
            id: self.json_id,
            image: marked.then(|| self.image_id(0)),
        }
    }
}

/// Number the plain walk's blocks as `json::assemble::build` numbers the rich
/// walk's: the same ids in the same order, one top-level id per block (a list
/// item's is its list's, a text box's content its box's).
///
/// `ordered` says whether a list paragraph's list is numbered — asked only
/// where two neighbours could differ, since it can mean reading
/// `numbering.xml`.
pub(super) fn assign_ids(blocks: &mut [DocxBlock], mut ordered: impl FnMut(&DocxBlock) -> bool) {
    let (mut next, mut last) = (0, 0);
    let (mut box_id, mut box_filled) = (None, false);
    // (list id, its latest item), for the body and for the open text box.
    let mut lists: [Option<(usize, usize)>; 2] = [None, None];
    for i in 0..blocks.len() {
        if blocks[i].continuation {
            blocks[i].json_id = last;
            continue;
        }
        let b = &blocks[i];
        if !b.in_text_box && box_filled {
            (box_id, box_filled, lists) = (None, false, [None, None]);
        }
        if b.in_text_box && box_id.is_none() {
            box_id = Some(next);
            next += 1;
        }
        let first = next;
        let list = &mut lists[b.in_text_box as usize];
        let paragraph = b.kind == DocxBlockKind::Paragraph;
        let mut own = first;
        if let Some(c) = &b.chart {
            if c.follows {
                blocks[i].json_id = last;
                continue;
            }
            // The drawing, its paragraphs and its table.
            next += 1 + c.texts.len() + usize::from(!c.rows.is_empty());
            *list = None;
        } else if !paragraph {
            // A table reserves an id for everything it could nest.
            next += 1 + (b.pictures + b.nested_tables) as usize;
            *list = None;
        } else if !b.text.trim().is_empty() || b.kept_bare() {
            if b.is_list
                && docx_heading_level(b.heading_style.as_deref(), b.outline_level).is_none()
            {
                let open = list.filter(|&(_, at)| {
                    let p = &blocks[at];
                    (p.num_id, &p.heading_style) == (b.num_id, &b.heading_style)
                        || ordered(p) == ordered(b)
                });
                next += if open.is_some() { 1 } else { 2 };
                own = open.map_or(first, |(id, _)| id);
                *list = Some((own, i));
            } else {
                next += 1;
                *list = None;
            }
        }
        // Pictures (or the drawing without one), then breaks.
        let media = match paragraph {
            false => 0,
            true => {
                let drawing = b.drawing_block().is_some();
                b.images.len() + drawing as usize
            }
        };
        let image_ids: Vec<usize> = if b.in_text_box {
            Vec::new()
        } else {
            (next..next + media).collect()
        };
        let extra = media + b.page_break as usize + b.section_break as usize;
        if extra > 0 {
            next += extra;
            *list = None;
        }
        box_filled |= b.in_text_box && next > first;
        last = box_id.filter(|_| b.in_text_box).unwrap_or(own);
        blocks[i].json_id = last;
        blocks[i].image_ids = image_ids;
    }
}

/// The ids each piece of a split text holds. `parts` are the text in order,
/// by block. Splitters only touch whitespace, and re-balancing emphasis only
/// adds or drops `*`, so what is left counts off exactly.
pub(super) fn split_ids(parts: &[(usize, &str)], pieces: &[String]) -> Vec<Vec<usize>> {
    if let [_] = pieces {
        return vec![parts.iter().map(|p| p.0).collect()];
    }
    let count = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace() && *c != '*')
            .count()
    };
    let mut spans = Vec::with_capacity(parts.len());
    let mut at = 0;
    for (id, text) in parts {
        let n = count(text);
        if n > 0 || !text.trim().is_empty() {
            spans.push((at, at + n, *id));
        }
        at += n;
    }
    let (mut start, mut first) = (0, 0);
    pieces
        .iter()
        .map(|p| {
            let end = start + count(p);
            while spans
                .get(first)
                .is_some_and(|s| s.1 <= start && s.0 < start)
            {
                first += 1;
            }
            // A part of nothing but `*` (a `***` rule) has no width: it is in
            // the piece around it or, where two pieces meet, the one with the
            // stars at that edge.
            let holds = |at: usize| {
                start < at && at < end
                    || at == start && p.trim_start().starts_with('*')
                    || at == end && p.trim_end().ends_with('*')
            };
            let ids = spans[first..]
                .iter()
                .take_while(|s| s.0 <= end)
                .filter(|s| if s.0 == s.1 { holds(s.0) } else { s.0 < end })
                .filter(|s| s.0 == s.1 || s.1 > start)
                .map(|s| s.2)
                .collect();
            start = end;
            ids
        })
        .collect()
}
