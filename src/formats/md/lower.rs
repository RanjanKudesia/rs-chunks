//! A Markdown structured document -> the body every mode and the markdown
//! read: each block's `source` as written, in order; a block without one
//! (added or edited) is rendered from its fields, set off by a blank line.

use super::common::fenced;
use super::inline::{escape_block_start, literal};
use super::origins::{Assembled, Origin};
use crate::document::Block;
use crate::formats::docx::lower_table::merged_rows;
use crate::list_number::multilevel;

pub(crate) fn body(blocks: &[Block]) -> String {
    assemble(blocks, false).0
}

/// The body as chunks are cut from it, and where in it each block's text sits.
pub(crate) fn body_with_origins(blocks: &[Block]) -> (String, Vec<Origin>) {
    assemble(blocks, true)
}

fn assemble(blocks: &[Block], chunks: bool) -> (String, Vec<Origin>) {
    let mut out = Assembled::default();
    let mut after_rendered = false;
    // The id the block after this one has in the file: anything else was moved
    // next to it by an edit, and must not run on from its last line.
    let mut follows = None;
    for b in blocks {
        let (piece, rendered) = match &b.common().source {
            Some(s) => (s.clone(), false),
            None => (render_as(b, chunks), true),
        };
        if piece.is_empty() {
            continue;
        }
        let moved = follows.is_some_and(|id| id != b.common().id);
        follows = Some(b.common().id.saturating_add(match b {
            Block::List { items, .. } => items.len() + 1,
            _ => 1,
        }));
        if (rendered || after_rendered || moved) && !out.text.is_empty() {
            while !out.text.ends_with("\n\n") {
                out.text.push('\n');
            }
        }
        out.push(&piece, [b.common().id]);
        if rendered {
            out.text.push('\n');
        }
        after_rendered = rendered;
    }
    (out.text, out.origins)
}

/// A block as Markdown, from its fields: plain text, so anything in it that
/// would read as markup is escaped.
pub(crate) fn render(b: &Block) -> String {
    render_as(b, false)
}

/// `chunks`: chunk text invents no number, so an ordered item with no marker
/// has none there, and a marker keeps its `)`.
fn render_as(b: &Block, chunks: bool) -> String {
    match b {
        Block::Heading {
            level,
            text,
            numbering,
            ..
        } => {
            let number = numbering.as_deref().map(literal);
            format!(
                "{} {}",
                "#".repeat((*level).clamp(1, 6) as usize),
                crate::list_number::line(number.as_deref(), &literal(text))
            )
        }
        Block::Paragraph { text, .. } => escape_block_start(&literal(text)).into_owned(),
        Block::Code { language, text, .. } => fenced(language.as_deref().unwrap_or(""), text),
        Block::List { ordered, items, .. } => {
            let mut list = super::list::MdList::default();
            let mut out = String::new();
            let numbered = items.iter().any(|it| it.marker.is_some());
            let mut values = super::list::MarkerValues::default();
            for it in items {
                let text = escape_block_start(&literal(&it.text)).into_owned();
                let mut lines = text.lines();
                let first = lines.next().unwrap_or("");
                let level = it.level.min(u8::MAX.into()) as u8;
                let marker = it.marker.as_deref();
                let number = values
                    .of(level, marker, it.number)
                    .filter(super::list::writable);
                // Without any marker (an older document) the list's own flag
                // decides, in Markdown only.
                let ordered = if numbered || chunks {
                    number.is_some()
                } else {
                    *ordered
                };
                let mut line = list.line(0, level, ordered, number, marker, first);
                if chunks
                    && number.is_some()
                    && marker.is_some_and(|m| m.ends_with(')') && !multilevel(m))
                {
                    line = line.replacen(". ", ") ", 1);
                }
                out.push_str(&line);
                for more in lines {
                    out.push_str(&list.continuation(more));
                }
            }
            out.trim_end().to_string()
        }
        Block::Table { rows, .. } => {
            // A merged cell is written in every place it covers.
            let merged = rows
                .iter()
                .flat_map(|r| &r.cells)
                .any(|c| c.colspan > 1 || c.rowspan > 1);
            let grid = merged.then(|| merged_rows(rows));
            let line = |cells: Vec<String>| format!("| {} |", cells.join(" | "));
            let mut out: Vec<String> = Vec::new();
            let texts: Vec<Vec<&str>> = match &grid {
                Some(g) => g
                    .iter()
                    .map(|r| r.iter().map(String::as_str).collect())
                    .collect(),
                None => rows
                    .iter()
                    .map(|r| r.cells.iter().map(|c| c.text.as_str()).collect())
                    .collect(),
            };
            for (i, r) in texts.iter().enumerate() {
                out.push(line(
                    r.iter().map(|c| literal(c).replace('|', "\\|")).collect(),
                ));
                if i == 0 {
                    out.push(line(r.iter().map(|_| "---".to_string()).collect()));
                }
            }
            out.join("\n")
        }
        Block::Image { alt, name, .. } => format!(
            "![{}]({})",
            alt.as_deref().unwrap_or(""),
            name.as_deref().unwrap_or("")
        ),
        Block::TextBox { blocks, .. } | Block::Drawing { blocks, .. } => blocks
            .iter()
            .map(|b| render_as(b, chunks))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Block::PageBreak { .. } | Block::SectionBreak { .. } => String::new(),
    }
}
