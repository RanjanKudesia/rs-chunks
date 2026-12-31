//! PDF -> the structured document (`crate::document`).
//!
//! Built from the reader's own blocks (`parse::Reader::next_page_items`), the
//! same input the markdown is rendered from — never from that markdown.
//! Heading levels are ranked across the whole document (`Headings::Ranked`),
//! as `get_markdown` and every mode but `default` rank them.
//!
//! Spans are kept exactly as the parser produced them, not merged: the
//! markdown wraps a bold *span* only when it has three or more letters, so
//! merging two short bold spans would change what `lower` renders.

use crate::document::{
    Block, Cell, Common, Document, ListItem, Location, Pagination, Row, Span, SCHEMA,
};

use super::blocks::Block as PdfBlock;
use super::lines::Span as PdfSpan;
use super::markdown::{self, Item};
use super::parse::{Headings, Reader};

pub(crate) fn document_from_bytes(bytes: &[u8]) -> Result<Document, String> {
    let mut reader = Reader::open(bytes, Headings::Ranked)?;
    let total_pages = reader.total_pages();
    let metadata = super::properties::read(reader.document());
    let mut b = Builder::default();
    let mut rendered = false;
    while let Some((page, items)) = reader.next_page_items() {
        rendered |= !markdown::page(&items, false).trim().is_empty();
        for item in items {
            b.item(item, page as u32);
        }
    }
    // As `get_markdown`: a PDF whose pages render no text is an error, with
    // the same diagnosis, never an empty document.
    if !reader.has_text() || !rendered {
        let problem = super::diagnose(
            total_pages,
            reader.is_encrypted(),
            &reader.take_skipped(),
            reader.drawn(),
        );
        if let Some(problem) = problem {
            return Err(match problem {
                crate::error::ChunkError::Parse(m) => m,
                other => other.to_string(),
            });
        }
    }
    Ok(Document {
        schema: SCHEMA.into(),
        format: "pdf".into(),
        metadata,
        pagination: Some(Pagination {
            basis: "physical".into(),
            pages: total_pages as u32,
            estimated: false,
        }),
        blocks: b.out,
        annotations: Default::default(),
    })
}

/// Which id each item of the reader's pages gets. The document is built with
/// it, and `get_chunks` asks it alone, for the ids without the blocks.
#[derive(Default)]
pub(crate) struct Numbering {
    next: usize,
    /// The list being continued: its page, whether it is ordered, its id.
    list: Option<(u32, bool, usize)>,
    /// The pages of the blocks and images placed so far.
    pub pages: super::Pages,
}

/// An item's place in the document: the top-level block it is or goes into,
/// and for a list item its own id (`first`: it opens the list).
pub(crate) struct Place {
    pub id: usize,
    item: Option<(usize, bool)>,
}

impl Numbering {
    /// `None` for an item that shows nothing.
    pub(crate) fn place(&mut self, item: &Item, page: u32) -> Option<Place> {
        let blank = |spans: &[PdfSpan]| spans.iter().all(|s| s.text.trim().is_empty());
        let shows = match item {
            Item::Block(
                PdfBlock::Heading { spans, .. }
                | PdfBlock::Paragraph { spans }
                | PdfBlock::ListItem { spans, .. },
            ) => !blank(spans),
            Item::Block(PdfBlock::Table { rows }) => !markdown::table(rows).is_empty(),
            Item::Image(_) => true,
            Item::Text(_) => false,
        };
        if !shows {
            return None;
        }
        if let Item::Image(name) = item {
            crate::shared::widen(&mut self.pages.images, name.clone(), page);
        }
        let mut take = || {
            self.next += 1;
            self.next - 1
        };
        if let Item::Block(PdfBlock::ListItem { marker, .. }) = item {
            let ordered = marker != "-";
            let open = self.list.filter(|&(p, o, _)| (p, o) == (page, ordered));
            let id = open.map_or_else(&mut take, |(_, _, id)| id);
            let own = take();
            self.list = Some((page, ordered, id));
            crate::shared::widen(&mut self.pages.blocks, id, page);
            return Some(Place {
                id,
                item: Some((own, open.is_none())),
            });
        }
        self.list = None;
        let id = take();
        crate::shared::widen(&mut self.pages.blocks, id, page);
        Some(Place { id, item: None })
    }
}

#[derive(Default)]
struct Builder {
    out: Vec<Block>,
    ids: Numbering,
    /// Open headings, outermost first: (level, id).
    outline: Vec<(u8, usize)>,
}

fn span(s: &PdfSpan) -> Span {
    Span {
        text: s.text.clone(),
        bold: s.bold,
        italic: s.italic,
        link: s.link.as_deref().map(str::to_string),
        ..Span::default()
    }
}

/// Text (the spans' plain concatenation, edges trimmed) and the spans, kept
/// only when one carries formatting or a link.
fn text_and_spans(spans: &[PdfSpan]) -> (String, Vec<Span>) {
    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
    let spans: Vec<Span> = spans.iter().map(span).collect();
    let keep = spans.iter().any(|s| !s.is_plain());
    (
        text.trim().to_string(),
        if keep { spans } else { Vec::new() },
    )
}

impl Builder {
    fn common(&self, id: usize, page: u32) -> Common {
        Common {
            id,
            heading_path: self.outline.iter().map(|&(_, id)| id).collect(),
            location: Location {
                page: Some(page),
                ..Location::default()
            },
            ..Common::default()
        }
    }

    fn item(&mut self, item: Item, page: u32) {
        let Some(at) = self.ids.place(&item, page) else {
            return;
        };
        match item {
            Item::Block(PdfBlock::Heading { level, spans }) => {
                let (text, spans) = text_and_spans(&spans);
                while self.outline.last().is_some_and(|&(l, _)| l >= level) {
                    self.outline.pop();
                }
                let common = self.common(at.id, page);
                self.outline.push((level, at.id));
                self.out.push(Block::Heading {
                    common,
                    level: level as u32,
                    text,
                    spans,
                    numbering: None,
                });
            }
            Item::Block(PdfBlock::Paragraph { spans }) => {
                let (text, spans) = text_and_spans(&spans);
                self.out.push(Block::Paragraph {
                    common: self.common(at.id, page),
                    text,
                    spans,
                });
            }
            Item::Block(PdfBlock::ListItem { marker, spans }) => {
                let Some((own, first)) = at.item else { return };
                let (text, spans) = text_and_spans(&spans);
                if first {
                    self.out.push(Block::List {
                        common: self.common(at.id, page),
                        ordered: marker != "-",
                        items: Vec::new(),
                    });
                }
                let common = self.common(own, page);
                if let Some(Block::List { items, .. }) = self.out.last_mut() {
                    items.push(ListItem {
                        number: None,
                        level: 0,
                        text,
                        marker: Some(marker),
                        spans,
                        common,
                    });
                }
            }
            Item::Block(PdfBlock::Table { rows }) => {
                let common = self.common(at.id, page);
                // A byline laid out as columns is not a table (author_block):
                // say what it is — one line per author.
                if let Some(lines) = super::author_block::byline(&markdown::table(&rows)) {
                    self.out.push(Block::Paragraph {
                        common,
                        text: lines.join("\n"),
                        spans: Vec::new(),
                    });
                    return;
                }
                let rows = rows
                    .into_iter()
                    .map(|r| Row {
                        before: 0,
                        cells: r
                            .into_iter()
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
                    .collect();
                self.out.push(Block::Table { common, rows });
            }
            Item::Image(name) => {
                let common = self.common(at.id, page);
                self.out.push(Block::Image {
                    common,
                    alt: None,
                    name: Some(name),
                });
            }
            Item::Text(_) => {}
        }
    }
}
