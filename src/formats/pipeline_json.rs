//! The structured document for every markdown-pipeline format but PDF —
//! `.eml` `.mbox` `.msg` `.odt` `.odp` `.rtf` `.ipynb` `.json` `.jsonl`
//! `.ndjson` — and its inverse.
//!
//! These formats chunk the markdown they assemble from their source
//! ([`Loaded`]), stamped with their `document_metadata`. So the document is:
//! - the blocks of that markdown, each with its `source` span (as `.md`), so
//!   the sources joined are the markdown byte for byte;
//! - `metadata.custom` = the format's `document_metadata`, verbatim (key order
//!   included — `serde_json` keeps it), with the common keys also typed;
//! - for the JSON family, `location.record` on each block: the record it was
//!   rendered from, which is what `record_range` is computed from;
//! - `location.message` on a mailbox's blocks, `location.slide` on an `.odp`'s;
//! - for `.mbox`, `annotations.messages`: what each chunk's `message_*`
//!   metadata is stamped from.
//!
//! [`loaded`] rebuilds the `Loaded` (and the mailbox's messages) from that, so
//! each format's own chunk path — `chunk_mbox`, `chunk_odp`, notebooks'
//! `swallow_empty` — runs unchanged on it.

use crate::document::{Block, Document, Message, Metadata, SCHEMA};
use crate::formats::eml::mbox::MboxMessageInfo;
use crate::formats::md::common::parse_markdown_blocks;
use crate::formats::md::origins::BlockIds;
use crate::formats::pipeline::Loaded;

pub(crate) fn document(format: &str, loaded: &Loaded, messages: &[MboxMessageInfo]) -> Document {
    let mut blocks = crate::formats::md::json::blocks(&loaded.markdown, false);
    if let Some(starts) = &loaded.records {
        // `starts` index the size-bounded blocks; each block here is one or
        // more of those.
        let mut first = 0usize;
        for b in &mut blocks {
            let record = starts.partition_point(|s| *s <= first).checked_sub(1);
            first += parts(b);
            b.common_mut().location.record = record.map(|r| r as u32);
        }
    }
    number(&mut blocks, &loaded.metadata["source_type"]);
    let mut doc = Document {
        schema: SCHEMA.into(),
        format: format.into(),
        metadata: metadata(&loaded.metadata),
        pagination: None,
        blocks,
        annotations: Default::default(),
    };
    doc.annotations.messages = messages
        .iter()
        .map(|m| Message {
            number: m.index as u32,
            subject: m.subject.clone(),
            from: m.from.clone(),
            date: m.date.clone(),
            message_id: m.message_id.clone(),
            in_reply_to: m.in_reply_to.clone(),
            references: m.references.clone(),
        })
        .collect();
    doc
}

/// Move the numbers marked in a document's list lines to the items' `marker`:
/// sources and texts are as the markdown has them.
pub(crate) fn unmark(doc: &mut Document) {
    let drop = |s: &mut String| {
        if let std::borrow::Cow::Owned(without) = crate::list_number::in_markdown(s) {
            *s = without;
        }
    };
    for b in &mut doc.blocks {
        if let Block::Heading {
            common,
            text,
            numbering,
            ..
        } = b
        {
            if let Some(("", number, after)) = crate::list_number::split_mark(text) {
                *numbering = Some(number.to_string());
                *text = after.to_string();
            }
            if let Some(source) = &mut common.source {
                if let std::borrow::Cow::Owned(shown) = crate::list_number::show_headings(source) {
                    *source = shown;
                }
            }
        }
        if let Some(source) = &mut b.common_mut().source {
            drop(source);
        }
        // A list line can end a paragraph.
        if let Block::Paragraph { text, .. } = b {
            drop(text);
        }
        let Block::List { items, .. } = b else {
            continue;
        };
        for item in items {
            item.marker = None;
            // Its own mark leads; one further on is another line's.
            if let Some(("", number, text)) = crate::list_number::split_mark(&item.text) {
                item.marker = (!number.is_empty()).then(|| number.to_string());
                item.text = text.to_string();
            }
            drop(&mut item.text);
        }
    }
}

/// The inverse: each item's `marker` marked in its line, for chunking. An item
/// of a numbered list without one gets no number.
pub(crate) fn marked(doc: &Document) -> Document {
    let mut doc = doc.clone();
    let rtf = doc.format == "rtf";
    for b in &mut doc.blocks {
        let Block::List {
            common,
            ordered,
            items,
        } = b
        else {
            continue;
        };
        let Some(source) = &mut common.source else {
            for item in items {
                if *ordered || item.marker.is_some() {
                    let number = item.marker.as_deref().unwrap_or("");
                    item.text = crate::list_number::mark(number, &item.text);
                }
            }
            continue;
        };
        let mut items = items.iter();
        let lines = source.split('\n').map(|line| {
            if !crate::formats::md::common::is_list_item_line(line) {
                let own = rtf.then(|| crate::list_number::own_line(line)).flatten();
                return own.unwrap_or_else(|| line.to_string());
            }
            let marker = items.next().and_then(|i| i.marker.as_deref());
            let numbered = line.trim_start().starts_with(|c: char| c.is_ascii_digit());
            match marker.or(numbered.then_some("")) {
                Some(n) => {
                    crate::list_number::mark_item(line, n).unwrap_or_else(|| line.to_string())
                }
                None => line.to_string(),
            }
        });
        *source = lines.collect::<Vec<_>>().join("\n");
    }
    doc
}

/// Which message of a mailbox, or slide of an `.odp`, each block is on: the
/// `## Message N` / `## Slide N` headings the markdown is assembled with say so.
fn number(blocks: &mut [Block], source_type: &serde_json::Value) {
    let word = match source_type.as_str() {
        Some("mbox") => "Message ",
        Some("odp") => "Slide ",
        _ => return,
    };
    let mut at: Option<u32> = None;
    for b in blocks {
        if let Block::Heading { level: 2, text, .. } = b {
            let n = text.strip_prefix(word).and_then(|n| n.parse().ok());
            // Numbers only go up, so a body's own "Message 2" is not a new one.
            at = n.filter(|&n| at.is_none_or(|at| n > at)).or(at);
        }
        let location = &mut b.common_mut().location;
        match word {
            "Slide " => location.slide = at,
            _ => location.message = at,
        }
    }
}

/// How many size-bounded blocks the engine makes of this block.
fn parts(b: &Block) -> usize {
    let text = b
        .common()
        .source
        .clone()
        .unwrap_or_else(|| crate::formats::md::lower::render(b));
    parse_markdown_blocks(&text).len()
}

/// `document_metadata` verbatim in `custom`; the keys every format means the
/// same way, typed.
fn metadata(dm: &serde_json::Value) -> Metadata {
    let s = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| dm.get(*k).and_then(|v| v.as_str()).map(str::to_string))
            .filter(|v| !v.trim().is_empty())
    };
    Metadata {
        title: s(&["title", "subject"]),
        subject: s(&["subject"]),
        author: s(&["author", "creator", "from"]),
        language: s(&["language"]),
        created: s(&["created", "creation_date", "date"]),
        modified: s(&["modified"]),
        custom: dm.as_object().cloned().unwrap_or_default(),
        ..Metadata::default()
    }
}

/// The `Loaded` (and mailbox messages) a document stands for.
pub(crate) fn loaded(doc: &Document) -> (Loaded, Vec<MboxMessageInfo>) {
    let (markdown, at) = crate::formats::md::lower::body_with_origins(&doc.blocks);
    let custom = &doc.metadata.custom;
    let records = custom
        .get("record_count")
        .and_then(|v| v.as_u64())
        .filter(|_| matches!(doc.format.as_str(), "json" | "jsonl" | "ndjson"))
        .map(|count| {
            // Record r starts at the first block of the first record ≥ r — so a
            // record that rendered to nothing shares its successor's start, as
            // the reader numbers them.
            let mut firsts: Vec<(u32, usize)> = Vec::new();
            let mut at = 0usize;
            for b in &doc.blocks {
                if let Some(r) = b.common().location.record {
                    firsts.push((r, at));
                }
                at += parts(b);
            }
            (0..count as u32)
                .map(|r| {
                    firsts
                        .iter()
                        .find(|(fr, _)| *fr >= r)
                        .map_or(at, |&(_, s)| s)
                })
                .collect()
        });
    let messages = doc
        .annotations
        .messages
        .iter()
        .map(|m| MboxMessageInfo {
            index: m.number as usize,
            subject: m.subject.clone(),
            from: m.from.clone(),
            date: m.date.clone(),
            message_id: m.message_id.clone(),
            in_reply_to: m.in_reply_to.clone(),
            references: m.references.clone(),
        })
        .collect();
    (
        Loaded {
            markdown,
            images: Vec::new(),
            metadata: serde_json::Value::Object(custom.clone()),
            records,
            ids: BlockIds::At(at),
        },
        messages,
    )
}

/// Say which page each block starts on, from where in the markdown the file
/// puts its page breaks (`breaks` and the body's `end`, in non-whitespace
/// characters). A file that says nothing gets no page.
pub(crate) fn set_pages(doc: &mut Document, markdown: &str, breaks: &[usize], end: usize) {
    if breaks.is_empty() {
        return;
    }
    let page = |at: usize| (at < end).then(|| breaks.partition_point(|&b| b <= at) as u32 + 1);
    // A block, or a list item, is on the page it starts on.
    let starts = crate::formats::md::origins::own_starts(markdown);
    for b in &mut doc.blocks {
        let common = b.common_mut();
        common.location.page = starts.get(&common.id).copied().and_then(page);
        if let Block::List { items, .. } = b {
            for item in items {
                let common = &mut item.common;
                common.location.page = starts.get(&common.id).copied().and_then(page);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_and_its_items_are_on_the_pages_they_start_on() {
        let markdown = "- one\n- two\n- three\n\nafter\n";
        let mut doc = Document {
            schema: SCHEMA.into(),
            format: "odt".into(),
            metadata: Default::default(),
            pagination: None,
            blocks: crate::formats::md::json::blocks(markdown, false),
            annotations: Default::default(),
        };
        // A page starts at "- two", in ink, and another at "after".
        set_pages(&mut doc, markdown, &[4, 14], usize::MAX);
        let Block::List { common, items, .. } = &doc.blocks[0] else {
            panic!("a list");
        };
        assert_eq!(common.location.page, Some(1));
        let pages: Vec<_> = items.iter().map(|i| i.common.location.page).collect();
        assert_eq!(pages, [Some(1), Some(2), Some(2)]);
        assert_eq!(doc.blocks[1].common().location.page, Some(3));
    }
}
