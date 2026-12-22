//! Markdown -> the structured document (`crate::document`).
//!
//! Blocks are the engine's markdown reader's (before size bounding), with
//! their fields cleaned for reading — heading text without `#`, list items
//! without markers, inline markup stripped, table cells split. Each block also
//! keeps `source`: the file's text from where the block starts to where the
//! next one starts. Joined, the sources are the body exactly, which is what
//! lets `lower` give back the file's chunks and markdown byte for byte.
//!
//! Front matter (`---` … `---`) is not body; its `title`, `author`,
//! `description` and `tags`/`keywords` lines fill `metadata`.

use crate::document::{Block, Cell, Common, Document, ListItem, Metadata, Row, SCHEMA};

use super::common::{
    heading_level, heading_source, is_table_delimiter_row, list_items,
    parse_markdown_blocks_unbounded, split_cells, strip_front_matter, strip_inline, MdBlock,
    MdBlockType,
};

pub(crate) fn document_from_bytes(bytes: &[u8]) -> Document {
    let raw = crate::text_encoding::decode_text(bytes).0;
    let body = strip_front_matter(&raw);
    let metadata = front_matter(&raw[..raw.len() - body.len()]);
    Document {
        schema: SCHEMA.into(),
        format: "md".into(),
        metadata,
        pagination: None,
        blocks: blocks(body),
        annotations: Default::default(),
    }
}

/// A markdown text's blocks (before size bounding), each with its `source`
/// span: joined in order, the sources are `text`.
pub(crate) fn blocks(text: &str) -> Vec<Block> {
    super::inline::with_definitions(text, || {
        let parsed = parse_markdown_blocks_unbounded(text);
        let sources = sources(
            text,
            &parsed
                .iter()
                .map(|b| b.content.as_str())
                .collect::<Vec<_>>(),
        );
        let mut b = Builder::default();
        for (block, source) in parsed.iter().zip(sources) {
            b.push(block, source);
        }
        b.out
    })
}

/// Each block's span of `body`: from the line it starts on to the line the
/// next one starts on (the first from 0, the last to the end), so the spans
/// joined are `body`.
pub(crate) fn sources(body: &str, blocks: &[&str]) -> Vec<String> {
    let starts = super::origins::starts(body, blocks);
    (0..blocks.len())
        .map(|k| {
            let from = if k == 0 { 0 } else { starts[k] };
            let to = starts.get(k + 1).copied().unwrap_or(body.len());
            body[from.min(to)..to].to_string()
        })
        .collect()
}

fn front_matter(fm: &str) -> Metadata {
    let mut m = Metadata::default();
    for line in fm.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim().trim_matches(['"', '\'']).trim();
        if v.is_empty() {
            continue;
        }
        match k.trim().to_ascii_lowercase().as_str() {
            "title" => m.title = Some(v.to_string()),
            "author" => m.author = Some(v.to_string()),
            "description" => m.description = Some(v.to_string()),
            "tags" | "keywords" => {
                m.keywords = crate::formats::opc_props::split_keywords(v.trim_matches(['[', ']']))
            }
            _ => {}
        }
    }
    m
}

#[derive(Default)]
struct Builder {
    out: Vec<Block>,
    next: usize,
    outline: Vec<(u32, usize)>,
}

impl Builder {
    fn common(&mut self, source: Option<String>) -> Common {
        let id = self.next;
        self.next += 1;
        Common {
            id,
            heading_path: self.outline.iter().map(|&(_, id)| id).collect(),
            source,
            ..Common::default()
        }
    }

    fn push(&mut self, b: &MdBlock, source: String) {
        let source = Some(source);
        match b.block_type {
            MdBlockType::Heading => {
                let level = heading_level(&b.content) as u32;
                while self.outline.last().is_some_and(|&(l, _)| l >= level) {
                    self.outline.pop();
                }
                let common = self.common(source);
                self.outline.push((level, common.id));
                let text = strip_inline(heading_source(&b.content));
                self.out.push(Block::Heading {
                    common,
                    level,
                    text,
                    spans: Vec::new(),
                    numbering: None,
                });
            }
            MdBlockType::Paragraph => {
                let common = self.common(source);
                self.out.push(Block::Paragraph {
                    common,
                    text: strip_inline(&b.content),
                    spans: Vec::new(),
                });
            }
            MdBlockType::Code => {
                let common = self.common(source);
                let mut lines: Vec<&str> = b.content.lines().collect();
                let language = lines
                    .first()
                    .map(|l| l.trim().trim_start_matches('`').trim().to_string())
                    .filter(|l| !l.is_empty());
                if !lines.is_empty() {
                    lines.remove(0);
                }
                if lines.last().is_some_and(|l| l.trim().starts_with("```")) {
                    lines.pop();
                }
                self.out.push(Block::Code {
                    common,
                    language,
                    text: lines.join("\n"),
                });
            }
            MdBlockType::List => {
                let common = self.common(source);
                let ordered = b
                    .content
                    .trim_start()
                    .starts_with(|c: char| c.is_ascii_digit());
                let items = list_items(b.content.lines())
                    .into_iter()
                    .map(|(level, lines)| ListItem {
                        level,
                        text: lines
                            .into_iter()
                            .map(strip_inline)
                            .collect::<Vec<_>>()
                            .join(" "),
                        marker: None,
                        spans: Vec::new(),
                        common: self.common(None),
                    })
                    .collect();
                self.out.push(Block::List {
                    common,
                    ordered,
                    items,
                });
            }
            MdBlockType::Table => {
                let common = self.common(source);
                let lines: Vec<&str> = b.content.lines().collect();
                let header = lines.get(1).is_some_and(|l| is_table_delimiter_row(l));
                let rows = lines
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !(header && *i == 1))
                    .map(|(i, l)| Row {
                        cells: split_cells(l)
                            .into_iter()
                            .map(|c| Cell {
                                text: strip_inline(c),
                                kind: None,
                                colspan: 1,
                                rowspan: 1,
                                blocks: Vec::new(),
                            })
                            .collect(),
                        header: header && i == 0,
                    })
                    .collect();
                self.out.push(Block::Table { common, rows });
            }
        }
    }
}
