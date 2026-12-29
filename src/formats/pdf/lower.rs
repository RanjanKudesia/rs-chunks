//! A PDF JSON document -> the markdown-pipeline input (`pipeline::Loaded`),
//! rendered by the same page renderer as the file path, so chunks and
//! markdown from the JSON equal the file's (`tests/json_invariant.rs`).

use std::rc::Rc;

use crate::document::{Block, Document, Span};
use crate::formats::md::origins::{Assembled, BlockIds};
use crate::formats::pipeline::Loaded;

use super::blocks::Block as PdfBlock;
use super::lines::Span as PdfSpan;
use super::markdown::{self, Item};

fn spans(text: &str, spans: &[Span]) -> Vec<PdfSpan> {
    if spans.is_empty() {
        return vec![PdfSpan {
            text: text.to_string(),
            bold: false,
            italic: false,
            link: None,
        }];
    }
    spans
        .iter()
        .map(|s| PdfSpan {
            text: s.text.clone(),
            bold: s.bold,
            italic: s.italic,
            link: s.link.as_deref().map(Rc::from),
        })
        .collect()
}

/// `top`: the id of the top-level block `b` is, or is inside.
fn item(b: &Block, top: usize, items: &mut Vec<(Option<u32>, usize, Item)>) {
    let mut out = Items { top, items };
    let page = |c: &crate::document::Common| c.location.page;
    match b {
        Block::Heading {
            common,
            level,
            text,
            spans: s,
            ..
        } => out.push((
            page(common),
            Item::Block(PdfBlock::Heading {
                level: (*level).min(u8::MAX as u32) as u8,
                spans: spans(text, s),
            }),
        )),
        // A byline is held one line per author; written back as-is.
        Block::Paragraph {
            common,
            text,
            spans: s,
        } if s.is_empty() && text.contains('\n') => {
            out.push((page(common), Item::Text(text.clone())))
        }
        Block::Paragraph {
            common,
            text,
            spans: s,
        } => out.push((
            page(common),
            Item::Block(PdfBlock::Paragraph {
                spans: spans(text, s),
            }),
        )),
        Block::Code { common, text, .. } => out.push((
            page(common),
            Item::Block(PdfBlock::Paragraph {
                spans: spans(text, &[]),
            }),
        )),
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
            Item::Block(PdfBlock::Table {
                rows: rows
                    .iter()
                    .map(|r| r.cells.iter().map(|c| c.text.clone()).collect())
                    .collect(),
            }),
        )),
        Block::Image {
            common,
            name: Some(name),
            ..
        } => out.push((page(common), Item::Image(name.clone()))),
        Block::TextBox { blocks, .. } => blocks.iter().for_each(|b| item(b, top, out.items)),
        // Nothing a PDF page renders: an image with no name, breaks, drawings.
        _ => {}
    }
}

struct Items<'a> {
    top: usize,
    items: &'a mut Vec<(Option<u32>, usize, Item)>,
}

impl Items<'_> {
    fn push(&mut self, (page, item): (Option<u32>, Item)) {
        self.items.push((page, self.top, item));
    }
}

/// The pages of each top-level block and each image, from `location.page`. A
/// block holding others on several pages spans them all.
pub(crate) fn pages(doc: &Document) -> super::Pages {
    let mut pages = super::Pages::default();
    for b in &doc.blocks {
        let mut items = Vec::new();
        item(b, b.common().id, &mut items);
        for (page, id, it) in items {
            let Some(page) = page.or(b.common().location.page) else {
                continue;
            };
            crate::shared::widen(&mut pages.blocks, id, page);
            if let Item::Image(name) = it {
                crate::shared::widen(&mut pages.images, name, page);
            }
        }
    }
    pages
}

/// `chunk`: for the chunker rather than `get_markdown` (`markdown::part`).
pub(crate) fn loaded(doc: &Document, chunk: bool) -> Loaded {
    let mut items = Vec::new();
    doc.blocks
        .iter()
        .for_each(|b| item(b, b.common().id, &mut items));
    // Pages in document order; a block without a page joins the page before.
    let mut pages: Vec<Vec<(String, Vec<usize>)>> = Vec::new();
    let mut current: Option<u32> = None;
    for (page, id, it) in items {
        if pages.is_empty() || page.is_some_and(|p| Some(p) != current) {
            pages.push(Vec::new());
            current = page.or(current);
        }
        pages
            .last_mut()
            .expect("pushed above")
            .push((markdown::part(&it, chunk), vec![id]));
    }
    let read = pages.len();
    let mut text = Assembled::default();
    for page in pages {
        markdown::add_page(&mut text, page);
    }
    let total = doc.pagination.as_ref().map_or(read, |p| p.pages as usize);
    super::pdf_loaded(text.text, Vec::new(), total, BlockIds::At(text.origins))
}
