//! An EPUB structured document -> the package metadata and parsed chapters
//! every mode and the markdown read: the inverse of `json.rs`.
//!
//! The file's markdown decodes each chapter as lossy UTF-8 while its chunks
//! use the HTML charset sniffing; the JSON holds the chunks' blocks. The two
//! agree on all 180 fixture chapters (6.4 measurement).

use crate::document::Document;
use crate::formats::html::lower::html_blocks;

use super::extract::Chapter;
use super::package::EpubPackage;

pub(super) fn book(doc: &Document) -> (EpubPackage, Vec<Chapter>) {
    let m = &doc.metadata;
    let c = &m.custom;
    let s = |k: &str| c.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let list = |k: &str| {
        c.get(k)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let toc = c
        .get("toc")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    Some((
                        e.get("title")?.as_str()?.to_string(),
                        e.get("href")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let pkg = EpubPackage {
        skipped_spine_items: list("skipped_spine_items"),
        title: m.title.clone(),
        language: m.language.clone(),
        creator: m.author.clone(),
        identifier: s("identifier"),
        version: s("epub_version"),
        creators: list("creators"),
        identifiers: list("identifiers"),
        publishers: list("publishers"),
        contributors: list("contributors"),
        subjects: list("subjects"),
        languages: list("languages"),
        toc,
        ..EpubPackage::default()
    };
    // A block with no chapter (one an edit inserted) is in the chapter of the
    // block before it, or the first.
    let mut at = doc.annotations.chapters.first().map(|ch| ch.number);
    let placed: Vec<_> = doc
        .blocks
        .iter()
        .map(|b| {
            at = b.common().location.chapter.or(at);
            (at, b)
        })
        .collect();
    let chapters = doc
        .annotations
        .chapters
        .iter()
        .map(|ch| Chapter {
            href: ch.href.clone(),
            navigation: ch.navigation,
            blocks: html_blocks(
                placed
                    .iter()
                    .filter(|(at, _)| *at == Some(ch.number))
                    .map(|&(_, b)| b),
            ),
        })
        .collect();
    (pkg, chapters)
}
