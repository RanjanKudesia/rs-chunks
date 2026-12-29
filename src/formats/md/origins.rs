//! Which structured-document blocks a markdown (or plain-text) block came
//! from: the last step of chunk → block provenance (`metadata.blocks`) for
//! every format whose chunks are cut from one text.
//!
//! For a file, the document's blocks *are* the text's parsed blocks and the
//! ids follow from their order ([`BlockIds::Own`]). When the text was put
//! together from blocks — a JSON document's, possibly edited, or a PDF's —
//! each block's place in the text is recorded as an [`Origin`] and a parsed
//! block names every origin it overlaps, so ids survive edits that merge,
//! split or drop blocks. (Paragraphs an edit runs together are one paragraph
//! to every mode: a chunk of part of it names them all.) Places are counted in non-whitespace characters:
//! decoding changes line endings and blank lines, never those.

use std::collections::HashMap;

use super::common::{bounded, is_list_item_line, MdBlock, MdBlockType};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Origin {
    pub start: usize,
    pub end: usize,
    pub id: usize,
}

#[derive(Debug, Clone, Default)]
pub(crate) enum BlockIds {
    /// The text's own parsed blocks, numbered as `json::Builder` numbers them.
    #[default]
    Own,
    At(Vec<Origin>),
    /// No structured document to name (markdown handed in by a caller).
    Unknown,
}

/// Non-whitespace characters in `s`.
pub(crate) fn ink(s: &str) -> usize {
    s.chars().filter(|c| !c.is_whitespace()).count()
}

/// The byte offset in `body` each block starts at: the first line, at or
/// after the end of the block before, whose trimmed text is its first line.
pub(crate) fn starts(body: &str, blocks: &[&str]) -> Vec<usize> {
    let lines: Vec<&str> = body.lines().collect();
    let mut offsets: Vec<usize> = Vec::with_capacity(lines.len() + 1);
    let mut at = 0;
    for piece in body.split_inclusive('\n') {
        offsets.push(at);
        at += piece.len();
    }
    let mut cursor = 0;
    blocks
        .iter()
        .map(|b| {
            let first = b.lines().next().unwrap_or("").trim();
            let start = (cursor..lines.len())
                .find(|&j| lines[j].trim() == first)
                .unwrap_or(cursor);
            // A loose list's blank lines are not in its text.
            cursor = start;
            for line in b.lines() {
                while !line.trim().is_empty()
                    && lines.get(cursor).is_some_and(|l| l.trim().is_empty())
                {
                    cursor += 1;
                }
                cursor += 1;
            }
            cursor = cursor.max(start + 1);
            offsets.get(start).copied().unwrap_or(body.len())
        })
        .collect()
}

/// Where each of `text`'s parsed blocks sits in it, in ink.
fn places(text: &str, contents: &[&str]) -> Vec<(usize, usize)> {
    let (mut byte, mut inked) = (0, 0);
    starts(text, contents)
        .into_iter()
        .zip(contents)
        .map(|(start, content)| {
            let start = start.max(byte);
            inked += ink(&text[byte..start]);
            byte = start;
            (inked, inked + ink(content))
        })
        .collect()
}

/// The ids of `text` behind each piece: `pieces` are the parsed blocks
/// (`contents`) after size bounding, each with the block it is a piece of.
pub(crate) fn ids_at<'a>(
    text: &str,
    contents: &[&str],
    pieces: impl Iterator<Item = (usize, &'a str)>,
    origins: &[Origin],
) -> Vec<Vec<usize>> {
    let places = places(text, contents);
    let pieces: Vec<(usize, usize)> = pieces.map(|(source, piece)| (source, ink(piece))).collect();
    // Pieces cut a block up in order; one that repeats something (a table's
    // header on every part) says so by its size, and is then the whole block.
    let mut sizes = vec![0; contents.len()];
    pieces.iter().for_each(|&(source, n)| sizes[source] += n);
    let (mut first, mut at, mut current) = (0, 0, usize::MAX);
    pieces
        .into_iter()
        .map(|(source, n)| {
            let (start, end) = places[source];
            if source != current {
                (current, at) = (source, start);
            }
            let (from, to) = if sizes[source] == end - start {
                (at, at + n)
            } else {
                (start, end)
            };
            at += n;
            while origins.get(first).is_some_and(|o| o.end <= start) {
                first += 1;
            }
            origins[first..]
                .iter()
                .take_while(|o| o.start < to)
                .filter(|o| o.end > from && o.start < o.end)
                .map(|o| o.id)
                .collect()
        })
        .collect()
}

/// `raw`'s own blocks as origins, for when what is chunked is not `raw`
/// itself but its decoded body.
pub(crate) fn own_origins(raw: &str) -> Vec<Origin> {
    let blocks = super::common::parse_markdown_blocks_unbounded(raw);
    let contents: Vec<&str> = blocks.iter().map(|b| b.content.as_str()).collect();
    places(raw, &contents)
        .into_iter()
        .zip(own_ids(&blocks))
        .map(|((start, end), id)| Origin { start, end, id })
        .collect()
}

/// Where each of `raw`'s blocks and list items starts, in ink, by the id
/// `json::Builder` gives it.
pub(crate) fn own_starts(raw: &str) -> HashMap<usize, usize> {
    let blocks = super::common::parse_markdown_blocks_unbounded(raw);
    let contents: Vec<&str> = blocks.iter().map(|b| b.content.as_str()).collect();
    let mut out = HashMap::new();
    for ((b, (start, _)), id) in blocks
        .iter()
        .zip(places(raw, &contents))
        .zip(own_ids(&blocks))
    {
        out.entry(id).or_insert(start);
        if b.block_type != MdBlockType::List {
            continue;
        }
        // Items as `list_items` cuts them: the first line, then each marker.
        let (mut at, mut item) = (start, id);
        for l in b.content.lines().filter(|l| !l.trim().is_empty()) {
            if item == id || is_list_item_line(l) {
                item += 1;
                out.insert(item, at);
            }
            at += ink(l);
        }
    }
    out
}

/// Ids as `json::Builder` gives them: one per block, and a list's items take
/// the ids after the list's own.
fn own_ids(blocks: &[MdBlock]) -> impl Iterator<Item = usize> + '_ {
    blocks.iter().scan(0, |next, b| {
        let id = *next;
        *next += 1 + if b.block_type == MdBlockType::List {
            super::common::list_items(b.content.lines()).len()
        } else {
            0
        };
        Some(id)
    })
}

impl BlockIds {
    /// For `text`, the decoded body of `raw`: decoding can drop a leading
    /// front-matter block (and a BOM), which moves everything after it.
    pub(crate) fn for_body(&self, raw: &str, text: &str) -> BlockIds {
        if raw == text {
            return self.clone();
        }
        let origins = match self {
            BlockIds::Unknown => return BlockIds::Unknown,
            BlockIds::Own => own_origins(raw),
            BlockIds::At(o) => o.clone(),
        };
        let lost = ink(raw).saturating_sub(ink(text));
        BlockIds::At(
            origins
                .into_iter()
                .map(|o| Origin {
                    start: o.start.saturating_sub(lost),
                    end: o.end.saturating_sub(lost),
                    id: o.id,
                })
                .collect(),
        )
    }

    /// Parse `text` and size-bound its blocks, with the ids behind each.
    pub(crate) fn parse(
        &self,
        text: &str,
        loose_lists: bool,
    ) -> (Vec<MdBlock>, Option<Vec<Vec<usize>>>) {
        let unbounded = super::common::read_blocks(text, loose_lists);
        // Counted before the size cut; places are still the text's own.
        let cut = |mut blocks: Vec<MdBlock>, first| {
            if loose_lists {
                for b in &mut blocks {
                    if b.block_type == MdBlockType::List {
                        super::common::count_lazy(&mut b.content);
                    }
                }
            }
            bounded(blocks, first)
        };
        match self {
            BlockIds::Unknown => (cut(unbounded, 0), None),
            BlockIds::Own => {
                let own: Vec<usize> = own_ids(&unbounded).collect();
                let blocks = cut(unbounded, 0);
                let ids = blocks.iter().map(|b| vec![own[b.source]]).collect();
                (blocks, Some(ids))
            }
            BlockIds::At(origins) => {
                let blocks = cut(unbounded.clone(), 0);
                let contents: Vec<&str> = unbounded.iter().map(|b| b.content.as_str()).collect();
                let ids = ids_at(
                    text,
                    &contents,
                    blocks.iter().map(|b| (b.source, b.content.as_str())),
                    origins,
                );
                (blocks, Some(ids))
            }
        }
    }
}

/// Text put together from pieces, and where each piece's ids sit in it.
#[derive(Default)]
pub(crate) struct Assembled {
    pub text: String,
    pub origins: Vec<Origin>,
    inked: usize,
}

impl Assembled {
    pub(crate) fn push(&mut self, piece: &str, ids: impl IntoIterator<Item = usize>) {
        self.place(piece, ids);
        self.text.push_str(piece);
    }

    /// Record where `piece` sits without writing it, for text that is
    /// rewritten later: `piece` is what it will read then.
    pub(crate) fn place(&mut self, piece: &str, ids: impl IntoIterator<Item = usize>) {
        let start = self.inked;
        self.inked += ink(piece);
        self.origins.extend(ids.into_iter().map(|id| Origin {
            start,
            end: self.inked,
            id,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_names_every_origin_it_overlaps() {
        // Two document blocks the reader takes as one paragraph, then a list.
        let mut a = Assembled::default();
        a.push("Intro\n", [7]);
        a.push("Body text\n\n", [9]);
        a.push("- item\n", [12]);
        let ids = |pieces: &[(usize, &'static str)]| {
            ids_at(
                &a.text,
                &["Intro\nBody text", "- item"],
                pieces.iter().copied(),
                &a.origins,
            )
        };
        assert_eq!(
            ids(&[(0, "Intro\nBody text"), (1, "- item")]),
            [vec![7, 9], vec![12]]
        );
        // Cut by size: each piece names only what it holds.
        assert_eq!(
            ids(&[(0, "Intro"), (0, "Body text"), (1, "- item")]),
            [vec![7], vec![9], vec![12]]
        );
    }

    #[test]
    fn dropped_front_matter_moves_the_ids() {
        let raw = "---\ntitle: X\n---\n\nOne.\n\nTwo.\n";
        let body = "\nOne.\n\nTwo.\n";
        let ids = BlockIds::Own.for_body(raw, body);
        let own: Vec<usize> = super::super::json::blocks(raw, false)
            .iter()
            .rev()
            .take(2)
            .rev()
            .map(|b| b.common().id)
            .collect();
        assert_eq!(
            ids.parse(body, false).1.unwrap(),
            own.iter().map(|id| vec![*id]).collect::<Vec<_>>()
        );
    }
}
