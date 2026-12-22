//! A Markdown structured document -> the body every mode and the markdown
//! read: each block's `source` as written, in order; a block without one
//! (added or edited) is rendered from its fields, set off by a blank line.

use super::origins::{Assembled, Origin};
use crate::document::Block;

pub(crate) fn body(blocks: &[Block]) -> String {
    body_with_origins(blocks).0
}

/// [`body`], and where in it each block's text sits.
pub(crate) fn body_with_origins(blocks: &[Block]) -> (String, Vec<Origin>) {
    let mut out = Assembled::default();
    let mut after_rendered = false;
    for b in blocks {
        let (piece, rendered) = match &b.common().source {
            Some(s) => (s.clone(), false),
            None => (render(b), true),
        };
        if piece.is_empty() {
            continue;
        }
        if (rendered || after_rendered) && !out.text.is_empty() {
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

/// A block as Markdown, from its fields.
pub(crate) fn render(b: &Block) -> String {
    match b {
        Block::Heading { level, text, .. } => {
            format!("{} {text}", "#".repeat((*level).clamp(1, 6) as usize))
        }
        Block::Paragraph { text, .. } => text.clone(),
        Block::Code { language, text, .. } => {
            format!("```{}\n{text}\n```", language.as_deref().unwrap_or(""))
        }
        Block::List { ordered, items, .. } => items
            .iter()
            .enumerate()
            .map(|(i, it)| {
                format!(
                    "{}{} {}",
                    "  ".repeat(it.level as usize),
                    if *ordered {
                        format!("{}.", i + 1)
                    } else {
                        "-".into()
                    },
                    it.text
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Block::Table { rows, .. } => {
            let line = |cells: Vec<&str>| format!("| {} |", cells.join(" | "));
            let mut out: Vec<String> = Vec::new();
            for (i, r) in rows.iter().enumerate() {
                out.push(line(r.cells.iter().map(|c| c.text.as_str()).collect()));
                if i == 0 {
                    out.push(line(r.cells.iter().map(|_| "---").collect()));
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
            .map(render)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Block::PageBreak { .. } | Block::SectionBreak { .. } => String::new(),
    }
}
