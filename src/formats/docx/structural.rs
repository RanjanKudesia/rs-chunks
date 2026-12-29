//! DOCX structural/default mode: entry points.
//!
//! The implementation lives in focused sibling modules — `structural_model`
//! (constants, element model, parsing), `structural_build` /
//! `structural_build_images` (chunk assembly), `structural_text` (splitting)
//! and `docx_aux` (notes/zip helpers). This module keeps the two entry points
//! and re-exports the helpers other DOCX modes use.

use super::structural_build::build_chunks_from_elements;
use super::structural_build_images::build_chunks_from_elements_with_images;
use super::structural_model::{document_from_source, flag_truncated};

/// Native entry: parse + structural/default chunking → public chunks.
pub(super) fn chunk(src: super::source::Source) -> Vec<crate::chunk::Chunk> {
    let parsed = document_from_source(src);
    let recs = build_chunks_from_elements(
        parsed.elements,
        &parsed.doc_metadata,
        &parsed.footnote_map,
        &parsed.endnote_map,
    );
    let mut chunks: Vec<_> = recs
        .into_iter()
        .map(|c| crate::chunk::Chunk::new(c.content, c.content_type.as_str(), c.metadata))
        .collect();
    flag_truncated(&mut chunks, parsed.running_cut);
    chunks
}

pub(super) fn chunk_with_images(bytes: &[u8]) -> Result<crate::chunk::ChunksWithImages, String> {
    let (mut archive, image_rids_map) = super::common::open_docx_archive_with_rids(bytes)?;
    let mut src = super::source::Source::from_bytes(bytes, super::source::Needs::Structural)?;
    let pages = super::page_keys::number(&mut src.blocks, src.estimate.take());
    let hidden = super::common::hidden_ids(&src.blocks);
    let parsed = document_from_source(src);
    let mut image_out = Vec::new();
    let combined = build_chunks_from_elements_with_images(
        parsed.elements,
        &parsed.doc_metadata,
        &parsed.footnote_map,
        &parsed.endnote_map,
        &image_rids_map,
        &mut archive,
        &mut image_out,
    );
    let mut chunks: Vec<_> = combined
        .into_iter()
        .map(|c| crate::chunk::Chunk::new(c.content, c.content_type.as_str(), c.metadata))
        .collect();
    super::common::mark_hidden(&mut chunks, &hidden);
    pages.put(&mut chunks);
    flag_truncated(&mut chunks, parsed.running_cut);
    Ok((chunks, image_out))
}
