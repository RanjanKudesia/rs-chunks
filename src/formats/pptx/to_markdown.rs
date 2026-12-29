//! PPTX -> markdown entry points. The implementation lives in the
//! `md_blocks` / `md_slide_parse` / `md_rels` / `md_render` sibling modules.

use std::collections::HashMap;

use super::md_blocks::SlideMarkdownContent;
use super::md_render::{slide_to_markdown, slide_to_markdown_with_images};
use super::source::{Needs, Source};

fn presentation_to_markdown(
    pres_title: Option<String>,
    slides: Vec<(usize, SlideMarkdownContent)>,
    sections: Vec<(String, Vec<usize>)>,
) -> String {
    let mut parts: Vec<String> = Vec::new();

    if let Some(ref t) = pres_title {
        if !t.trim().is_empty() {
            parts.push(format!("# {}", t.trim()));
        }
    }

    // Build a map: slide_number -> section_name for the first slide in each section
    let mut section_starts: HashMap<usize, String> = HashMap::new();
    for (section_name, slide_nums) in &sections {
        if let Some(&first) = slide_nums.first() {
            section_starts.insert(first, section_name.clone());
        }
    }

    for (slide_num, slide) in &slides {
        if let Some(section_name) = section_starts.get(slide_num) {
            parts.push(format!("# {}", section_name.trim()));
        }
        let slide_md = slide_to_markdown(*slide_num, slide);
        if !slide_md.trim().is_empty() {
            parts.push(slide_md);
        }
    }

    parts.join("\n\n---\n\n").trim().to_string()
}

pub(super) fn to_markdown(bytes: &[u8]) -> Result<String, String> {
    let mut archive = crate::formats::zip_limits::open(
        std::io::Cursor::new(bytes.to_vec()),
        "Not a valid PPTX zip",
    )?;
    Ok(markdown_from_source(Source::from_archive(
        &mut archive,
        Needs::Markdown,
    )?))
}

pub(super) fn markdown_from_source(src: Source) -> String {
    presentation_to_markdown(src.title.clone(), src.markdown_slides(), src.sections)
}

pub(super) fn to_markdown_with_images(
    bytes: &[u8],
) -> Result<crate::chunk::MarkdownWithImages, String> {
    let mut archive = crate::formats::zip_limits::open(
        std::io::Cursor::new(bytes.to_vec()),
        "Not a valid PPTX zip",
    )?;
    let src = Source::from_archive(&mut archive, Needs::MarkdownImages)?;
    let slide_image_rids: HashMap<usize, HashMap<String, String>> = src
        .slides
        .iter()
        .map(|s| (s.number, s.images.clone()))
        .collect();
    let slides = src.markdown_slides();
    let (pres_title, sections) = (src.title, src.sections);

    let mut parts: Vec<String> = Vec::new();
    if let Some(ref t) = pres_title {
        if !t.trim().is_empty() {
            parts.push(format!("# {}", t.trim()));
        }
    }
    let mut section_starts: std::collections::HashMap<usize, String> =
        std::collections::HashMap::new();
    for (section_name, slide_nums) in &sections {
        if let Some(&first) = slide_nums.first() {
            section_starts.insert(first, section_name.clone());
        }
    }

    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let mut seen = crate::formats::zip_limits::Pictures::default();
    for (slide_num, slide) in &slides {
        if let Some(section_name) = section_starts.get(slide_num) {
            parts.push(format!("# {}", section_name.trim()));
        }
        let image_rids = slide_image_rids.get(slide_num).cloned().unwrap_or_default();
        let slide_md = slide_to_markdown_with_images(
            *slide_num,
            slide,
            &image_rids,
            &mut archive,
            &mut seen,
            &mut image_out,
        );
        if !slide_md.trim().is_empty() {
            parts.push(slide_md);
        }
    }
    Ok((parts.join("\n\n---\n\n").trim().to_string(), image_out))
}
