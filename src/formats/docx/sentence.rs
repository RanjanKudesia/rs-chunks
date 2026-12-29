use serde_json::{json, Value};

use super::common::{collapse_whitespace, indexed_paragraphs, IndexedParagraph};
use super::source::{Needs, Source};

const TITLE_ABBREVIATIONS: [&str; 22] = [
    "mr.", "mrs.", "ms.", "dr.", "prof.", "sr.", "jr.", "vs.", "etc.", "st.", "capt.", "lt.",
    "sgt.", "gen.", "col.", "rev.", "hon.", "gov.", "sen.", "rep.", "fig.", "vol.",
];

/// Characters allowed to trail a terminal `.` / `?` / `!` and still count as
/// part of the same sentence (closing quotes, parentheses, brackets).
const SENTENCE_CLOSERS: &[char] = &['"', '\u{201D}', '\'', '\u{2019}', ')', ']'];

#[derive(Debug, Clone)]
struct IndexedSentence {
    paragraph_index: usize,
    text: String,
    sep: &'static str,
    paragraph_is_heading: bool,
    paragraph_heading_level: Option<u32>,
    paragraph_is_list: bool,
    paragraph_is_table: bool,
    json_id: usize,
}

#[derive(Debug, Clone)]
struct ChunkRecordInput {
    content: String,
    metadata: Value,
}

fn build_sentence_chunks(
    sentences: Vec<IndexedSentence>,
    sentences_per_chunk: usize,
) -> Vec<ChunkRecordInput> {
    if sentences.is_empty() {
        return Vec::new();
    }

    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut chunk_index = 0usize;

    while start < sentences.len() {
        let end = (start + sentences_per_chunk).min(sentences.len());
        let window = &sentences[start..end];
        let parts = crate::shared::join_sentences(
            window
                .iter()
                .map(|s| (s.json_id, s.paragraph_index, s.text.as_str(), s.sep)),
        );
        for (content, ids) in super::runs::cap_joined(&parts) {
            let mut record = ChunkRecordInput {
                content,
                metadata: json!({
                    "sentences_per_chunk": sentences_per_chunk,
                    "actual_sentence_count": window.len(),
                    "chunk_index": chunk_index,
                    "source_paragraph_index": window[0].paragraph_index,
                    "source_paragraph_is_heading": window[0].paragraph_is_heading,
                    "source_paragraph_heading_level": window[0].paragraph_heading_level,
                    "source_paragraph_is_list": window[0].paragraph_is_list,
                    "source_paragraph_is_table": window[0].paragraph_is_table,
                    "document_metadata": {
                        "source_type": "docx"
                    }
                }),
            };
            crate::shared::put_blocks(&mut record.metadata, ids);
            chunks.push(record);
            chunk_index += 1;
        }

        start = end;
    }

    chunks
}

fn split_paragraph_sentences(paragraph: &IndexedParagraph) -> Vec<IndexedSentence> {
    // The number is no sentence: split what follows it.
    let (number, text) = paragraph.text.split_at(paragraph.number_len);
    let mut out: Vec<IndexedSentence> = crate::sentences::split(text, sentence_end_at)
        .into_iter()
        .map(|s| IndexedSentence {
            paragraph_index: paragraph.index,
            text: collapse_whitespace(s.text),
            sep: s.sep,
            paragraph_is_heading: paragraph.is_heading,
            paragraph_heading_level: paragraph.heading_level,
            paragraph_is_list: paragraph.is_list,
            paragraph_is_table: paragraph.is_table,
            json_id: paragraph.json_id,
        })
        .filter(|s| !s.text.is_empty())
        .collect();

    // A bold span can run across a sentence end; keep each sentence valid.
    let mut texts: Vec<String> = out
        .iter_mut()
        .map(|s| std::mem::take(&mut s.text))
        .collect();
    super::runs::rebalance_emphasis(&mut texts);
    if let Some(first) = texts.first_mut() {
        first.insert_str(0, number);
    }
    for (s, t) in out.iter_mut().zip(texts) {
        s.text = t;
    }
    out
}

/// Determine whether a `.` / `?` / `!` at byte `punct_idx` ends a sentence, and
/// if so, return the byte past it (and past any closing quotes or parentheses
/// that belong to the sentence).
fn sentence_end_at(text: &str, punct_idx: usize) -> Option<usize> {
    // Walk over any trailing closing quotes/parens that should stay with the
    // current sentence (e.g. `He said "Hello." Then left.`).
    let rest = text[punct_idx + 1..].trim_start_matches(SENTENCE_CLOSERS);

    // Need at least one whitespace + uppercase letter after the (possibly
    // extended) sentence end to count as a boundary.
    let mut after = rest.chars();
    if after.next() != Some(' ') || !after.next().is_some_and(char::is_uppercase) {
        return None;
    }

    if text[punct_idx..].starts_with('.') {
        let prefix = &text[..=punct_idx];
        if ends_with_title_abbreviation(prefix)
            || ends_with_list_marker(prefix)
            || ends_with_initials_abbreviation(prefix)
        {
            return None;
        }
    }

    Some(text.len() - rest.len())
}

fn ends_with_title_abbreviation(prefix: &str) -> bool {
    let lower = prefix.trim_end().to_ascii_lowercase();
    TITLE_ABBREVIATIONS.iter().any(|abbr| lower.ends_with(abbr))
}

/// True when `prefix` ends with a short numeric list/ordinal marker such as
/// `1.`, `12.`, or `999.`. Restricted to 1–3 digit tokens so that years
/// (`1985.`) and longer numbers still terminate sentences correctly.
fn ends_with_list_marker(prefix: &str) -> bool {
    let trimmed = prefix.trim_end();
    let without_dot = match trimmed.strip_suffix('.') {
        Some(s) => s,
        None => return false,
    };
    let token = without_dot
        .split_whitespace()
        .last()
        .unwrap_or_default()
        .trim();
    if token.is_empty() || token.len() > 3 {
        return false;
    }
    token.chars().all(|c| c.is_ascii_digit())
}

fn ends_with_initials_abbreviation(prefix: &str) -> bool {
    let trimmed = prefix.trim_end();
    let bytes = trimmed.as_bytes();
    if bytes.len() < 4 || *bytes.last().unwrap_or(&b' ') != b'.' {
        return false;
    }

    // Match patterns like U.S. / U.K. / U.S.A.
    let mut i = bytes.len();
    let mut groups = 0usize;

    while i >= 2 {
        if bytes[i - 1] != b'.' {
            break;
        }
        if !bytes[i - 2].is_ascii_uppercase() {
            break;
        }
        groups += 1;
        if i < 3 {
            break;
        }
        i -= 2;
        if i > 0 && bytes[i - 1] == b'.' {
            continue;
        }
    }

    groups >= 2
}

pub(super) fn chunk(src: Source, sentences_per_chunk: usize) -> Vec<crate::chunk::Chunk> {
    let paragraphs = indexed_paragraphs(src.blocks);
    let sentences = paragraphs
        .iter()
        .flat_map(split_paragraph_sentences)
        .collect::<Vec<_>>();
    build_sentence_chunks(sentences, sentences_per_chunk)
        .into_iter()
        .map(|c| crate::chunk::Chunk::new(c.content, "sentence", c.metadata))
        .collect()
}

pub(super) fn chunk_with_images(
    bytes: &[u8],
    sentences_per_chunk: usize,
) -> Result<crate::chunk::ChunksWithImages, String> {
    let (mut archive, image_rids_map) = super::common::open_docx_archive_with_rids(bytes)?;
    let mut src = Source::from_bytes(bytes, Needs::Blocks)?;
    let pages = super::page_keys::number(&mut src.blocks, src.estimate.take());
    let hidden = super::common::hidden_ids(&src.blocks);
    let items = super::common::indexed_items_with_images(src.blocks);
    let mut text_paragraphs: Vec<IndexedParagraph> = Vec::new();
    let mut image_items: Vec<(Option<String>, Option<String>)> = Vec::new();
    let mut para_index = 0usize;
    for item in items {
        match item {
            super::common::ParaOrImage::Para(ev) => {
                text_paragraphs.push(IndexedParagraph {
                    index: para_index,
                    text: ev.text,
                    is_heading: ev.is_heading,
                    heading_level: ev.heading_level,
                    is_list: ev.is_list,
                    is_table: ev.is_table,
                    number_len: ev.number_len,
                    json_id: ev.json_id,
                });
                para_index += 1;
            }
            super::common::ParaOrImage::Image { rid, alt, .. } => image_items.push((rid, alt)),
        }
    }
    let sentences = text_paragraphs
        .iter()
        .flat_map(split_paragraph_sentences)
        .collect::<Vec<_>>();
    let text_chunks = build_sentence_chunks(sentences, sentences_per_chunk);
    let (entries, image_out) =
        super::common::collect_image_chunks_from_items(image_items, &image_rids_map, &mut archive);
    let mut chunks: Vec<crate::chunk::Chunk> = entries
        .into_iter()
        .map(|(n, m)| crate::chunk::Chunk::new(n, "image", m))
        .collect();
    for c in text_chunks {
        chunks.push(crate::chunk::Chunk::new(c.content, "sentence", c.metadata));
    }
    super::common::mark_hidden(&mut chunks, &hidden);
    pages.put(&mut chunks);
    Ok((chunks, image_out))
}
