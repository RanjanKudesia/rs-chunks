use crate::formats::doc::text_extractor::{DocParagraph, ParagraphType};

fn image_paragraph(hash_name: &str) -> DocParagraph {
    DocParagraph::plain(format!("![]({hash_name})"), ParagraphType::Normal, None)
}

/// `.ppt` → Markdown with per-slide image markers, plus extracted image bytes.
pub(super) fn to_markdown_with_images(
    file_path: &str,
) -> Result<crate::chunk::MarkdownWithImages, String> {
    super::structural::validate_ppt_path(file_path)?;
    let bytes = std::fs::read(file_path).map_err(|e| format!("Failed to read .ppt file: {e}"))?;
    to_markdown_with_images_bytes(&bytes)
}

pub(super) fn to_markdown_with_images_bytes(
    bytes: &[u8],
) -> Result<crate::chunk::MarkdownWithImages, String> {
    // The paragraphs `to_markdown` renders, each slide's images after its text.
    let (text, _) = super::structural::load_ppt_paragraphs_bytes(bytes)?;
    let images = super::images::extract_ppt_images_bytes(bytes).unwrap_or_default();

    let slides = text
        .iter()
        .filter_map(|p| p.page_index)
        .chain(images.iter().filter_map(|i| i.slide_idx))
        .max()
        .map_or(0, |last| last + 1);
    let mut paragraphs: Vec<DocParagraph> = Vec::new();
    for idx in 0..slides {
        let mut slide_paras: Vec<DocParagraph> = text
            .iter()
            .filter(|p| p.page_index == Some(idx) && p.paragraph_type != ParagraphType::PageBreak)
            .cloned()
            .collect();
        let notes = slide_paras
            .iter()
            .position(|p| p.notes)
            .unwrap_or(slide_paras.len());
        let pictures = images.iter().filter(|i| i.slide_idx == Some(idx));
        slide_paras.splice(
            notes..notes,
            pictures.map(|img| image_paragraph(&img.hash_name)),
        );
        if slide_paras.is_empty() {
            continue;
        }
        paragraphs.extend(slide_paras);
        paragraphs.push(DocParagraph::plain(
            String::new(),
            ParagraphType::PageBreak,
            None,
        ));
    }
    paragraphs.extend(text.iter().filter(|p| p.page_index.is_none()).cloned());
    for img in images.iter().filter(|i| i.slide_idx.is_none()) {
        paragraphs.push(image_paragraph(&img.hash_name));
    }
    while matches!(
        paragraphs.last().map(|p| &p.paragraph_type),
        Some(ParagraphType::PageBreak)
    ) {
        paragraphs.pop();
    }

    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    for img in &images {
        if !image_out.iter().any(|(n, _)| n == &img.hash_name) {
            image_out.push((img.hash_name.clone(), img.bytes.clone()));
        }
    }
    Ok((
        crate::formats::doc::to_markdown::render_paragraphs_markdown(paragraphs),
        image_out,
    ))
}
