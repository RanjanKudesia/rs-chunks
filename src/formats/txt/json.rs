//! Plain text -> the structured document (`crate::document`).
//!
//! Blocks are the engine's plain-text reader's (paragraphs split on blank
//! lines and at setext headings, before size bounding), typed as it
//! classifies them: heading, list, table, code, else paragraph. As for
//! Markdown, each block keeps `source` — the file's text from where it
//! starts to where the next block starts — so the sources joined are the
//! text, and `lower` gives back the file's chunks and markdown exactly.

use crate::document::{Block, Cell, Common, Document, ListItem, Row, SCHEMA};
use crate::formats::md::common::{is_list_item_line, list_items, strip_list_prefix};

use super::common::{
    classify_blocks, extract_heading_text, heading_level_txt, split_blocks, ContentType,
};

/// The number of each item `list_items` cuts from `source`: what it took off
/// the item's line, when that is a number.
fn numbers(source: &str) -> impl Iterator<Item = Option<String>> + '_ {
    let starts = source
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .filter(|&(i, l)| i == 0 || is_list_item_line(l));
    starts.map(|(_, line)| {
        let line = line.trim();
        let text = strip_list_prefix(line);
        let number = line[..line.len() - text.len()].trim_end();
        number
            .starts_with(|c: char| c.is_ascii_digit())
            .then(|| number.to_string())
    })
}

pub(crate) fn document_from_bytes(bytes: &[u8]) -> Document {
    let text = crate::text_encoding::decode_text(bytes).0;
    let blocks = split_blocks(&text);
    let sources = crate::formats::md::json::sources(
        &text,
        &blocks.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    let mut out = Vec::new();
    let mut next = 0usize;
    let mut outline: Vec<(u32, usize)> = Vec::new();
    let kinds = classify_blocks(&blocks);
    for ((content, source), kind) in blocks.iter().zip(sources).zip(kinds) {
        let level = heading_level_txt(content) as u32;
        if kind == ContentType::HeadingSection {
            while outline.last().is_some_and(|&(l, _)| l >= level) {
                outline.pop();
            }
        }
        let path: Vec<usize> = outline.iter().map(|&(_, id)| id).collect();
        let mut common = |source: Option<String>| {
            next += 1;
            Common {
                id: next - 1,
                heading_path: path.clone(),
                source,
                ..Common::default()
            }
        };
        let block_common = common(Some(source.clone()));
        out.push(match kind {
            ContentType::HeadingSection => {
                outline.push((level, block_common.id));
                Block::Heading {
                    common: block_common,
                    level,
                    text: extract_heading_text(content),
                    spans: Vec::new(),
                    numbering: None,
                }
            }
            ContentType::BulletNumberedList => Block::List {
                ordered: content
                    .trim_start()
                    .starts_with(|c: char| c.is_ascii_digit()),
                // `content` lost its first line's indent; the source has it.
                items: list_items(source.lines())
                    .into_iter()
                    .zip(numbers(&source))
                    .map(|((level, lines), marker)| ListItem {
                        number: None,
                        level,
                        text: lines.join(" "),
                        marker,
                        spans: Vec::new(),
                        common: common(None),
                    })
                    .collect(),
                common: block_common,
            },
            ContentType::Table => Block::Table {
                common: block_common,
                rows: content
                    .lines()
                    .map(|l| Row {
                        before: 0,
                        cells: l
                            .split('|')
                            .map(|c| Cell {
                                hidden: false,
                                text: c.trim().to_string(),
                                kind: None,
                                colspan: 1,
                                rowspan: 1,
                                value: None,
                                blocks: Vec::new(),
                            })
                            .collect(),
                        header: false,
                    })
                    .collect(),
            },
            ContentType::CodeBlock => Block::Code {
                common: block_common,
                language: None,
                text: content.clone(),
            },
            _ => Block::Paragraph {
                common: block_common,
                text: content.clone(),
                spans: Vec::new(),
            },
        });
    }
    crate::formats::md::json::locate(&mut out, 1, false);
    Document {
        schema: SCHEMA.into(),
        format: "txt".into(),
        metadata: Default::default(),
        pagination: None,
        blocks: out,
        annotations: Default::default(),
    }
}
