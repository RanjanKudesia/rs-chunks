//! Page numbers for a document saved without its layout.
//!
//! With no `<w:lastRenderedPageBreak/>` the file does not say where its pages
//! are, so every mode and the JSON use one estimate: a page ends at a page or
//! section break, or after `paragraphs_per_page` paragraphs and tables.

use super::block_model::{DocxBlock, DocxBlockKind, PageBreakSignal, MIN_PARAGRAPH_CHARS};
use super::images_rels::image_placeholder;
use super::xml_text::collapse_whitespace;
use crate::document::Pagination;

/// The estimate's page size where the caller has no say: every mode but
/// `page_aware`, and the JSON.
const PARAGRAPHS_PER_PAGE: usize = 15;

/// Whether `page_aware` counts this block as a paragraph.
fn counts(b: &DocxBlock) -> bool {
    let text = collapse_whitespace(&b.text);
    let len = match b.kind {
        DocxBlockKind::Table => text.trim().len(),
        DocxBlockKind::Paragraph if text.is_empty() && b.has_drawing => {
            image_placeholder(b.image_alt.as_deref()).len()
        }
        DocxBlockKind::Paragraph => text.len(),
    };
    len >= MIN_PARAGRAPH_CHARS
}

/// Put every block on its estimated page. Returns what ended each page but an
/// unfinished last one, `None` for the paragraph count.
pub(super) fn estimate(blocks: &mut [DocxBlock], per_page: usize) -> Vec<PageBreakSignal> {
    let mut ends = Vec::new();
    let mut on_page = 0;
    // What ended the last counted paragraph: a break in a paragraph too short
    // to count belongs to it.
    let mut last: Option<PageBreakSignal> = None;
    for b in blocks {
        b.page = Some(ends.len() as u32 + 1);
        let signal = match b.kind {
            DocxBlockKind::Table => PageBreakSignal::None,
            _ if b.page_break => PageBreakSignal::Explicit,
            _ if b.section_break => PageBreakSignal::Section,
            _ if b.rendered_page_break => PageBreakSignal::Rendered,
            _ => PageBreakSignal::None,
        };
        if counts(b) {
            on_page += 1;
            last = Some(signal);
            if signal != PageBreakSignal::None || on_page >= per_page {
                ends.push(signal);
                on_page = 0;
            }
        } else if signal != PageBreakSignal::None && last == Some(PageBreakSignal::None) {
            last = Some(signal);
            if on_page > 0 {
                ends.push(signal);
                on_page = 0;
            } else if let Some(end) = ends.last_mut() {
                *end = signal;
            }
        }
    }
    ends
}

/// The `page_break_type` of a page of an estimated document.
pub(super) fn end_of(ends: &[PageBreakSignal], page: usize) -> PageBreakSignal {
    page.checked_sub(1)
        .and_then(|i| ends.get(i))
        .copied()
        .unwrap_or(PageBreakSignal::None)
}

/// Keep a saved layout's pages; otherwise estimate them, and say so.
pub(super) fn apply(
    blocks: &mut [DocxBlock],
    pagination: Option<Pagination>,
) -> (Pagination, Option<Vec<PageBreakSignal>>) {
    if let Some(p) = pagination.as_ref().filter(|p| p.basis == "layout") {
        return (p.clone(), None);
    }
    let ends = estimate(blocks, PARAGRAPHS_PER_PAGE);
    let pages = blocks.iter().filter_map(|b| b.page).max().unwrap_or(1);
    let pagination = Pagination {
        basis: "estimated".into(),
        pages,
        estimated: true,
    };
    (pagination, Some(ends))
}
