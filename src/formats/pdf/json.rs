//! PDF -> the structured document (`crate::document`).
//!
//! Built from the reader's own blocks (`parse::Reader::next_page_items`), the
//! same input the markdown is rendered from — never from that markdown.
//! Heading levels are ranked across the whole document (`Headings::Ranked`),
//! as `get_markdown` and every mode but `default` rank them (TECH_DEBT G38).
//!
//! Spans are kept exactly as the parser produced them, not merged: the
//! markdown wraps a bold *span* only when it has three or more letters, so
//! merging two short bold spans would change what `lower` renders.

use crate::document::{Block, Cell, Common, Document, ListItem, Location, Pagination, Row, Span, SCHEMA};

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
        rendered |= !markdown::page(&items).trim().is_empty();
        for item in items {
            b.item(item, page as u32);
        }
    }
    // As `get_markdown`: a PDF whose pages render no text is an error, with
    // the same diagnosis, never an empty document.
    if !reader.has_text() || !rendered {
        return Err(match super::diagnose(total_pages, reader.is_encrypted(), &reader.take_skipped()) {
            crate::error::ChunkError::Parse(m) => m,
            other => other.to_string(),
        });
    }
    Ok(Document {
        schema: SCHEMA.into(),
        format: "pdf".into(),
        metadata,
        pagination: Some(Pagination { basis: "physical".into(), pages: total_pages as u32, estimated: false }),
        blocks: b.out,
        annotations: Default::default(),
    })
}

#[derive(Default)]
struct Builder {
    out: Vec<Block>,
    next: usize,
    /// Open headings, outermost first: (level, id).
    outline: Vec<(u8, usize)>,
}

fn span(s: &PdfSpan) -> Span {
    Span { text: s.text.clone(), bold: s.bold, italic: s.italic, link: s.link.as_deref().map(str::to_string), ..Span::default() }
}

/// Text (the spans' plain concatenation, edges trimmed) and the spans, kept
/// only when one carries formatting or a link.
fn text_and_spans(spans: &[PdfSpan]) -> (String, Vec<Span>) {
    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
    let spans: Vec<Span> = spans.iter().map(span).collect();
    let keep = spans.iter().any(|s| !s.is_plain());
    (text.trim().to_string(), if keep { spans } else { Vec::new() })
}

impl Builder {
    fn common(&mut self, page: u32) -> Common {
        let id = self.next;
        self.next += 1;
        Common {
            id,
            heading_path: self.outline.iter().map(|&(_, id)| id).collect(),
            location: Location { page: Some(page), ..Location::default() },
            ..Common::default()
        }
    }

    fn item(&mut self, item: Item, page: u32) {
        match item {
            Item::Block(PdfBlock::Heading { level, spans }) => {
                let (text, spans) = text_and_spans(&spans);
                if text.is_empty() {
                    return;
                }
                while self.outline.last().is_some_and(|&(l, _)| l >= level) {
                    self.outline.pop();
                }
                let common = self.common(page);
                self.outline.push((level, common.id));
                self.out.push(Block::Heading { common, level: level as u32, text, spans, numbering: None });
            }
            Item::Block(PdfBlock::Paragraph { spans }) => {
                let (text, spans) = text_and_spans(&spans);
                if !text.is_empty() {
                    let common = self.common(page);
                    self.out.push(Block::Paragraph { common, text, spans });
                }
            }
            Item::Block(PdfBlock::ListItem { marker, spans }) => {
                let (text, spans) = text_and_spans(&spans);
                if text.is_empty() {
                    return;
                }
                let ordered = marker != "-";
                let same_list = matches!(self.out.last(), Some(Block::List { common, ordered: o, .. })
                    if *o == ordered && common.location.page == Some(page));
                if !same_list {
                    let common = self.common(page);
                    self.out.push(Block::List { common, ordered, items: Vec::new() });
                }
                let common = self.common(page);
                if let Some(Block::List { items, .. }) = self.out.last_mut() {
                    items.push(ListItem { level: 0, text, marker: Some(marker), spans, common });
                }
            }
            Item::Block(PdfBlock::Table { rows }) => {
                // A byline laid out as columns is not a table (author_block):
                // say what it is — one line per author.
                if let Some(lines) = super::author_block::byline(&markdown::table(&rows)) {
                    let common = self.common(page);
                    self.out.push(Block::Paragraph { common, text: lines.join("\n"), spans: Vec::new() });
                    return;
                }
                if markdown::table(&rows).is_empty() {
                    return;
                }
                let common = self.common(page);
                let rows = rows
                    .into_iter()
                    .map(|r| Row {
                        cells: r
                            .into_iter()
                            .map(|c| Cell { text: c.trim().to_string(), kind: None, spans: Vec::new(), colspan: 1, rowspan: 1, blocks: Vec::new() })
                            .collect(),
                        header: false,
                    })
                    .collect();
                self.out.push(Block::Table { common, rows });
            }
            Item::Image(name) => {
                let common = self.common(page);
                self.out.push(Block::Image { common, alt: None, name: Some(name) });
            }
            Item::Text(_) => {}
        }
    }
}
