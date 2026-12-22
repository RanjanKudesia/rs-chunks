use serde_json::json;

use super::common::{ChunkRecordInput, ContentType};

pub fn build_sentence_chunks(
    src: &super::source::Source,
    sentences_per_chunk: usize,
) -> Result<Vec<ChunkRecordInput>, String> {
    if sentences_per_chunk == 0 {
        return Err("sentences_per_chunk must be > 0".to_string());
    }
    if src.slides.is_empty() {
        return Err("No slides found".to_string());
    }
    let total_slides = src.slides.len();

    // Collect all sentences with their source slide number.
    // Title and body are split separately so a title ending with ':' cannot
    // fuse with the first body bullet.
    let mut all_sentences: Vec<(&str, String, usize)> = Vec::new();
    for (slide_num, slide) in src.slide_contents() {
        // Treat the slide title as one standalone sentence unit.
        if let Some(ref title) = slide.title {
            let t = title.trim().to_string();
            if !t.is_empty() {
                all_sentences.push((" ", t, slide_num));
            }
        }
        // Split each body paragraph independently.
        for body_para in &slide.body_paragraphs {
            let trimmed = body_para.trim();
            if !trimmed.is_empty() {
                for s in crate::shared::sentences(trimmed) {
                    all_sentences.push((s.sep, s.text.to_string(), slide_num));
                }
            }
        }
    }

    if all_sentences.is_empty() {
        return Ok(Vec::new());
    }

    let mut result: Vec<ChunkRecordInput> = Vec::new();
    let mut chunk_index = 0usize;
    let mut i = 0usize;
    while i < all_sentences.len() {
        let end = (i + sentences_per_chunk).min(all_sentences.len());
        let window = &all_sentences[i..end];
        let mut content = String::new();
        for (sep, s, _) in window {
            if !content.is_empty() {
                content.push_str(sep);
            }
            content.push_str(s);
        }
        if !content.is_empty() {
            result.push(ChunkRecordInput {
                content_type: ContentType::Sentence,
                content,
                metadata: json!({
                    "sentences_per_chunk":    sentences_per_chunk,
                    "actual_sentence_count":  window.len(),
                    "chunk_index":            chunk_index,
                    "source_slide":           window[0].2,
                    "slide_range":            [window[0].2, window.last().unwrap().2],
                    "document_metadata": { "source_type": "pptx", "total_slides": total_slides }
                }),
            });
            chunk_index += 1;
        }
        i = end;
    }

    // Empty is not a failure (TECH_DEBT T6): the document parsed, this mode
    // simply produced nothing. Returning `[]` keeps every mode consistent with
    // docx/ppt/xlsx and lets epub distinguish an empty chapter from a broken
    // one without swallowing errors (L14).
    if result.is_empty() {
        return Ok(Vec::new());
    }
    Ok(result)
}
