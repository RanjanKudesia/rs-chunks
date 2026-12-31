//! HTML -> the structured document (`crate::document`), from the same blocks
//! every mode and the markdown read (`blocks_of`). EPUB reuses [`Builder`],
//! one chapter at a time.
//!
//! The block model is the parser's: a list's items and a table's rows are
//! the lines of its content, a row's cells split on `" | "`. Splitting on the
//! parser's own separators and joining on them again is lossless, which is
//! what `lower` relies on.

use crate::document::{Block, Cell, Common, Document, ListItem, Location, Metadata, Row, SCHEMA};

use super::common::{
    collapse_whitespace, decode_html_entities, list_item, HtmlBlock, HtmlBlockType, HtmlImage,
};

#[derive(Default)]
pub(crate) struct Builder {
    pub out: Vec<Block>,
    next: usize,
    /// Open headings, outermost first: (level, id).
    outline: Vec<(u32, usize)>,
    /// The region of the block being built.
    region: Option<&'static str>,
}

impl Builder {
    fn common(&mut self, chapter: Option<u32>) -> Common {
        let id = self.next;
        self.next += 1;
        Common {
            id,
            heading_path: self.outline.iter().map(|&(_, id)| id).collect(),
            region: self.region.map(str::to_string),
            location: Location {
                chapter,
                ..Location::default()
            },
            ..Common::default()
        }
    }

    fn image(&mut self, image: &HtmlImage, chapter: Option<u32>) -> Block {
        Block::Image {
            common: self.common(chapter),
            alt: image.alt.clone(),
            name: image.name.clone(),
        }
    }

    /// One document's blocks; a chapter starts its own outline.
    pub fn push(&mut self, blocks: &[HtmlBlock], chapter: Option<u32>) {
        self.outline.clear();
        for b in blocks {
            self.region = b.region;
            match b.block_type {
                HtmlBlockType::Heading => {
                    let level = b.heading_level as u32;
                    while self.outline.last().is_some_and(|&(l, _)| l >= level) {
                        self.outline.pop();
                    }
                    let common = self.common(chapter);
                    self.outline.push((level, common.id));
                    self.out.push(Block::Heading {
                        common,
                        level,
                        text: b.content.clone(),
                        spans: Vec::new(),
                        numbering: None,
                    });
                }
                HtmlBlockType::Paragraph => {
                    let common = self.common(chapter);
                    self.out.push(Block::Paragraph {
                        common,
                        text: b.content.clone(),
                        spans: Vec::new(),
                    });
                }
                HtmlBlockType::Code => {
                    let common = self.common(chapter);
                    self.out.push(Block::Code {
                        common,
                        language: None,
                        text: b.content.clone(),
                    });
                }
                HtmlBlockType::List => {
                    let common = self.common(chapter);
                    let items = b
                        .content
                        .split('\n')
                        .map(list_item)
                        .enumerate()
                        .map(|(i, (level, t))| ListItem {
                            number: None,
                            level: level as u32,
                            text: t.to_string(),
                            marker: b.markers.get(i).cloned().flatten(),
                            spans: Vec::new(),
                            // The list says where its items are.
                            common: Common {
                                region: None,
                                ..self.common(chapter)
                            },
                        })
                        .collect();
                    self.out.push(Block::List {
                        common,
                        ordered: b.is_ordered,
                        items,
                    });
                }
                HtmlBlockType::Table => {
                    let common = self.common(chapter);
                    let mut rows: Vec<Row> = b
                        .content
                        .split('\n')
                        .map(|r| Row {
                            before: 0,
                            cells: r
                                .split(" | ")
                                .map(|t| Cell {
                                    hidden: false,
                                    text: t.to_string(),
                                    kind: None,
                                    colspan: 1,
                                    rowspan: 1,
                                    value: None,
                                    blocks: Vec::new(),
                                })
                                .collect(),
                            header: false,
                        })
                        .collect();
                    for image in &b.images {
                        let block = self.image(image, chapter);
                        if let Some(cell) = image
                            .cell
                            .and_then(|(r, c)| rows.get_mut(r)?.cells.get_mut(c))
                        {
                            cell.blocks.push(block);
                        }
                    }
                    self.out.push(Block::Table { common, rows });
                }
                HtmlBlockType::Image => {
                    for image in &b.images {
                        let block = self.image(image, chapter);
                        self.out.push(block);
                    }
                }
            }
        }
    }
}

pub(crate) fn document_from_bytes(bytes: &[u8]) -> Document {
    let mut b = Builder::default();
    b.push(&super::blocks_of(bytes), None);
    Document {
        schema: SCHEMA.into(),
        format: "html".into(),
        metadata: head_metadata(&super::encoding::decode_html(bytes)),
        pagination: None,
        blocks: b.out,
        annotations: Default::default(),
    }
}

/// `<title>`, `<html lang>`, and `<meta name="author|description|keywords">`.
fn head_metadata(text: &str) -> Metadata {
    // ASCII lowercasing keeps every byte offset, so positions found in
    // `lower` index `text` too.
    let lower = text.to_ascii_lowercase();
    let head = &lower[..lower.find("<body").unwrap_or(lower.len())];
    let clean =
        |s: &str| Some(collapse_whitespace(&decode_html_entities(s))).filter(|s| !s.is_empty());
    let tag_at = |at: usize| &lower[at..lower[at..].find('>').map_or(lower.len(), |e| at + e)];
    let mut m = Metadata::default();
    if let Some(at) = head.find("<title") {
        if let (Some(gt), Some(end)) = (lower[at..].find('>'), lower[at..].find("</title")) {
            if gt < end {
                m.title = clean(&text[at + gt + 1..at + end]);
            }
        }
    }
    if let Some(at) = lower.find("<html") {
        m.language = attr(text, at, tag_at(at), "lang").and_then(|v| clean(&v));
    }
    for (at, _) in head.match_indices("<meta") {
        let tag = tag_at(at);
        let (Some(name), Some(content)) =
            (attr(text, at, tag, "name"), attr(text, at, tag, "content"))
        else {
            continue;
        };
        let Some(content) = clean(&content) else {
            continue;
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "author" => m.author = Some(content),
            "description" => m.description = Some(content),
            "keywords" => m.keywords = crate::formats::opc_props::split_keywords(&content),
            _ => {}
        }
    }
    m
}

/// The value of attribute `name` in the tag starting at `at` (`tag` is that
/// tag, lowercased), quoted or bare, from the original text.
pub(super) fn attr(text: &str, at: usize, tag: &str, name: &str) -> Option<String> {
    let mut from = 0;
    while let Some(i) = tag[from..].find(name) {
        let i = from + i;
        from = i + name.len();
        let before_ok = tag[..i].ends_with(|c: char| c.is_ascii_whitespace());
        let rest = tag[i + name.len()..].trim_start();
        if !before_ok || !rest.starts_with('=') {
            continue;
        }
        let value_at = tag.len() - rest[1..].trim_start().len();
        let raw = &text[at + value_at..at + tag.len()];
        return Some(match raw.chars().next() {
            Some(q @ ('"' | '\'')) => raw[1..].split(q).next().unwrap_or("").to_string(),
            _ => raw
                .split(|c: char| c.is_ascii_whitespace() || c == '>')
                .next()
                .unwrap_or("")
                .to_string(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn head_metadata_reads_title_lang_and_meta() {
        let html = r#"<!DOCTYPE html><HTML Lang="en-GB"><head><title> A &amp; B </title>
            <meta name="author" content="Ada Lovelace"><meta content='x, y' name=keywords>
            <meta name="description" content="About &quot;it&quot;"></head><body><meta name="author" content="no"></body>"#;
        let m = super::head_metadata(html);
        assert_eq!(m.title.as_deref(), Some("A & B"));
        assert_eq!(m.language.as_deref(), Some("en-GB"));
        assert_eq!(m.author.as_deref(), Some("Ada Lovelace"));
        assert_eq!(m.keywords, ["x", "y"]);
        assert_eq!(m.description.as_deref(), Some("About \"it\""));
    }
}
