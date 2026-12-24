//! DOCX -> the structured document (`crate::document`).
//!
//! Built from DOCX's own parts, never from its markdown: the body through the
//! canonical walker in rich mode, plus properties, styles, numbering,
//! relationships, notes, comments and per-section headers/footers.

mod annotations;
pub(super) use annotations::read_comments;
mod assemble;
mod table;

use std::collections::HashMap;
use std::io::{Cursor, Read};

use crate::document::{Annotations, Document, Revision, SCHEMA};

use super::block_api::parse_docx_blocks_rich;
use super::docx_aux::read_zip_entry;
use super::images_rels::{image_hash_name, parse_rels_targets, resolve_main_part};
use super::to_markdown::parse_rels_xml;

const MAX_PART: u64 = 10 * 1024 * 1024;
/// Images are hashed to name them the way `list_images` does; cap each read.
const MAX_IMAGE: u64 = 64 * 1024 * 1024;

fn rels_path(main: &str) -> (String, String) {
    let (dir, file) = main.rsplit_once('/').unwrap_or(("", main));
    let rels = if dir.is_empty() {
        format!("_rels/{file}.rels")
    } else {
        format!("{dir}/_rels/{file}.rels")
    };
    (dir.to_string(), rels)
}

/// Relationship target -> archive path, relative to the main part's folder.
fn join(dir: &str, target: &str) -> String {
    if let Some(abs) = target.strip_prefix('/') {
        return abs.to_string();
    }
    let mut parts: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for seg in target.split('/') {
        match seg {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            s => parts.push(s),
        }
    }
    parts.join("/")
}

pub(crate) fn document_from_bytes(bytes: &[u8]) -> Result<Document, String> {
    let (mut blocks, pager, section_refs) = parse_docx_blocks_rich(bytes)?;
    let mut archive =
        crate::formats::zip_limits::open(Cursor::new(bytes), "DOCX is not a valid zip archive")?;
    let main = resolve_main_part(&mut archive).unwrap_or_else(|| "word/document.xml".into());
    let (dir, rels) = rels_path(&main);

    let metadata = crate::formats::opc_props::read(&mut archive);
    let styles = super::styles::read(&mut archive);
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

    let mut footnotes = annotations::read_notes(&mut archive, "footnotes");
    let mut endnotes = annotations::read_notes(&mut archive, "endnotes");
    let mut comments = annotations::read_comments(&mut archive);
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
    for (idx, b) in blocks.iter().enumerate() {
        let Some(&id) = anchors.get(&idx) else {
            continue;
        };
        for (notes, refs, end) in [
            (&mut footnotes, &b.footnote_refs, false),
            (&mut endnotes, &b.endnote_refs, true),
        ] {
            for n in notes
                .iter_mut()
                .filter(|n| n.block.is_none() && refs.contains(&n.id))
            {
                n.block = Some(id);
                n.offset = b.notes.as_ref().and_then(|r| {
                    let at = r.at.iter().find(|a| a.0 == end && a.1 == n.id);
                    at.map(|a| a.2)
                });
            }
        }
        if let Some(r) = b.rich.as_deref() {
            for c in comments.iter_mut().filter(|c| r.comments.contains(&c.id)) {
                if !c.blocks.contains(&id) {
                    c.blocks.push(id);
                }
            }
        }
    }
    let (headers, footers) = super::sections::resolve(&mut archive, &main, &section_refs);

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
