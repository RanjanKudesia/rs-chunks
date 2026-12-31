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

use crate::document::{Block, Cell, Common, Document, ListItem, Location, Metadata, Row, SCHEMA};

use super::common::{
    closes_fence, count_lazy, fence_opened, heading_level, heading_source, is_horizontal_rule,
    is_list_item_line, is_setext_underline, is_table_delimiter_row, list_items, ordered_marker,
    read_blocks, split_cells, strip_front_matter, strip_inline, MdBlock, MdBlockType,
};

pub(crate) fn document_from_bytes(bytes: &[u8]) -> Document {
    let raw = crate::text_encoding::decode_text(bytes).0;
    let body = strip_front_matter(&raw);
    let front = &raw[..raw.len() - body.len()];
    let metadata = front_matter(front);
    let mut blocks = blocks(body, true);
    locate(&mut blocks, 1 + front.matches('\n').count() as u32, true);
    Document {
        schema: SCHEMA.into(),
        format: "md".into(),
        metadata,
        pagination: None,
        blocks,
        annotations: Default::default(),
    }
}

/// A markdown text's blocks (before size bounding), each with its `source`
/// span: joined in order, the sources are `text`.
pub(crate) fn blocks(text: &str, loose_lists: bool) -> Vec<Block> {
    super::inline::with_definitions(text, || {
        let parsed = read_blocks(text, loose_lists);
        let sources = sources(
            text,
            &parsed
                .iter()
                .map(|b| b.content.as_str())
                .collect::<Vec<_>>(),
        );
        let mut b = Builder {
            loose_lists,
            ..Builder::default()
        };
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

/// Set each block's source lines from its `source` span, for a document read
/// straight from a file (not for text a format assembled). The spans are
/// consecutive, the first starting on line `first`. `markdown`: horizontal
/// rules belong to no block and a heading may be underlined.
pub(crate) fn locate(blocks: &mut [Block], first: u32, markdown: bool) {
    let mut at = first;
    for block in blocks {
        // Taken and put back: the block is written while its lines are read.
        let Some(source) = block.common_mut().source.take() else {
            continue;
        };
        // Only the ends of a block are read: most of one is never split up.
        // In byte-wide sums, which vectorize.
        let breaks: usize = source
            .as_bytes()
            .chunks(255)
            .map(|c| usize::from(c.iter().map(|&b| u8::from(b == b'\n')).sum::<u8>()))
            .sum();
        let count = breaks + usize::from(!source.is_empty() && !source.ends_with('\n'));
        let lines = || source.split_terminator('\n');
        let inked = |l: &str| !l.trim().is_empty();
        let text = |l: &str| inked(l) && !(markdown && is_horizontal_rule(l));
        if let Some(a) = lines().position(text) {
            let back = |keep: &dyn Fn(&str) -> bool| {
                let from_end = source.rsplit_terminator('\n').position(keep);
                from_end.map_or(a, |k| (count - 1 - k).max(a))
            };
            let b = match block {
                Block::Heading { .. } if markdown => {
                    a + usize::from(lines().nth(a + 1).is_some_and(is_setext_underline))
                }
                // A fence ends the block; unclosed, it runs to the end, rules and all.
                Block::Code { .. } if markdown => {
                    let open = lines().nth(a).and_then(fence_opened).unwrap_or(3);
                    lines()
                        .skip(a + 1)
                        .position(|l| closes_fence(l, open))
                        .map_or_else(|| back(&inked), |k| a + 1 + k)
                }
                _ => back(&text),
            };
            let set = |to: &mut Location, a: usize, b: usize| {
                to.line = Some(at + a as u32);
                to.line_end = (b > a).then(|| at + b as u32);
            };
            set(&mut block.common_mut().location, a, b);
            if let Block::List { items, .. } = block {
                // Items as `list_items` cuts them: each starts at a marker.
                let mut items = items.iter_mut();
                let mut open: Option<(&mut ListItem, usize)> = None;
                for (i, l) in lines().enumerate().take(b + 1).skip(a) {
                    match &mut open {
                        _ if !inked(l) => {}
                        Some((item, a)) if !is_list_item_line(l) => {
                            set(&mut item.common.location, *a, i)
                        }
                        _ => {
                            open = items.next().map(|item| {
                                set(&mut item.common.location, i, i);
                                (item, i)
                            })
                        }
                    }
                }
            }
        }
        block.common_mut().source = Some(source);
        at += breaks as u32;
    }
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
    loose_lists: bool,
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
                let open = lines.first().and_then(|l| fence_opened(l)).unwrap_or(3);
                if !lines.is_empty() {
                    lines.remove(0);
                }
                if lines.last().is_some_and(|l| closes_fence(l, open)) {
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
                let mut counted = b.content.clone();
                if self.loose_lists {
                    count_lazy(&mut counted);
                }
                // One line an item starts at, as `list_items` cuts them.
                let mut markers = counted
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .enumerate()
                    .filter(|&(i, l)| i == 0 || is_list_item_line(l))
                    .map(|(_, l)| ordered_marker(l).map(str::to_string));
                let items = list_items(b.content.lines())
                    .into_iter()
                    .map(|(level, lines)| ListItem {
                        number: None,
                        level,
                        text: lines
                            .into_iter()
                            .map(strip_inline)
                            .collect::<Vec<_>>()
                            .join(" "),
                        marker: markers.next().flatten(),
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
                        before: 0,
                        cells: split_cells(l)
                            .into_iter()
                            .map(|c| Cell {
                                hidden: false,
                                text: strip_inline(c),
                                kind: None,
                                colspan: 1,
                                rowspan: 1,
                                value: None,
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
