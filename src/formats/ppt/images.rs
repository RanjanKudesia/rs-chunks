//! Image extraction for legacy `.ppt` files.
//!
//! Image bytes live in the optional "Pictures" CFB stream as back-to-back
//! OfficeArtBlip records. The blip store (OfficeArtBStoreContainer, inside
//! the DggContainer of the "PowerPoint Document" stream) lists one FBSE per
//! image whose `foDelay` is the record's byte offset in the Pictures stream.
//! Shapes on a slide reference images through the `Pib` shape property — a
//! 1-based index into the blip store.
//!
//! Slide attribution is positional: SlideContainer records appear in document
//! order, so the nth one is slide n. Notes and masters are skipped, so the
//! ordinal is the slide number a reader would count.

use crate::formats::doc::text_extractor::DocParagraph;
use crate::formats::odraw::{
    blip_hash_name, decode_blip_record_at, decode_fbse_blip, find_record, is_blip_record,
    parse_odraw_header, DecodedBlip, RT_BSTORE_CONTAINER, RT_FBSE,
};

use super::cfb_reader;
use super::records::{
    parse_header, REC_VER_CONTAINER, RT_MAIN_MASTER, RT_NOTES_CONTAINER, RT_SLIDE_CONTAINER,
};

/// One image occurrence in the presentation. `slide_idx` is the 0-based
/// SlideContainer ordinal, or `None` for images recovered from the Pictures
/// stream fallback, where no slide association exists at all.
#[derive(Debug, Clone)]
pub struct PptImage {
    pub hash_name: String,
    pub bytes: Vec<u8>,
    pub slide_idx: Option<usize>,
}

/// Blip-store entries decoded to images (index = 0-based store position).
fn decode_bstore(
    doc_stream: &[u8],
    start: usize,
    end: usize,
    pictures: Option<&[u8]>,
) -> Vec<Option<DecodedBlip>> {
    let Some(bstore) = find_record(doc_stream, start, end, RT_BSTORE_CONTAINER) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    let mut pos = bstore.body_start;
    while let Some((hdr, next)) = parse_odraw_header(doc_stream, pos, bstore.body_end) {
        if next <= pos {
            break;
        }
        let body = &doc_stream[hdr.body_start..hdr.body_end];
        let decoded = if hdr.rec_type == RT_FBSE {
            decode_fbse_blip(body, pictures)
        } else if is_blip_record(hdr.rec_type) {
            decode_blip_record_at(doc_stream, pos)
        } else {
            None
        };
        entries.push(decoded);
        pos = next;
    }
    entries
}

/// Collect `Pib` blip-store references per SlideContainer, in document order.
fn collect_slide_pibs(data: &[u8], start: usize, end: usize, out: &mut Vec<Vec<u32>>) {
    collect_slide_pibs_at(data, start, end, out, 0)
}

/// Depth-capped worker. Container nesting costs 8 bytes a level, so an uncapped
/// descent is a stack-overflow abort (SIGABRT) from a small file — see
/// `odraw::MAX_RECORD_DEPTH`.
/// PIBs inside ONE already-verified slide container body — the live-path
/// counterpart of [`collect_slide_pibs`], which discovers containers by
/// scanning and therefore cannot distinguish live from dead.
fn collect_pibs_in_container(data: &[u8], start: usize, end: usize, out: &mut Vec<u32>) {
    crate::formats::odraw::collect_pib_values(data, start, end, out);
}

fn collect_slide_pibs_at(
    data: &[u8],
    start: usize,
    end: usize,
    out: &mut Vec<Vec<u32>>,
    depth: usize,
) {
    let mut pos = start;
    while let Some((hdr, next)) = parse_header(data, pos, end) {
        if next <= pos {
            break;
        }
        match hdr.rec_type {
            RT_SLIDE_CONTAINER => {
                let mut pibs = Vec::new();
                crate::formats::odraw::collect_pib_values(
                    data,
                    hdr.body_start,
                    hdr.body_end,
                    &mut pibs,
                );
                out.push(pibs);
            }
            RT_NOTES_CONTAINER | RT_MAIN_MASTER => {}
            _ => {
                if hdr.rec_ver == REC_VER_CONTAINER
                    && depth < crate::formats::odraw::MAX_RECORD_DEPTH
                {
                    collect_slide_pibs_at(data, hdr.body_start, hdr.body_end, out, depth + 1);
                }
            }
        }
        pos = next;
    }
}

/// Decode every blip record found by walking the Pictures stream
/// sequentially. Fallback when no slide/blip-store association is possible.
fn decode_pictures_stream(pictures: &[u8]) -> Vec<DecodedBlip> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some((hdr, next)) = parse_odraw_header(pictures, pos, pictures.len()) {
        if next <= pos {
            break;
        }
        if let Some(decoded) = decode_blip_record_at(pictures, pos) {
            out.push(decoded);
        } else if hdr.rec_type == RT_FBSE {
            // Some writers store the FBSE header inline in the Pictures
            // stream with the blip record embedded right after it.
            if let Some(decoded) = decode_fbse_blip(&pictures[hdr.body_start..hdr.body_end], None) {
                out.push(decoded);
            }
        }
        pos = next;
    }
    out
}

/// Extract all slide images from a `.ppt` file. One entry per image
/// occurrence on a slide (master/notes images are excluded); duplicates
/// across slides share the same `hash_name`.
pub fn extract_ppt_images(file_path: &str) -> Result<Vec<PptImage>, String> {
    let bytes = std::fs::read(file_path).map_err(|e| format!("Failed to read .ppt file: {e}"))?;
    extract_ppt_images_bytes(&bytes)
}

pub fn extract_ppt_images_bytes(bytes: &[u8]) -> Result<Vec<PptImage>, String> {
    // One open, two streams. Reading each through the free functions re-parsed
    // the whole CFB directory tree a second time for every image-bearing deck
    // (TECH_DEBT X9).
    let mut cfb = cfb_reader::PptCfb::open(bytes)?;
    let (doc_stream, current_user) = cfb.document_and_current_user()?;
    let pictures = cfb.pictures_stream()?;

    // Liveness first (see persist.rs). Both scans below honour it: a
    // multi-save deck keeps one superseded blip store PER SAVE (22 in
    // poi_47261.ppt, and a whole-stream `find_record` returned the DEAD one at
    // offset 1100 instead of the live store at 201287), and dead
    // SlideContainers otherwise mis-number every image after them.
    let live = super::persist::resolve(&doc_stream, current_user.as_deref());
    let (scan_start, scan_end, live_slides) = match &live {
        super::persist::LiveModel::Persist {
            document_body,
            slide_offsets,
            ..
        } => (document_body.0, document_body.1, Some(slide_offsets)),
        super::persist::LiveModel::Fallback => (0, doc_stream.len(), None),
    };

    let bstore = decode_bstore(&doc_stream, scan_start, scan_end, pictures.as_deref());

    let mut slide_pibs: Vec<Vec<u32>> = Vec::new();
    match live_slides {
        Some(offsets) => {
            // Live, presentation-ordered slide containers only.
            for &off in offsets {
                let mut pibs = Vec::new();
                if let Some((h, _)) = off.and_then(|off| {
                    super::records::parse_header(&doc_stream, off, doc_stream.len())
                }) {
                    collect_pibs_in_container(&doc_stream, h.body_start, h.body_end, &mut pibs);
                }
                slide_pibs.push(pibs);
            }
        }
        None => collect_slide_pibs(&doc_stream, 0, doc_stream.len(), &mut slide_pibs),
    }

    // `collect_slide_pibs` pushes one entry per `RT_SLIDE_CONTAINER` in
    // document order, skipping notes and masters — so `drawing_idx` *is* the
    // slide ordinal, and needs no corroboration.
    //
    // It used to be cross-checked against `extract_slides().len()` and every
    // image dropped to `page_number: null` unless the two agreed. That compared
    // two different things: `extract_slides` is built from the SlideListWithText,
    // which omits a slide carrying no text placeholders. `sample1.ppt` has 20
    // slide containers and 19 SLWT entries, so one text-free slide cost all six
    // of its images their attribution (TECH_DEBT #19).
    let mut out: Vec<PptImage> = Vec::new();
    for (slide_idx, pibs) in slide_pibs.iter().enumerate() {
        for pib in pibs {
            let idx = (*pib as usize).wrapping_sub(1);
            if let Some(Some(decoded)) = bstore.get(idx) {
                out.push(PptImage {
                    hash_name: blip_hash_name(&decoded.bytes, decoded.ext),
                    bytes: decoded.bytes.clone(),
                    slide_idx: Some(slide_idx),
                });
            }
        }
    }

    // Fallback: no slide association was possible at all, but the file does
    // carry pictures — emit them unanchored instead of dropping them.
    if out.is_empty() {
        if let Some(ref pics) = pictures {
            for decoded in decode_pictures_stream(pics) {
                out.push(PptImage {
                    hash_name: blip_hash_name(&decoded.bytes, decoded.ext),
                    bytes: decoded.bytes,
                    slide_idx: None,
                });
            }
        }
    }

    Ok(out)
}

/// Native `(chunks, images)` builder for `.ppt` `_with_images` modes: image
/// chunks first (page_number = slide index + 1), then text chunks, indices
/// renumbered across the combined list. Reuses the `.doc` chunk record type.
pub(super) fn chunk_with_images_impl(
    file_path: &str,
    build: impl FnOnce(Vec<DocParagraph>) -> Vec<crate::formats::doc::structural::ChunkRecord>,
) -> Result<crate::chunk::ChunksWithImages, String> {
    super::structural::validate_ppt_path(file_path)?;
    let bytes = std::fs::read(file_path).map_err(|e| format!("Failed to read .ppt file: {e}"))?;
    chunk_with_images_impl_bytes(&bytes, file_path, build)
}

/// No-filesystem variant of [`chunk_with_images_impl`] (wasm/browser). `source`
/// is the filename recorded in each chunk's `source` metadata field.
pub(super) fn chunk_with_images_impl_bytes(
    bytes: &[u8],
    source: &str,
    build: impl FnOnce(Vec<DocParagraph>) -> Vec<crate::formats::doc::structural::ChunkRecord>,
) -> Result<crate::chunk::ChunksWithImages, String> {
    let file_path = source;
    let (paragraphs, live_total) = super::structural::load_ppt_paragraphs_bytes(bytes)?;
    let paragraphs_for_meta = paragraphs.clone();
    let images = extract_ppt_images_bytes(bytes).unwrap_or_default();
    let text_chunks = build(paragraphs);

    let total = images.len() + text_chunks.len();
    let mut chunk_list: Vec<crate::chunk::Chunk> = Vec::with_capacity(total);
    let mut image_out: crate::chunk::ExtractedImages = Vec::new();

    for (i, img) in images.iter().enumerate() {
        if !image_out.iter().any(|(n, _)| n == &img.hash_name) {
            image_out.push((img.hash_name.clone(), img.bytes.clone()));
        }
        chunk_list.push(crate::chunk::Chunk::new(
            img.hash_name.clone(),
            "image",
            serde_json::json!({
                "source": crate::shared::file_name(file_path),
                "chunk_index": i,
                "total_chunks": total,
                "paragraph_type": "image",
                "heading_level": serde_json::Value::Null,
                "page_number": img.slide_idx.map(|s| s + 1),
                "image_name": img.hash_name,
            }),
        ));
    }

    // Text chunks carry the same slide metadata the plain `chunk` path emits,
    // so a caller does not lose provenance by asking for images (TECH_DEBT #18).
    let deck = super::DeckInfo::of(&paragraphs_for_meta, live_total);
    let offset = images.len();
    for chunk in &text_chunks {
        chunk_list.push(crate::chunk::Chunk::new(
            chunk.content.clone(),
            chunk.content_type,
            deck.chunk_metadata(file_path, chunk, chunk.chunk_index + offset, total),
        ));
    }
    Ok((chunk_list, image_out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::odraw::{FBSE_FO_DELAY_OFFSET, FBSE_HEADER_LEN};

    const PNG_MAGIC: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

    fn record(ver_inst: u16, rec_type: u16, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(&ver_inst.to_le_bytes());
        out.extend_from_slice(&rec_type.to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        out
    }

    fn png_blip_record() -> Vec<u8> {
        let mut body = vec![0u8; 17];
        body.extend_from_slice(&PNG_MAGIC);
        body.extend_from_slice(b"data");
        record(0x6E0 << 4, crate::formats::odraw::RT_BLIP_PNG, &body)
    }

    #[test]
    fn decode_bstore_resolves_delay_stream_blip() {
        let mut pictures = vec![0u8; 4];
        let fo_delay = pictures.len() as u32;
        pictures.extend_from_slice(&png_blip_record());

        let mut fbse = vec![0u8; FBSE_HEADER_LEN];
        fbse[FBSE_FO_DELAY_OFFSET..FBSE_FO_DELAY_OFFSET + 4]
            .copy_from_slice(&fo_delay.to_le_bytes());
        let fbse_rec = record(0, RT_FBSE, &fbse);
        let bstore = record((1 << 4) | 0xF, RT_BSTORE_CONTAINER, &fbse_rec);
        // Wrap in a container so find_record has to descend.
        let dgg = record(0xF, crate::formats::odraw::RT_DGG_CONTAINER, &bstore);

        let entries = decode_bstore(&dgg, 0, dgg.len(), Some(&pictures));
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_some());
        assert_eq!(entries[0].as_ref().unwrap().ext, ".png");
    }

    #[test]
    fn collect_slide_pibs_groups_by_slide_container() {
        // Slide container holding an OPT record with a Pib property.
        let mut opt_body = Vec::new();
        opt_body.extend_from_slice(&0x4104u16.to_le_bytes());
        opt_body.extend_from_slice(&1u32.to_le_bytes());
        let opt = record((1 << 4) | 0x3, crate::formats::odraw::RT_OPT, &opt_body);
        let slide = record(0xF, RT_SLIDE_CONTAINER, &opt);

        let mut pibs = Vec::new();
        collect_slide_pibs(&slide, 0, slide.len(), &mut pibs);
        assert_eq!(pibs, vec![vec![1]]);
    }

    #[test]
    fn decode_pictures_stream_walks_records() {
        let mut stream = png_blip_record();
        stream.extend_from_slice(&png_blip_record());
        let decoded = decode_pictures_stream(&stream);
        assert_eq!(decoded.len(), 2);
    }
}
