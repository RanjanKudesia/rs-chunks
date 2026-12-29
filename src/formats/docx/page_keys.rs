//! The pages of each chunk in the modes that do not cut at pages: the same
//! keys everywhere, `page_number` (where it starts), `page_start`/`page_end`
//! when it runs over, and `page_break_type` on an estimated document.
//!
//! The modes carry a block id beside every piece of text and do nothing with
//! it but hand it back. For their run each walker block gets an id of its own
//! (the items of a list share one in the document, and are not on one page);
//! afterwards the chunk's ids become the document's again.

use std::collections::HashMap;

use super::block_model::{DocxBlock, PageBreakSignal};
use super::page_aware::page_break_signal_str;
use super::page_estimate::end_of;
use crate::shared::{cover, widen, PageSpan};

pub(super) struct PageKeys {
    /// Per stand-in id: the document's block id.
    ids: Vec<usize>,
    pages: HashMap<usize, PageSpan>,
    ends: Option<Vec<PageBreakSignal>>,
}

/// Give every block (and picture) its stand-in id.
pub(super) fn number(blocks: &mut [DocxBlock], ends: Option<Vec<PageBreakSignal>>) -> PageKeys {
    let mut keys = PageKeys {
        ids: Vec::with_capacity(blocks.len()),
        pages: HashMap::new(),
        ends,
    };
    for b in blocks {
        let page = b.page;
        let mut stand_in = |id: &mut usize| {
            let at = keys.ids.len();
            keys.ids.push(*id);
            if let Some(page) = page {
                widen(&mut keys.pages, at, page);
            }
            *id = at;
        };
        stand_in(&mut b.json_id);
        b.image_ids.iter_mut().for_each(stand_in);
    }
    keys
}

impl PageKeys {
    pub(super) fn put(&self, chunks: &mut [crate::chunk::Chunk]) {
        for c in chunks {
            let Some(ids) = c.metadata["blocks"].as_array() else {
                continue;
            };
            let at = || ids.iter().filter_map(|id| Some(id.as_u64()? as usize));
            let span = cover(at().filter_map(|i| self.pages.get(&i).copied()));
            let ids = at().filter_map(|i| self.ids.get(i).copied()).collect();
            crate::shared::put_blocks(&mut c.metadata, ids);
            let Some((start, end)) = span else {
                continue;
            };
            c.metadata["page_number"] = start.into();
            if start < end {
                c.metadata["page_start"] = start.into();
                c.metadata["page_end"] = end.into();
            }
            if let Some(ends) = &self.ends {
                let ended = end_of(ends, start as usize);
                c.metadata["page_break_type"] = page_break_signal_str(ended).into();
            }
        }
    }
}
