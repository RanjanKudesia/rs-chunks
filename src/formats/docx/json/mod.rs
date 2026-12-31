//! DOCX -> the structured document (`crate::document`).
//!
//! Built from DOCX's own parts, never from its markdown: the body through the
//! canonical walker in rich mode, plus properties, styles, numbering,
//! relationships, notes, comments and per-section headers/footers.

mod annotations;
pub(super) use annotations::read_comments;
mod assemble;
mod table;
pub(super) use table::covered;

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};

use crate::document::{Annotations, Document, Revision, SCHEMA};

use super::block_api::{parse_docx_blocks_rich, Walk};
use super::docx_aux::read_zip_entry;
use super::images_rels::{image_hash_name, join, parse_rels_targets, rels_path};
use super::to_markdown::parse_rels_xml;

const MAX_PART: u64 = 10 * 1024 * 1024;
/// Images are hashed to name them the way `list_images` does; cap each read.
const MAX_IMAGE: u64 = 64 * 1024 * 1024;

pub(crate) fn document_from_bytes(bytes: &[u8]) -> Result<Document, String> {
    let Walk {
        mut blocks,
        pager,
        sections: section_refs,
        parts,
        styles,
        numbering: _,
    } = parse_docx_blocks_rich(bytes)?;
    let mut archive =
        crate::formats::zip_limits::open(Cursor::new(bytes), "DOCX is not a valid zip archive")?;
    let (dir, rels) = rels_path(&parts.main);

    let metadata = crate::formats::opc_props::read(&mut archive);
    let links = read_zip_entry(&mut archive, &rels, MAX_PART)
        .ok()
        .flatten()
        .map(|x| parse_rels_xml(&x))
        .unwrap_or_default();

    let mut image_names = HashMap::new();
    let targets = parse_rels_targets(&mut archive, &rels);
    // Many relationships may lead to one part, which is read once.
    let mut read = HashMap::new();
    for (rid, _) in blocks.iter().flat_map(|b| b.images.iter()) {
        if image_names.contains_key(rid) {
            continue;
        }
        let Some(target) = targets.get(rid) else {
            continue;
        };
        let path = join(&dir, target);
        let name = read.entry(path).or_insert_with_key(|path| {
            let mut data = Vec::new();
            let part = archive.by_name(path).ok()?;
            part.take(MAX_IMAGE).read_to_end(&mut data).ok()?;
            image_hash_name(&data, path)
        });
        if let Some(name) = name {
            image_names.insert(rid.clone(), name.clone());
        }
    }

    let (pagination, _) = super::page_estimate::apply(&mut blocks, pager.pagination());
    let sections = 1 + blocks.iter().filter(|b| b.section_break).count();
    let ctx = assemble::Ctx {
        styles: &styles,
        links: &links,
        image_names: &image_names,
        multi_section: sections > 1,
    };
    let (out, anchors) = assemble::build(&blocks, &ctx);

    let mut footnotes = annotations::read_notes(&mut archive, &parts, &styles, "footnotes");
    let mut endnotes = annotations::read_notes(&mut archive, &parts, &styles, "endnotes");
    let mut comments = annotations::read_comments(&mut archive, &parts, &styles);
    let revisions = blocks
        .iter()
        .enumerate()
        .flat_map(|(idx, b)| {
            let block = anchors.get(&idx).copied();
            b.rich
                .iter()
                .flat_map(|r| &r.revisions)
                .map(move |r| Revision { block, ..r.clone() })
        })
        .collect();
    // Each note's place in its list, by id, so a reference finds its note
    // without a search.
    let (foot, end) = (
        by_id(footnotes.iter().map(|n| &n.id)),
        by_id(endnotes.iter().map(|n| &n.id)),
    );
    let comment_ids = by_id(comments.iter().map(|c| &c.id));
    let mut covered = HashSet::new();
    for (idx, b) in blocks.iter().enumerate() {
        let Some(&id) = anchors.get(&idx) else {
            continue;
        };
        // Where each note is referred to in this block's text.
        let mut offsets: HashMap<(bool, &str), usize> = HashMap::new();
        for (end, note, at) in b.notes.iter().flat_map(|r| &r.at) {
            offsets.entry((*end, note.as_str())).or_insert(*at);
        }
        for (notes, listed, refs, end) in [
            (&mut footnotes, &foot, &b.footnote_refs, false),
            (&mut endnotes, &end, &b.endnote_refs, true),
        ] {
            for &i in refs.iter().filter_map(|r| listed.get(r)).flatten() {
                let n = &mut notes[i];
                if n.block.is_none() {
                    n.block = Some(id);
                    n.offset = offsets.get(&(end, n.id.as_str())).copied();
                }
            }
        }
        if let Some(r) = b.rich.as_deref() {
            for &i in r
                .comments
                .iter()
                .filter_map(|c| comment_ids.get(c))
                .flatten()
            {
                if covered.insert((i, id)) {
                    comments[i].blocks.push(id);
                }
            }
        }
    }
    let (headers, footers) =
        super::sections::resolve(&mut archive, &parts.main, &styles, &section_refs);

    Ok(Document {
        schema: SCHEMA.into(),
        format: "docx".into(),
        metadata,
        pagination: Some(pagination),
        blocks: out,
        annotations: Annotations {
            footnotes,
            endnotes,
            comments,
            revisions,
            headers,
            footers,
            ..Annotations::default()
        },
    })
}

/// The places of each id in its list.
fn by_id<'a>(ids: impl Iterator<Item = &'a String>) -> HashMap<String, Vec<usize>> {
    let mut out: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, id) in ids.enumerate() {
        out.entry(id.clone()).or_default().push(i);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::join;

    #[test]
    fn relationship_targets_resolve_against_the_part_folder() {
        assert_eq!(join("word", "media/image1.png"), "word/media/image1.png");
        assert_eq!(join("word", "../media/a.png"), "media/a.png");
        assert_eq!(join("word", "/word/media/b.png"), "word/media/b.png");
    }
}
