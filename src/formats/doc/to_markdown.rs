use std::borrow::Cow;

use super::notes;
use super::tables::DocTable;
use super::text_extractor::{DocParagraph, ParagraphType, NOTES_LABEL};
use crate::formats::md::inline::{escape_block_start, literal};
use crate::formats::md::list::{writable, MarkerValues, MdList};
use crate::list_number::line;

/// Render a paragraph list to Markdown. Shared by `.doc` and `.ppt`, both of
/// which produce `Vec<DocParagraph>`.
pub(crate) fn render_paragraphs_markdown(paragraphs: Vec<DocParagraph>) -> String {
    let mut rendered: Vec<String> = Vec::new();
    let mut list = MdList::default();
    let mut values = MarkerValues::default();

    for p in paragraphs {
        if p.paragraph_type != ParagraphType::ListItem {
            list.clear();
        }
        if p.notes {
            let text = p.content.trim_start_matches(NOTES_LABEL);
            rendered.push(format!("> **Notes:** {}", text.replace('\n', " ")));
            continue;
        }
        if let Some(label) = notes::definition(&p.marks) {
            // Whatever the paragraph was taken for, it is the note's text.
            let text = escape_block_start(p.content.trim()).into_owned();
            let rest: Vec<_> = p.marks[1..].to_vec();
            rendered.push(format!("{label}{}", notes::insert(&text, &rest)));
            continue;
        }
        let marked = match (&p.table_rows, p.marks.is_empty()) {
            (_, true) => Cow::Borrowed(p.content.as_str()),
            (Some(rows), false) => {
                let mut rows = rows.clone();
                notes::insert_cells(&mut rows, &p.marks);
                DocTable { rows }.to_markdown().into()
            }
            (None, false) => notes::insert(&p.content, &p.marks).into(),
        };
        match p.paragraph_type {
            ParagraphType::PageBreak => rendered.push("\n\n---\n\n".to_string()),
            ParagraphType::Heading(level) => {
                let content = marked.trim();
                if content.is_empty() {
                    continue;
                }
                let number = p.number.as_deref().map(literal);
                let content = line(number.as_deref(), content);
                let line = match level {
                    1 => format!("# {content}"),
                    2 | 3 => format!("## {content}"),
                    _ => format!("### {content}"),
                };
                rendered.push(line);
            }
            ParagraphType::ListItem => {
                let content = marked.trim();
                if content.is_empty() {
                    continue;
                }
                let level = p.list_level.unwrap_or(0);
                let number = p.number.as_deref();
                let value = number.and_then(|n| values.read(level, n));
                let text = escape_block_start(content);
                let line = list.line(
                    0,
                    level,
                    number.is_some(),
                    value.filter(writable),
                    number,
                    &text,
                );
                rendered.push(line.trim_end().to_string());
            }
            ParagraphType::Table => {
                // The content is already a Markdown pipe table — the extractor
                // assembles it from the cell and row marks.
                let content = marked.trim();
                if content.is_empty() {
                    continue;
                }
                rendered.push(content.to_string());
            }
            ParagraphType::Normal => {
                let content = marked.trim();
                if content.is_empty() {
                    continue;
                }
                rendered.push(escape_block_start(content).into_owned());
            }
        }
    }

    let mut out = rendered.join("\n\n").trim().to_string();

    while out.ends_with("\n\n---") {
        out.truncate(out.len() - "\n\n---".len());
        out = out.trim_end().to_string();
    }

    out.trim().to_string()
}

/// `.doc` → Markdown with image markers interleaved by raw paragraph ordinal,
/// plus extracted image bytes.
pub(super) fn to_markdown_with_images(
    file_path: &str,
) -> Result<crate::chunk::MarkdownWithImages, String> {
    super::structural::validate_doc_path(file_path)?;
    let bytes = std::fs::read(file_path).map_err(|e| format!("Failed to read .doc file: {e}"))?;
    to_markdown_with_images_bytes(&bytes)
}

pub(super) fn to_markdown_with_images_bytes(
    bytes: &[u8],
) -> Result<crate::chunk::MarkdownWithImages, String> {
    let (indexed, side_stories) = super::structural::load_doc_paragraphs_indexed_bytes(bytes)?;
    let images = super::images::extract_doc_images_bytes(bytes).unwrap_or_default();

    let mut anchored: Vec<(usize, &str)> = images
        .iter()
        .filter_map(|img| img.raw_para.map(|rp| (rp, img.hash_name.as_str())))
        .collect();
    anchored.sort_by_key(|(rp, _)| *rp);
    let mut anchored_iter = anchored.into_iter().peekable();

    let image_paragraph = |hash_name: &str| {
        DocParagraph::plain(format!("![]({hash_name})"), ParagraphType::Normal, None)
    };

    let mut paragraphs: Vec<DocParagraph> =
        Vec::with_capacity(indexed.len() + side_stories.len() + images.len());
    for (raw_idx, para) in indexed {
        while let Some((rp, _)) = anchored_iter.peek() {
            if *rp < raw_idx {
                let (_, hash) = anchored_iter.next().unwrap();
                paragraphs.push(image_paragraph(hash));
            } else {
                break;
            }
        }
        paragraphs.push(para);
    }
    for (_, hash) in anchored_iter {
        paragraphs.push(image_paragraph(hash));
    }
    for img in images.iter().filter(|i| i.raw_para.is_none()) {
        paragraphs.push(image_paragraph(&img.hash_name));
    }
    // Footnotes, headers/footers, comments, endnotes and text boxes go last,
    // exactly where `to_markdown` puts them — so stripping every `![](…)` line
    // from this output yields `to_markdown` byte for byte. Omitting them is
    // what made asking for images return less text than not asking.
    paragraphs.extend(side_stories);

    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    for img in &images {
        if !image_out.iter().any(|(n, _)| n == &img.hash_name) {
            image_out.push((img.hash_name.clone(), img.bytes.clone()));
        }
    }
    Ok((render_paragraphs_markdown(paragraphs), image_out))
}
