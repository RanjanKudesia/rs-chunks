//! EPUB -> the structured document (`crate::document`): each spine document
//! is a chapter whose blocks are built as HTML's are (`location.chapter`),
//! `annotations.chapters` records each chapter's `href` and whether it is the
//! book's navigation, and the package's Dublin Core metadata fills
//! `metadata` — the lists verbatim in `custom`, as chunk metadata reports
//! them.

use serde_json::json;

use crate::document::{Chapter, Document, Metadata, SCHEMA};
use crate::formats::html::json::Builder;

use super::extract::chapters_of;
use super::package::EpubPackage;

pub(crate) fn document(pkg: &EpubPackage) -> Document {
    let mut b = Builder::default();
    let mut chapters = Vec::new();
    for (i, c) in chapters_of(pkg).into_iter().enumerate() {
        let number = i as u32 + 1;
        b.push(&c.blocks, Some(number));
        chapters.push(Chapter {
            number,
            href: c.href,
            navigation: c.navigation,
        });
    }
    let mut metadata = Metadata {
        title: pkg.title.clone(),
        author: pkg.creator.clone(),
        language: pkg.language.clone(),
        keywords: pkg.subjects.clone(),
        ..Metadata::default()
    };
    let custom = json!({
        "identifier": pkg.identifier,
        "epub_version": pkg.version,
        "creators": pkg.creators,
        "identifiers": pkg.identifiers,
        "publishers": pkg.publishers,
        "contributors": pkg.contributors,
        "subjects": pkg.subjects,
        "languages": pkg.languages,
        "toc": pkg.toc.iter().map(|(t, h)| json!({ "title": t, "href": h })).collect::<Vec<_>>(),
        "skipped_spine_items": pkg.skipped_spine_items,
    });
    if let serde_json::Value::Object(map) = custom {
        metadata.custom = map;
    }
    let mut doc = Document {
        schema: SCHEMA.into(),
        format: "epub".into(),
        metadata,
        pagination: None,
        blocks: b.out,
        annotations: Default::default(),
    };
    doc.annotations.chapters = chapters;
    doc
}
