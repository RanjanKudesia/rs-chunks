//! A PDF JSON document -> the markdown-pipeline input (`pipeline::Loaded`),
//! rendered by the same page renderer as the file path, so chunks and
//! markdown from the JSON equal the file's (`tests/json_invariant.rs`).

use std::rc::Rc;

use crate::document::{Block, Document, Span};
use crate::formats::pipeline::Loaded;

use super::blocks::Block as PdfBlock;
use super::lines::Span as PdfSpan;
use super::markdown::{self, Item, PAGE_SEPARATOR};

fn spans(text: &str, spans: &[Span]) -> Vec<PdfSpan> {
    if spans.is_empty() {
        return vec![PdfSpan { text: text.to_string(), bold: false, italic: false, link: None }];
    }
    spans
        .iter()
        .map(|s| PdfSpan { text: s.text.clone(), bold: s.bold, italic: s.italic, link: s.link.as_deref().map(Rc::from) })
        .collect()
}

fn item(b: &Block, out: &mut Vec<(Option<u32>, Item)>) {
    let page = |c: &crate::document::Common| c.location.page;
    match b {
        Block::Heading { common, level, text, spans: s, .. } => out.push((
            page(common),
            Item::Block(PdfBlock::Heading { level: (*level).min(u8::MAX as u32) as u8, spans: spans(text, s) }),
        )),
        // A byline is held one line per author; written back as-is.
        Block::Paragraph { common, text, spans: s } if s.is_empty() && text.contains('\n') => {
            out.push((page(common), Item::Text(text.clone())))
        }
        Block::Paragraph { common, text, spans: s } => {
            out.push((page(common), Item::Block(PdfBlock::Paragraph { spans: spans(text, s) })))
        }
        Block::Code { common, text, .. } => {
            out.push((page(common), Item::Block(PdfBlock::Paragraph { spans: spans(text, &[]) })))
        }
        Block::List { items, .. } => {
            for it in items {
                out.push((
                    it.common.location.page,
                    Item::Block(PdfBlock::ListItem {
                        marker: it.marker.clone().unwrap_or_else(|| "-".into()),
                        spans: spans(&it.text, &it.spans),
                    }),
                ));
            }
        }
        Block::Table { common, rows } => out.push((
            page(common),
            Item::Block(PdfBlock::Table { rows: rows.iter().map(|r| r.cells.iter().map(|c| c.text.clone()).collect()).collect() }),
        )),
        Block::Image { common, name: Some(name), .. } => out.push((page(common), Item::Image(name.clone()))),
        Block::TextBox { blocks, .. } => blocks.iter().for_each(|b| item(b, out)),
        // Nothing a PDF page renders: an image with no name, breaks, drawings.
        _ => {}
    }
}

pub(crate) fn loaded(doc: &Document) -> Loaded {
    let mut items = Vec::new();
    doc.blocks.iter().for_each(|b| item(b, &mut items));
    // Pages in document order; a block without a page joins the page before.
    let mut pages: Vec<Vec<Item>> = Vec::new();
    let mut current: Option<u32> = None;
    for (page, it) in items {
        if pages.is_empty() || page.is_some_and(|p| Some(p) != current) {
            pages.push(Vec::new());
            current = page.or(current);
        }
        pages.last_mut().expect("pushed above").push(it);
    }
    let markdown = pages
        .iter()
        .map(|p| markdown::page(p))
        .filter(|p| !p.trim().is_empty())
        .collect::<Vec<_>>()
        .join(PAGE_SEPARATOR);
    let total = doc.pagination.as_ref().map_or(pages.len(), |p| p.pages as usize);
    super::pdf_loaded(markdown, Vec::new(), total)
}
