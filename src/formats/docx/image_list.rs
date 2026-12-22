//! Every image a walker block holds, and extracting one by relationship id.
//!
//! `DocxBlock.image_rid` / `image_alt` keep only a paragraph's FIRST drawing.
//! Every reader that used them lost the later images in a paragraph — and all
//! of them when the first was an unrenderable `.wmf`/`.emf` (#13). The default
//! chunker was fixed at the time; markdown, section and semantic were not, so
//! `poi_VariousPictures.docx` returned 2 images from five modes and 0 from
//! those three. They all read slots from here now.

use std::collections::HashMap;
use std::io::{Read, Seek};

use zip::ZipArchive;

use super::block_model::DocxBlock;
use super::images_rels::image_hash_name;

/// `(relationship id, alt text)` for each image in `b`, in document order.
/// Each blip carries its own drawing's alt, falling back to the paragraph's.
/// A drawing with no resolvable blip (a chart, a shape) is still one slot, so
/// it keeps its placeholder.
pub(super) fn image_slots(b: &DocxBlock) -> Vec<(Option<String>, Option<String>)> {
    if b.images.is_empty() {
        return if b.has_drawing {
            vec![(b.image_rid.clone(), b.image_alt.clone())]
        } else {
            Vec::new()
        };
    }
    b.images
        .iter()
        .map(|(rid, alt)| {
            (
                Some(rid.clone()),
                alt.clone().or_else(|| b.image_alt.clone()),
            )
        })
        .collect()
}

/// Read the image behind `rid`, add it to `out` once, and return the name it
/// is published under. `None` when the relationship or part is missing, or
/// the format is one the engine does not extract (`.wmf`, `.emf`, `.pict`).
pub(super) fn extract_named<R: Read + Seek>(
    rid: &str,
    image_rids_map: &HashMap<String, String>,
    archive: &mut ZipArchive<R>,
    out: &mut crate::chunk::ExtractedImages,
) -> Option<String> {
    let zip_path = image_rids_map.get(rid)?;
    let mut bytes = Vec::new();
    archive
        .by_name(zip_path)
        .ok()?
        .read_to_end(&mut bytes)
        .ok()?;
    let name = image_hash_name(&bytes, zip_path)?;
    if !out.iter().any(|(n, _)| n == &name) {
        out.push((name.clone(), bytes));
    }
    Some(name)
}
