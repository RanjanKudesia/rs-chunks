/// Sentence chunker for Markdown.
///
/// Extracts prose text from paragraphs and lists, splits it into sentences
/// using punctuation rules (no NLP), then groups N sentences per chunk.
/// Code blocks and tables are emitted as standalone chunks — they are not
/// broken into sentences.  Headings are emitted standalone with content_type
/// "heading".
///
/// Sentence boundary detection handles common abbreviations:
///   Mr. Mrs. Dr. Prof. Sr. Jr. vs. etc.
///   Numeric markers (e.g. "Figure 1.")
///   Initials (e.g. "J.K.")
///
/// Metadata per chunk:
///   sentences_per_chunk    — target N
///   actual_sentence_count  — sentences actually included (last chunk may be fewer)
///   chunk_index            — 0-based position among all sentence chunks
///   source_paragraph_index — block index of the first sentence's source
///   section_heading        — heading context at emission time
///   heading_path           — full breadcrumb
use serde_json::json;

use super::common::{
    current_section_heading, current_section_level, extract_heading_text, heading_level,
    heading_path_strings, strip_block_content, update_heading_stack, ChunkRecordInput, ContentType,
    MdBlockType, SpannedRecord,
};

// ── Sentence splitting ────────────────────────────────────────────────────────

fn ends_with_title_abbreviation(prefix: &str) -> bool {
    let lower = prefix.trim_end().to_ascii_lowercase();
    [
        "mr.", "mrs.", "dr.", "prof.", "sr.", "jr.", "vs.", "etc.", "approx.", "est.",
    ]
    .iter()
    .any(|abbr| lower.ends_with(abbr))
}

fn ends_with_numeric_marker(prefix: &str) -> bool {
    let trimmed = prefix.trim_end();
    let without_dot = trimmed.strip_suffix('.').unwrap_or(trimmed);
    let token = without_dot
        .split_whitespace()
        .last()
        .unwrap_or_default()
        .trim();
    !token.is_empty() && token.chars().all(|c| c.is_ascii_digit())
}

fn ends_with_initials(prefix: &str) -> bool {
    let trimmed = prefix.trim_end();
    let bytes = trimmed.as_bytes();
    if bytes.len() < 4 || *bytes.last().unwrap_or(&b' ') != b'.' {
        return false;
    }
    let mut i = bytes.len();
    let mut groups = 0usize;
    while i >= 2 {
        if bytes[i - 1] != b'.' || !bytes[i - 2].is_ascii_alphabetic() {
            break;
        }
        groups += 1;
        if i < 3 {
            break;
        }
        i -= 2;
        if i == 0 || bytes[i - 1] != b'.' {
            break;
        }
        i -= 1;
    }
    groups >= 2
}

fn should_split_at(text: &str, punct_idx: usize) -> bool {
    // Must be followed by space then uppercase.
    let mut after = text[punct_idx + 1..].chars();
    if after.next() != Some(' ') || !after.next().is_some_and(char::is_uppercase) {
        return false;
    }
    if text[punct_idx..].starts_with('.') {
        let prefix = &text[..=punct_idx];
        if ends_with_title_abbreviation(prefix)
            || ends_with_numeric_marker(prefix)
            || ends_with_initials(prefix)
            || is_line_number(prefix)
        {
            return false;
        }
    }
    true
}

/// `a.` or `iv.` at the start of a line: the number of what follows, unless a
/// wrapped sentence ends there, as in `the variable\np. It`.
fn is_line_number(prefix: &str) -> bool {
    let number = |s: &str| crate::list_number::printed(s).is_some();
    let (above, line) = prefix.rsplit_once('\n').unwrap_or(("", prefix));
    if line.len() > 40 || !number(line.trim_start()) {
        return false;
    }
    let above = above.rsplit('\n').next().unwrap_or("").trim();
    above.is_empty()
        || above.ends_with(['.', '!', '?', ':', ';'])
        || above.split(' ').next().is_some_and(number)
}

/// Each sentence with its whitespace collapsed, and what joins it to the one
/// before it.
fn split_into_sentences(text: &str) -> Vec<(&'static str, String)> {
    crate::sentences::split(text, |text, i| should_split_at(text, i).then_some(i + 1))
        .into_iter()
        .map(|s| {
            let words: Vec<_> = s.text.split_whitespace().collect();
            (s.sep, words.join(" "))
        })
        .collect()
}

// ── Indexed sentence ──────────────────────────────────────────────────────────

struct IndexedSentence {
    text: String,
    sep: &'static str,
    /// The markdown block this sentence was split out of.
    block: usize,
    /// The paragraph as written: a long one arrives as several blocks.
    paragraph: usize,
    paragraph_index: usize,
    section_heading: Option<String>,
    heading_path: Vec<String>,
    section_level: u8,
}

// ── Core algorithm ────────────────────────────────────────────────────────────

pub fn build_sentence_chunks(
    blocks: Vec<super::common::MdBlock>,
    sentences_per_chunk: usize,
) -> Result<Vec<SpannedRecord>, String> {
    if sentences_per_chunk == 0 {
        return Err("sentences_per_chunk must be greater than 0".to_string());
    }

    let total_input_blocks = blocks.len();
    let mut result: Vec<SpannedRecord> = Vec::new();
    let mut heading_stack: Vec<(u8, String)> = Vec::new();
    let mut sentences: Vec<IndexedSentence> = Vec::new();
    let mut para_index = 0usize;
    let mut chunk_index = 0usize;

    // Helper: flush accumulated sentence buffer as grouped sentence chunks.
    let flush_sentences = |sentences: &mut Vec<IndexedSentence>,
                           result: &mut Vec<SpannedRecord>,
                           chunk_index: &mut usize,
                           spc: usize,
                           total: usize| {
        let mut i = 0usize;
        while i < sentences.len() {
            let end = (i + spc).min(sentences.len());
            let window = &sentences[i..end];
            let parts = crate::shared::join_sentences(
                window
                    .iter()
                    .map(|s| (s.block, s.paragraph, s.text.as_str(), s.sep)),
            );
            for (content, blocks) in crate::shared::cap_joined(&parts) {
                result.push(SpannedRecord::spanning(
                    ChunkRecordInput {
                        content_type: ContentType::Sentence,
                        content,
                        metadata: json!({
                            "sentences_per_chunk":    spc,
                            "actual_sentence_count":  window.len(),
                            "chunk_index":            *chunk_index,
                            "source_paragraph_index": window[0].paragraph_index,
                            "section_heading":        window[0].section_heading,
                            "heading_path":           window[0].heading_path,
                            "section_level":          window[0].section_level,
                            "document_metadata": {
                                "source_type":        "md",
                                "total_input_blocks": total,
                            }
                        }),
                    },
                    blocks.first().copied().zip(blocks.last().copied()),
                ));
                *chunk_index += 1;
            }
            i = end;
        }
        sentences.clear();
    };

    for block in blocks {
        match block.block_type {
            MdBlockType::Heading => {
                // Flush sentences accumulated so far.
                flush_sentences(
                    &mut sentences,
                    &mut result,
                    &mut chunk_index,
                    sentences_per_chunk,
                    total_input_blocks,
                );

                let level = heading_level(&block.content);
                let text = extract_heading_text(&block.content);
                update_heading_stack(&mut heading_stack, level, text.clone());

                result.push(SpannedRecord::at(
                    ChunkRecordInput {
                        content_type: ContentType::HeadingSection,
                        content: text.clone(),
                        metadata: json!({
                            "section_heading":    text,
                            "section_level":      level,
                            "heading_path":       heading_path_strings(&heading_stack),
                            "chunk_index":        chunk_index,
                            "document_metadata": {
                                "source_type":        "md",
                                "total_input_blocks": total_input_blocks,
                            }
                        }),
                    },
                    block.index,
                ));
                chunk_index += 1;
            }

            MdBlockType::Code => {
                // Code blocks are standalone — not split into sentences.
                flush_sentences(
                    &mut sentences,
                    &mut result,
                    &mut chunk_index,
                    sentences_per_chunk,
                    total_input_blocks,
                );
                result.push(SpannedRecord::at(
                    ChunkRecordInput {
                        content_type: ContentType::CodeBlock,
                        content: block.content.clone(),
                        metadata: json!({
                            "section_heading":    current_section_heading(&heading_stack),
                            "heading_path":       heading_path_strings(&heading_stack),
                            "section_level":      current_section_level(&heading_stack),
                            "chunk_index":        chunk_index,
                            "document_metadata": {
                                "source_type":        "md",
                                "total_input_blocks": total_input_blocks,
                            }
                        }),
                    },
                    block.index,
                ));
                chunk_index += 1;
                para_index += 1;
            }

            MdBlockType::Table => {
                flush_sentences(
                    &mut sentences,
                    &mut result,
                    &mut chunk_index,
                    sentences_per_chunk,
                    total_input_blocks,
                );
                result.push(SpannedRecord::at(
                    ChunkRecordInput {
                        content_type: ContentType::Table,
                        content: block.content.clone(),
                        metadata: json!({
                            "section_heading":    current_section_heading(&heading_stack),
                            "heading_path":       heading_path_strings(&heading_stack),
                            "section_level":      current_section_level(&heading_stack),
                            "chunk_index":        chunk_index,
                            "document_metadata": {
                                "source_type":        "md",
                                "total_input_blocks": total_input_blocks,
                            }
                        }),
                    },
                    block.index,
                ));
                chunk_index += 1;
                para_index += 1;
            }

            MdBlockType::Paragraph => {
                let clean = strip_block_content(&block.content, false);
                if clean.is_empty() {
                    continue;
                }
                let sh = current_section_heading(&heading_stack);
                let hp = heading_path_strings(&heading_stack);
                let sl = current_section_level(&heading_stack);
                let current_para_index = para_index;
                for (sep, text) in split_into_sentences(&clean) {
                    sentences.push(IndexedSentence {
                        text,
                        sep,
                        block: block.index,
                        paragraph: block.source,
                        paragraph_index: current_para_index,
                        section_heading: sh.clone(),
                        heading_path: hp.clone(),
                        section_level: sl,
                    });
                }
                para_index += 1;
            }

            MdBlockType::List => {
                let clean = strip_block_content(&block.content, true);
                if clean.is_empty() {
                    continue;
                }
                // Flush sentences accumulated so far, then emit the list as a
                // standalone chunk — list items rarely end with sentence-terminal
                // punctuation and produce poor sentence fragments when split.
                flush_sentences(
                    &mut sentences,
                    &mut result,
                    &mut chunk_index,
                    sentences_per_chunk,
                    total_input_blocks,
                );
                result.push(SpannedRecord::at(
                    ChunkRecordInput {
                        content_type: ContentType::BulletNumberedList,
                        content: clean,
                        metadata: json!({
                            "sentences_per_chunk":    sentences_per_chunk,
                            "actual_sentence_count":  0,
                            "chunk_index":            chunk_index,
                            "source_paragraph_index": para_index,
                            "section_heading":        current_section_heading(&heading_stack),
                            "heading_path":           heading_path_strings(&heading_stack),
                            "section_level":          current_section_level(&heading_stack),
                            "document_metadata": {
                                "source_type":        "md",
                                "total_input_blocks": total_input_blocks,
                            }
                        }),
                    },
                    block.index,
                ));
                chunk_index += 1;
                para_index += 1;
            }
        }
    }

    // Flush remaining sentences.
    flush_sentences(
        &mut sentences,
        &mut result,
        &mut chunk_index,
        sentences_per_chunk,
        total_input_blocks,
    );

    // Empty is not a failure: the document parsed, this mode
    // simply produced nothing. Returning `[]` keeps every mode consistent with
    // docx/ppt/xlsx and lets epub distinguish an empty chapter from a broken
    // one without swallowing errors.
    if result.is_empty() {
        return Ok(Vec::new());
    }
    Ok(result)
}

// ── PyO3 entry point ──────────────────────────────────────────────────────────
