//! DOCX structural/default mode: entry points.
//!
//! The implementation lives in focused sibling modules — `structural_model`
//! (constants, element model, parsing), `structural_build` /
//! `structural_build_images` (chunk assembly), `structural_text` (splitting)
//! and `docx_aux` (notes/zip helpers). This module keeps the two entry points
//! and re-exports the helpers other DOCX modes use.

use super::block_model::PageBreakSignal;
pub(super) use super::docx_aux::read_zip_entry;
use super::page_aware::page_break_signal_str;
use super::page_estimate::end_of;
use super::structural_build::build_chunks_from_elements;
use super::structural_build_images::build_chunks_from_elements_with_images;
use super::structural_model::document_from_source;

/// The mark `page_aware` puts on an estimated page number.
fn mark_estimated(chunks: &mut [crate::chunk::Chunk], ends: Option<&[PageBreakSignal]>) {
    let Some(ends) = ends else { return };
    for c in chunks {
        let Some(page) = c.metadata["page_number"].as_u64() else {
            continue;
        };
        let mark = page_break_signal_str(end_of(ends, page as usize));
        c.metadata["page_break_type"] = mark.into();
    }
}

/// Native entry: parse + structural/default chunking → public chunks.
pub(super) fn chunk(mut src: super::source::Source) -> Vec<crate::chunk::Chunk> {
    let ends = src.estimate.take();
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
    mark_estimated(&mut chunks, ends.as_deref());
    chunks
}

pub(super) fn chunk_with_images(bytes: &[u8]) -> Result<crate::chunk::ChunksWithImages, String> {
    let (mut archive, image_rids_map) = super::common::open_docx_archive_with_rids(bytes)?;
    let mut src = super::source::Source::from_bytes(bytes, super::source::Needs::Structural)?;
    let hidden = super::common::hidden_ids(&src.blocks);
    let ends = src.estimate.take();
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
    mark_estimated(&mut chunks, ends.as_deref());
    super::common::mark_hidden(&mut chunks, &hidden);
    Ok((chunks, image_out))
}
