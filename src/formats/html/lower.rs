//! Document blocks -> the parser's [`HtmlBlock`]s, the inverse of
//! `json::Builder` (list items and table rows joined on `"\n"`, cells on
//! `" | "`). Shared with EPUB, one chapter at a time.

use crate::document::Block;

use super::common::{HtmlBlock, HtmlBlockType, MAX_LIST_LEVEL, REGIONS};

pub(crate) fn html_blocks<'a>(blocks: impl IntoIterator<Item = &'a Block>) -> Vec<HtmlBlock> {
    let block = |block_type, content: String, heading_level: u8, is_ordered| HtmlBlock {
        block_type,
        content,
        heading_level,
        is_ordered,
        markers: Vec::new(),
        id: 0,
        images: Vec::new(),
        region: None,
    };
    blocks
        .into_iter()
        .filter_map(|b| {
            let region = b.common().region.as_deref();
            Some((
                b.common().id,
                REGIONS.iter().find(|&&r| region == Some(r)).copied(),
                match b {
                    Block::Heading { level, text, .. } => Some(block(
                        HtmlBlockType::Heading,
                        text.clone(),
                        (*level).min(u8::MAX as u32) as u8,
                        false,
                    )),
                    Block::Paragraph { text, .. } => {
                        Some(block(HtmlBlockType::Paragraph, text.clone(), 0, false))
                    }
                    Block::Code { text, .. } => {
                        Some(block(HtmlBlockType::Code, text.clone(), 0, false))
                    }
                    Block::List { ordered, items, .. } => Some(HtmlBlock {
                        // One for each line: an edited item may hold several.
                        markers: items
                            .iter()
                            .flat_map(|i| {
                                let more = i.text.matches('\n').count();
                                std::iter::once(i.marker.clone())
                                    .chain(std::iter::repeat_n(None, more))
                            })
                            .collect(),
                        ..block(
                            HtmlBlockType::List,
                            items
                                .iter()
                                .map(|i| {
                                    format!(
                                        "{}{}",
                                        "  ".repeat((i.level as usize).min(MAX_LIST_LEVEL)),
                                        i.text
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("\n"),
                            0,
                            *ordered,
                        )
                    }),
                    Block::Table { rows, .. } => Some(block(
                        HtmlBlockType::Table,
                        rows.iter()
                            .map(|r| {
                                r.cells
                                    .iter()
                                    .map(|c| c.text.as_str())
                                    .collect::<Vec<_>>()
                                    .join(" | ")
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                        0,
                        false,
                    )),
                    // ponytail: kinds an HTML document never holds are skipped.
                    _ => None,
                }?,
            ))
        })
        // The reader makes no empty block; an edit may have emptied one.
        .filter(|(_, _, b)| !b.content.trim().is_empty())
        .map(|(id, region, b)| HtmlBlock { id, region, ..b })
        .collect()
}
