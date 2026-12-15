//! A Markdown structured document -> the body every mode and the markdown
//! read: each block's `source` as written, in order; a block without one
//! (added or edited) is rendered from its fields, set off by a blank line.

use crate::document::Block;

pub(crate) fn body(blocks: &[Block]) -> String {
    let mut out = String::new();
    let mut after_rendered = false;
    for b in blocks {
        let (piece, rendered) = match &b.common().source {
            Some(s) => (s.clone(), false),
            None => (render(b), true),
        };
        if piece.is_empty() {
            continue;
        }
        if (rendered || after_rendered) && !out.is_empty() {
            while !out.ends_with("\n\n") {
                out.push('\n');
            }
        }
        out.push_str(&piece);
        if rendered {
            out.push('\n');
        }
        after_rendered = rendered;
    }
    out
}

/// A block as Markdown, from its fields.
pub(crate) fn render(b: &Block) -> String {
    match b {
        Block::Heading { level, text, .. } => format!("{} {text}", "#".repeat((*level).clamp(1, 6) as usize)),
        Block::Paragraph { text, .. } => text.clone(),
        Block::Code { language, text, .. } => format!("```{}\n{text}\n```", language.as_deref().unwrap_or("")),
        Block::List { ordered, items, .. } => items
            .iter()
            .enumerate()
            .map(|(i, it)| format!("{}{} {}", "  ".repeat(it.level as usize), if *ordered { format!("{}.", i + 1) } else { "-".into() }, it.text))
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
        Block::Image { alt, name, .. } => format!("![{}]({})", alt.as_deref().unwrap_or(""), name.as_deref().unwrap_or("")),
        Block::TextBox { blocks, .. } | Block::Drawing { blocks, .. } => blocks.iter().map(render).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"),
        Block::PageBreak { .. } | Block::SectionBreak { .. } => String::new(),
    }
}
