//! EPUB → chunks/markdown by walking the spine (reading order) and reusing the
//! mature HTML chunker on each content document.

use serde_json::json;

use super::package::EpubPackage;
use crate::formats::html::common::{parse_page, ChunkRecordInput, HtmlBlock, HtmlBlockType};
use crate::formats::html::to_markdown::blocks_to_markdown;
use crate::formats::html::{blocks_of, number, records_from_blocks};

/// One content document of the book, parsed: what each mode chunks.
pub(crate) struct Chapter {
    pub href: String,
    pub navigation: bool,
    pub blocks: Vec<crate::formats::html::common::HtmlBlock>,
}

pub(crate) fn chapters_of(pkg: &EpubPackage) -> Vec<Chapter> {
    // The book's block ids run on across chapters.
    let mut next = 0;
    pkg.spine
        .iter()
        .map(|d| {
            let mut blocks = blocks_of(&d.bytes);
            next = number(&mut blocks, next);
            Chapter {
                href: d.href.clone(),
                navigation: d.is_navigation,
                blocks,
            }
        })
        .collect()
}

/// `spine_count` is the number of chapters read, passed in so a package
/// rebuilt from JSON (no chapter bytes) reports the same.
pub(crate) fn doc_metadata(pkg: &EpubPackage, spine_count: usize) -> serde_json::Value {
    json!({
        "source_type": "epub",
        "title": pkg.title,
        "language": pkg.language,
        "creator": pkg.creator,
        "identifier": pkg.identifier,
        "epub_version": pkg.version,
        "spine_count": spine_count,
        // `spine_count` keeps its meaning — items actually read — and this
        // says what is missing, so `spine_count + skipped_spine_items.len()`
        // is the declared length. Deliberately not a second count field:
        // two different counts under one name is the trap.
        "skipped_spine_items": pkg.skipped_spine_items,
        // Plural forms carry EVERY value. The singular fields above keep the
        // first, so existing consumers are unaffected.
        "creators": pkg.creators,
        "identifiers": pkg.identifiers,
        "publishers": pkg.publishers,
        "contributors": pkg.contributors,
        "subjects": pkg.subjects,
        "languages": pkg.languages,
        // The book's own chapter list, so a consumer gets titles even when the
        // XHTML uses no heading tags.
        "toc": pkg.toc.iter().map(|(t, h)| json!({ "title": t, "href": h })).collect::<Vec<_>>(),
    })
}

/// Chunk the whole book: each spine XHTML through the HTML chunker, merged in
/// reading order, with book-level and per-chapter provenance metadata injected.
pub fn chunk_package(
    pkg: &EpubPackage,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<ChunkRecordInput>, String> {
    chunk_chapters(
        &doc_metadata(pkg, pkg.spine.len()),
        chapters_of(pkg),
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

/// Chunk each chapter through the HTML modes, merged in reading order, with
/// book-level and per-chapter provenance in every record. Shared by the file
/// and the JSON paths.
pub(crate) fn chunk_chapters(
    meta: &serde_json::Value,
    chapters: Vec<Chapter>,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<ChunkRecordInput>, String> {
    let mode = match mode {
        "default" | "structural" => "structural",
        "section" | "semantic" | "sentence" | "page_aware" | "sliding_window" => mode,
        other => return Err(format!("Unknown EPUB mode: {other}")),
    };
    let mut out: Vec<ChunkRecordInput> = Vec::new();
    for (spine_index, chapter) in chapters.into_iter().enumerate() {
        // Genuine parse failures propagate; an empty chapter
        // is `Ok(vec![])`, not an error.
        let mut records = records_from_blocks(
            chapter.blocks,
            mode,
            window_size,
            overlap,
            sentences_per_chunk,
            paragraphs_per_page,
        )
        .map_err(|e| format!("spine item {spine_index} ({}): {e}", chapter.href))?;
        for rec in &mut records {
            if let serde_json::Value::Object(map) = &mut rec.metadata {
                // Its place among the keys; the book's is put in below.
                map.insert("document_metadata".to_string(), serde_json::Value::Null);
                map.insert("spine_index".to_string(), json!(spine_index));
                map.insert("href".to_string(), json!(chapter.href));
                // A TOC's link list reads exactly like prose once chunked.
                // Flag it so retrieval can skip it.
                map.insert("is_navigation".to_string(), json!(chapter.navigation));
            }
        }
        out.append(&mut records);
    }
    // Every chunk carries the book's metadata, the contents list with it.
    let (meta, cut) = crate::shared::cut_copied(meta, out.len());
    for rec in &mut out {
        if let serde_json::Value::Object(map) = &mut rec.metadata {
            map.insert("document_metadata".to_string(), meta.clone());
            if cut {
                map.insert("metadata_truncated".to_string(), json!(true));
            }
        }
    }
    Ok(out)
}

/// Convert the whole book to a single markdown string (reading order).
pub fn package_to_markdown(pkg: &EpubPackage) -> String {
    book_markdown(
        pkg.title.as_deref(),
        pkg.spine
            .iter()
            .map(|doc| parse_page(&String::from_utf8_lossy(&doc.bytes))),
    )
}

/// The book title as `#`, then each chapter's markdown, `---` between.
pub(crate) fn book_markdown(
    title: Option<&str>,
    chapters: impl Iterator<Item = Vec<HtmlBlock>>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(title) = title {
        parts.push(format!("# {title}"));
    }
    for mut blocks in chapters {
        // Under the book's title, a chapter's headings are one level further
        // down, and a first heading that repeats the title is not written.
        if let Some(title) = title {
            let heading = |b: &HtmlBlock| b.block_type == HtmlBlockType::Heading;
            if let Some(at) = blocks.iter().position(heading) {
                if blocks[at].content.trim().to_lowercase() == title.trim().to_lowercase() {
                    blocks.remove(at);
                }
            }
            for b in blocks.iter_mut().filter(|b| heading(b)) {
                b.heading_level = b.heading_level.saturating_add(1).min(6);
            }
        }
        let md = blocks_to_markdown(&blocks);
        if !md.trim().is_empty() {
            parts.push(md.trim().to_string());
        }
    }
    parts.join("\n\n---\n\n").trim().to_string()
}

#[cfg(test)]
mod book_markdown_tests {
    use super::*;
    use crate::formats::html::common::parse_html_blocks;

    #[test]
    fn chapter_headings_sit_under_the_book_title() {
        let chapter = |html| parse_html_blocks(html);
        let md = book_markdown(
            Some("Book"),
            [
                chapter("<h1>book</h1><p>intro</p>"),
                chapter("<h1>One</h1><h6>deep</h6>"),
            ]
            .into_iter(),
        );
        assert_eq!(md, "# Book\n\n---\n\nintro\n\n---\n\n## One\n\n###### deep");
        // With no title to sit under, levels stay.
        let md = book_markdown(None, [chapter("<h1>One</h1>")].into_iter());
        assert_eq!(md, "# One");
    }
}
