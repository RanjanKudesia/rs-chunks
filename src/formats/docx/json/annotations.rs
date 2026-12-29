//! Comments, footnotes and endnotes: the parts of a DOCX that annotate the
//! body rather than belong to it. Anchoring each one to the block that
//! references it happens in `assemble`, where block ids exist.

use std::collections::HashMap;
use std::io::{Read, Seek};

use zip::ZipArchive;

use crate::document::{Comment, Note};

use super::super::docx_aux::{
    extract_notes_map, extract_text_from_xml, first_tag_attr, hidden_notes, holds_hidden,
    read_zip_entry,
};
use super::super::images_rels::related_part;

const MAX_PART: u64 = 10 * 1024 * 1024;

fn part<R: Read + Seek>(archive: &mut ZipArchive<R>, name: &str) -> Option<String> {
    read_zip_entry(archive, name, MAX_PART).ok().flatten()
}

/// Notes in numeric id order. Word's separator entries are already excluded
/// by `extract_notes_map`, which the chunking modes use too — so JSON and
/// chunks can never disagree about what a footnote says.
pub(super) fn read_notes<R: Read + Seek>(archive: &mut ZipArchive<R>, which: &str) -> Vec<Note> {
    let (path, tag) = match which {
        "footnotes" => ("word/footnotes.xml", "footnote"),
        _ => ("word/endnotes.xml", "endnote"),
    };
    let path = related_part(archive, which, path);
    let Some(xml) = part(archive, &path) else {
        return Vec::new();
    };
    let styles = super::super::styles::read(archive);
    let hidden = hidden_notes(&xml, tag, &styles);
    let mut notes: Vec<Note> = extract_notes_map(&xml, tag)
        .into_iter()
        .map(|(id, text)| Note {
            hidden: hidden.contains(&id),
            id,
            text,
            block: None,
            offset: None,
        })
        .collect();
    notes.sort_by_key(|n| n.id.parse::<i64>().unwrap_or(i64::MAX));
    notes
}

/// Each `<w:comment>` element, as its raw XML block.
fn comment_blocks(xml: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = xml[cursor..].find("<w:comment ") {
        let start = cursor + rel;
        let Some(len) = xml[start..].find("</w:comment>") else {
            break;
        };
        let end = start + len + "</w:comment>".len();
        out.push(&xml[start..end]);
        cursor = end;
    }
    out
}

/// The `w14:paraId` of a comment's LAST paragraph. commentsExtended.xml keys
/// its thread records by that id — not by the comment's own `w:id`, which is a
/// separate numbering space. Matching the two finds nothing, silently.
fn last_para_id(block: &str) -> Option<String> {
    let at = block.rfind("<w:p ")?;
    first_tag_attr(&block[at..], "w14:paraId")
}

/// `paraId -> (parent paraId, done)` from commentsExtended.xml.
fn thread_records(xml: &str) -> HashMap<String, (Option<String>, bool)> {
    let mut out = HashMap::new();
    let mut cursor = 0;
    while let Some(rel) = xml[cursor..].find("<w15:commentEx ") {
        let start = cursor + rel;
        let end = xml[start..].find('>').map_or(xml.len(), |i| start + i + 1);
        let tag = &xml[start..end];
        if let Some(pid) = first_tag_attr(tag, "w15:paraId") {
            let parent = first_tag_attr(tag, "w15:paraIdParent");
            let done = first_tag_attr(tag, "w15:done").is_some_and(|d| d == "1" || d == "true");
            out.insert(pid, (parent, done));
        }
        cursor = end;
    }
    out
}

pub(in crate::formats::docx) fn read_comments<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> Vec<Comment> {
    let path = related_part(archive, "comments", "word/comments.xml");
    let Some(xml) = part(archive, &path) else {
        return Vec::new();
    };
    let extended = related_part(archive, "commentsExtended", "word/commentsExtended.xml");
    let styles = super::super::styles::read(archive);
    let threads = part(archive, &extended)
        .map(|x| thread_records(&x))
        .unwrap_or_default();

    let mut para_to_id: HashMap<String, String> = HashMap::new();
    let mut comments = Vec::new();
    for block in comment_blocks(&xml) {
        let Some(id) = first_tag_attr(block, "w:id") else {
            continue;
        };
        let para = last_para_id(block);
        if let Some(p) = &para {
            para_to_id.insert(p.clone(), id.clone());
        }
        // `w:annotationRef` marks where the balloon's number glyph is drawn;
        // it has no `w:t`, so the text extraction below never includes it.
        let text = extract_text_from_xml(block)
            .unwrap_or_default()
            .trim()
            .to_string();
        comments.push((
            para,
            Comment {
                id,
                author: first_tag_attr(block, "w:author").filter(|s| !s.is_empty()),
                initials: first_tag_attr(block, "w:initials").filter(|s| !s.is_empty()),
                date: first_tag_attr(block, "w:date").filter(|s| !s.is_empty()),
                text,
                hidden: holds_hidden(block, &styles),
                ..Comment::default()
            },
        ));
    }

    comments
        .into_iter()
        .map(|(para, mut c)| {
            if let Some((parent_para, done)) = para.as_ref().and_then(|p| threads.get(p)) {
                c.resolved = *done;
                c.parent = parent_para
                    .as_ref()
                    .and_then(|pp| para_to_id.get(pp))
                    .cloned();
            }
            c
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_thread_by_para_id_not_by_comment_id() {
        // corpus_comments.docx shape: comment 2 replies to comment 1.
        let comments = r#"<w:comments>
          <w:comment w:id="1" w:author="Ana" w:date="2024-01-01T00:00:00Z" w:initials="A"><w:p w14:paraId="11111111"><w:r><w:annotationRef/></w:r><w:r><w:t>Needs review</w:t></w:r></w:p></w:comment>
          <w:comment w:id="2" w:author="Bo"><w:p w14:paraId="22222222"><w:r><w:t>Agreed</w:t></w:r></w:p></w:comment>
        </w:comments>"#;
        let ext = r#"<w15:commentsEx>
          <w15:commentEx w15:paraId="11111111" w15:done="0"/>
          <w15:commentEx w15:paraId="22222222" w15:paraIdParent="11111111" w15:done="1"/>
        </w15:commentsEx>"#;
        let threads = thread_records(ext);
        let blocks = comment_blocks(comments);
        assert_eq!(blocks.len(), 2);
        assert_eq!(last_para_id(blocks[1]).as_deref(), Some("22222222"));
        assert_eq!(threads["22222222"].0.as_deref(), Some("11111111"));
        assert!(threads["22222222"].1);
        assert_eq!(
            extract_text_from_xml(blocks[0]).unwrap().trim(),
            "Needs review"
        );
    }
}
