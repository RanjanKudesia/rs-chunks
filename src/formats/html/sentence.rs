use serde_json::json;

use super::common::{
    current_section_heading, heading_path_strings, update_heading_stack, ChunkRecordInput,
    ContentType, HtmlBlockType,
};

struct IndexedSentence {
    text: String,
    sep: &'static str,
    block: usize,
    para_index: usize,
    section_heading: Option<String>,
    heading_path: Vec<String>,
}

pub fn build_sentence_chunks(
    blocks: Vec<super::common::HtmlBlock>,
    sentences_per_chunk: usize,
) -> Result<Vec<ChunkRecordInput>, String> {
    if sentences_per_chunk == 0 {
        return Err("sentences_per_chunk must be > 0".to_string());
    }
    let total = blocks.len();
    let mut result: Vec<ChunkRecordInput> = Vec::new();
    let mut heading_stack: Vec<(u8, String)> = Vec::new();
    let mut sentences: Vec<IndexedSentence> = Vec::new();
    let mut para_index = 0usize;
    // The block last read as prose: a long one arrives as several parts.
    let mut prose: Option<usize> = None;
    let mut chunk_index = 0usize;

    let flush = |sentences: &mut Vec<IndexedSentence>,
                 result: &mut Vec<ChunkRecordInput>,
                 ci: &mut usize,
                 spc: usize,
                 total: usize| {
        let mut i = 0usize;
        while i < sentences.len() {
            let end = (i + spc).min(sentences.len());
            let window = &sentences[i..end];
            let parts = crate::shared::join_sentences(
                window
                    .iter()
                    .map(|s| (s.block, s.para_index, s.text.as_str(), s.sep)),
            );
            for (content, at) in crate::shared::cap_joined(&parts) {
                result.push(ChunkRecordInput {
                    content_type: ContentType::Sentence, content,
                    metadata: json!({
                        "sentences_per_chunk": spc, "actual_sentence_count": window.len(),
                        "chunk_index": *ci, "source_paragraph_index": window[0].para_index,
                        "section_heading": window[0].section_heading, "heading_path": window[0].heading_path,
                        "document_metadata": { "source_type": "html", "total_input_blocks": total }
                    }),
                    blocks: at.into_iter().map(|i| blocks[i].id).collect(),
                });
                *ci += 1;
            }
            i = end;
        }
        sentences.clear();
    };

    let mut in_region = false;
    for (part, block) in blocks.iter().enumerate() {
        if block.region.is_some() != in_region {
            in_region = !in_region;
            flush(
                &mut sentences,
                &mut result,
                &mut chunk_index,
                sentences_per_chunk,
                total,
            );
        }
        match block.block_type {
            HtmlBlockType::Heading => {
                flush(
                    &mut sentences,
                    &mut result,
                    &mut chunk_index,
                    sentences_per_chunk,
                    total,
                );
                update_heading_stack(
                    &mut heading_stack,
                    block.heading_level,
                    block.content.clone(),
                );
                result.push(ChunkRecordInput {
                    content_type: ContentType::HeadingSection, content: block.content.clone(),
                    metadata: json!({
                        "section_heading": block.content, "section_level": block.heading_level,
                        "heading_path": heading_path_strings(&heading_stack), "chunk_index": chunk_index,
                        "document_metadata": { "source_type": "html", "total_input_blocks": total }
                    }),
                    blocks: vec![block.id],
                });
                chunk_index += 1;
            }
            HtmlBlockType::Code | HtmlBlockType::Table => {
                flush(
                    &mut sentences,
                    &mut result,
                    &mut chunk_index,
                    sentences_per_chunk,
                    total,
                );
                let ct = if block.block_type == HtmlBlockType::Code {
                    ContentType::CodeBlock
                } else {
                    ContentType::Table
                };
                result.push(ChunkRecordInput {
                    content_type: ct, content: block.content.clone(),
                    metadata: json!({ "section_heading": current_section_heading(&heading_stack), "heading_path": heading_path_strings(&heading_stack), "chunk_index": chunk_index, "document_metadata": { "source_type": "html", "total_input_blocks": total } }),
                    blocks: vec![block.id],
                });
                chunk_index += 1;
                para_index += 1;
            }
            HtmlBlockType::List => {
                let sh = current_section_heading(&heading_stack);
                let hp = heading_path_strings(&heading_stack);
                para_index += usize::from(prose.replace(block.id) != Some(block.id));
                let pi = para_index - 1;
                for line in block.content.lines() {
                    let t = line.trim().to_string();
                    if !t.is_empty() {
                        sentences.push(IndexedSentence {
                            text: t,
                            sep: "\n",
                            block: part,
                            para_index: pi,
                            section_heading: sh.clone(),
                            heading_path: hp.clone(),
                        });
                    }
                }
            }
            HtmlBlockType::Image => {}
            HtmlBlockType::Paragraph => {
                let clean = block.content.trim().to_string();
                if clean.is_empty() {
                    continue;
                }
                let sh = current_section_heading(&heading_stack);
                let hp = heading_path_strings(&heading_stack);
                para_index += usize::from(prose.replace(block.id) != Some(block.id));
                let pi = para_index - 1;
                for s in crate::shared::sentences(&clean) {
                    sentences.push(IndexedSentence {
                        text: s.text.to_string(),
                        sep: s.sep,
                        block: part,
                        para_index: pi,
                        section_heading: sh.clone(),
                        heading_path: hp.clone(),
                    });
                }
            }
        }
    }
    flush(
        &mut sentences,
        &mut result,
        &mut chunk_index,
        sentences_per_chunk,
        total,
    );
    // Empty is not a failure (TECH_DEBT T6): the document parsed, this mode
    // simply produced nothing. Returning `[]` keeps every mode consistent with
    // docx/ppt/xlsx and lets epub distinguish an empty chapter from a broken
    // one without swallowing errors (L14).
    if result.is_empty() {
        return Ok(Vec::new());
    }
    Ok(result)
}
