use serde_json::json;

use super::common::{
    current_section_heading, heading_path_strings, update_heading_stack, ChunkRecordInput,
    ContentType, HtmlBlockType,
};

struct PageAccum {
    parts: Vec<(usize, String)>,
    section_heading: Option<String>,
    heading_path: Vec<String>,
    break_type: &'static str,
}
impl PageAccum {
    fn new(sh: Option<String>, hp: Vec<String>, bt: &'static str) -> Self {
        PageAccum {
            parts: Vec::new(),
            section_heading: sh,
            heading_path: hp,
            break_type: bt,
        }
    }
    fn push(&mut self, s: String, id: usize) {
        self.parts.push((id, s));
    }
    fn len(&self) -> usize {
        self.parts.len()
    }
    fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }
    /// The page's text, cut where it is over the chunk size limit.
    fn into_pieces(self) -> Vec<(String, Vec<usize>)> {
        let parts: Vec<_> = self.parts.iter().map(|(id, s)| (*id, s.as_str())).collect();
        crate::shared::cap_parts(&parts, "\n\n")
    }
}

pub fn build_page_aware_chunks(
    blocks: Vec<super::common::HtmlBlock>,
    paragraphs_per_page: usize,
) -> Result<Vec<ChunkRecordInput>, String> {
    if paragraphs_per_page == 0 {
        return Err("paragraphs_per_page must be > 0".to_string());
    }
    let total = blocks.len();
    let mut heading_stack: Vec<(u8, String)> = Vec::new();
    let mut result: Vec<ChunkRecordInput> = Vec::new();
    let mut accum: Option<PageAccum> = None;
    let mut chunk_index = 0usize;

    let flush = |accum: &mut Option<PageAccum>,
                 result: &mut Vec<ChunkRecordInput>,
                 ci: &mut usize,
                 total: usize| {
        if let Some(a) = accum.take() {
            if !a.is_empty() {
                let pc = a.len();
                let bt = a.break_type;
                let sh = a.section_heading.clone();
                let hp = a.heading_path.clone();
                for (content, blocks) in a.into_pieces() {
                    result.push(ChunkRecordInput {
                    content_type: ContentType::PageAware, content,
                    metadata: json!({ "page_break_type": bt, "paragraph_count": pc, "section_heading": sh, "heading_path": hp, "chunk_index": *ci, "document_metadata": { "source_type": "html", "total_input_blocks": total } }),
                    blocks,
                });
                    *ci += 1;
                }
            }
        }
    };

    let mut in_region = false;
    for block in &blocks {
        if block.region.is_some() != in_region {
            in_region = !in_region;
            // An empty page still says how it started.
            if accum.as_ref().is_some_and(|a| !a.is_empty()) {
                flush(&mut accum, &mut result, &mut chunk_index, total);
            }
        }
        if block.block_type == HtmlBlockType::Heading {
            flush(&mut accum, &mut result, &mut chunk_index, total);
            update_heading_stack(
                &mut heading_stack,
                block.heading_level,
                block.content.clone(),
            );
            result.push(ChunkRecordInput {
                content_type: ContentType::HeadingSection, content: block.content.clone(),
                metadata: json!({ "page_break_type": "heading_boundary", "paragraph_count": 0, "section_heading": block.content, "section_level": block.heading_level, "heading_path": heading_path_strings(&heading_stack), "chunk_index": chunk_index, "document_metadata": { "source_type": "html", "total_input_blocks": total } }),
                blocks: vec![block.id],
            });
            chunk_index += 1;
            accum = Some(PageAccum::new(
                current_section_heading(&heading_stack),
                heading_path_strings(&heading_stack),
                "heading_boundary",
            ));
        } else {
            let a = accum.get_or_insert_with(|| {
                PageAccum::new(
                    current_section_heading(&heading_stack),
                    heading_path_strings(&heading_stack),
                    "estimated",
                )
            });
            a.push(block.content.clone(), block.id);
            if a.len() >= paragraphs_per_page {
                flush(&mut accum, &mut result, &mut chunk_index, total);
            }
        }
    }
    flush(&mut accum, &mut result, &mut chunk_index, total);
    // Empty is not a failure (TECH_DEBT T6): the document parsed, this mode
    // simply produced nothing. Returning `[]` keeps every mode consistent with
    // docx/ppt/xlsx and lets epub distinguish an empty chapter from a broken
    // one without swallowing errors (L14).
    if result.is_empty() {
        return Ok(Vec::new());
    }
    Ok(result)
}
