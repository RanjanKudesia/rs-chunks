//! What a DOCX chunk mode or the markdown renderer reads: the block list plus
//! the package facts that live outside the body. Built once per call.
//!
//! It is the seam of the JSON-first design: today it is built from the file
//! (the fast walker + side reads of the package); `chunk_document` builds the same
//! `Source` from a JSON document. The modes never know which.

use std::collections::{HashMap, HashSet};
use std::io::Cursor;

use zip::ZipArchive;

use super::block_model::{DocxBlock, PageBreakSignal};
use crate::document::HeaderFooter;

use super::docx_aux::{extract_notes_map, hidden_notes, read_zip_entry};
use super::structural_model::MAX_DOCX_AUX_XML_BYTES as MAX_AUX_XML_BYTES;

pub(super) struct Source {
    pub blocks: Vec<DocxBlock>,
    /// Set for a file with no saved layout, whose `DocxBlock::page` is then an
    /// estimate: what ended each page (`page_estimate`).
    pub estimate: Option<Vec<PageBreakSignal>>,
    pub aux: Aux,
}

/// Package facts outside the body. Only what a consumer asked for is read
/// ([`Needs`]): a mode that never used the footnotes must not start paying
/// for them — or start failing on an oversized `footnotes.xml`.
#[derive(Debug, Default)]
pub(super) struct Aux {
    pub footnotes: HashMap<String, String>,
    pub endnotes: HashMap<String, String>,
    /// Structural `document_metadata`: the first section's default header /
    /// footer — the running header a reader sees, and the same text as the
    /// JSON's `annotations.headers`. (Was: whichever `word/header*` part came
    /// first in the zip, which could be a header Word never shows.)
    pub header_text: Option<String>,
    pub footer_text: Option<String>,
    /// The header or footer above holds hidden text.
    pub running_hidden: bool,
    /// The ids of the footnotes, and of the endnotes, that do.
    pub hidden_footnotes: HashSet<String>,
    pub hidden_endnotes: HashSet<String>,
    /// Markdown: hyperlink relationship id -> URL.
    pub hyperlinks: HashMap<String, String>,
    /// Markdown's `> header` line: every header of every section, in document
    /// order, deduped, joined with " | " — the JSON's `annotations.headers`.
    pub md_header: String,
    /// Markdown: every footer, joined as the headers are.
    pub md_footer: String,
    /// Markdown: the reviewers' comments, as `(author, text)`.
    pub md_comments: Vec<(Option<String>, String)>,
}

/// Which side reads a consumer needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Needs {
    /// section, sentence, page_aware, sliding_window.
    Blocks,
    /// semantic: blocks with Word's list numbering (its list prefixes).
    BlocksNumbered,
    /// default / structural: notes, first header/footer, media count.
    Structural,
    /// get_markdown: notes, hyperlinks, header line.
    Markdown,
}

impl Source {
    pub fn from_bytes(bytes: &[u8], needs: Needs) -> Result<Source, String> {
        let mut archive = crate::formats::zip_limits::open(
            Cursor::new(bytes),
            "DOCX is not a valid zip archive",
        )?;
        let numbered = matches!(needs, Needs::BlocksNumbered | Needs::Markdown);
        let (mut blocks, pager, section_refs) =
            super::block_api::blocks_from_archive(&mut archive, false, numbered)?;
        if needs != Needs::Markdown {
            let mut numbering = None;
            super::provenance::assign_ids(&mut blocks, |b| match &b.number {
                Some(n) => n.ordered,
                None => super::numbering::is_ordered(
                    numbering.get_or_insert_with(|| super::block_api::read_numbering(&mut archive)),
                    b.num_id.filter(|&id| id != 0),
                    b.heading_style.as_deref(),
                ),
            });
        }
        let mut aux = Aux::default();
        if matches!(needs, Needs::Structural | Needs::Markdown) {
            let notes = |archive: &mut ZipArchive<Cursor<&[u8]>>,
                         part: &str,
                         styles: &super::styles::Styles,
                         tag: &str| {
                read_zip_entry(archive, part, MAX_AUX_XML_BYTES).map(|x| {
                    x.as_deref()
                        .map(|x| (extract_notes_map(x, tag), hidden_notes(x, tag, styles)))
                        .unwrap_or_default()
                })
            };
            let styles = super::styles::read(&mut archive);
            let mut read = |kind: &str, fallback: &str, tag: &str| {
                let part = super::images_rels::related_part(&mut archive, kind, fallback);
                notes(&mut archive, &part, &styles, tag)
            };
            (aux.footnotes, aux.hidden_footnotes) =
                read("footnotes", "word/footnotes.xml", "footnote")?;
            (aux.endnotes, aux.hidden_endnotes) = read("endnotes", "word/endnotes.xml", "endnote")?;
        }
        match needs {
            Needs::Blocks | Needs::BlocksNumbered => {}
            Needs::Structural => {
                let (headers, footers) = read_sections(&mut archive, &section_refs);
                aux.header_text = running(&headers);
                aux.footer_text = running(&footers);
                aux.running_hidden = running_hidden(&headers) || running_hidden(&footers);
            }
            Needs::Markdown => {
                let (_, rels) = super::images_rels::rels_path(&main_part(&mut archive));
                let rels = read_zip_entry(&mut archive, &rels, MAX_AUX_XML_BYTES)?;
                aux.hyperlinks = rels
                    .as_deref()
                    .map(super::to_markdown::parse_rels_xml)
                    .unwrap_or_default();
                let (headers, footers) = read_sections(&mut archive, &section_refs);
                aux.md_header = header_line(&headers);
                aux.md_footer = header_line(&footers);
                aux.md_comments = comment_lines(&super::json::read_comments(&mut archive));
            }
        }
        let (_, estimate) = super::page_estimate::apply(&mut blocks, pager.pagination());
        Ok(Source {
            blocks,
            estimate,
            aux,
        })
    }
}

fn read_sections(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    refs: &[super::sections::SectionRefs],
) -> (Vec<HeaderFooter>, Vec<HeaderFooter>) {
    let main = main_part(archive);
    super::sections::resolve(archive, &main, refs)
}

fn main_part(archive: &mut ZipArchive<Cursor<&[u8]>>) -> String {
    super::images_rels::resolve_main_part(archive).unwrap_or_else(|| "word/document.xml".into())
}

/// The first section's default header or footer, if it has one.
pub(super) fn running(parts: &[HeaderFooter]) -> Option<String> {
    parts
        .iter()
        .find(|h| h.kind == "default" && h.section.unwrap_or(1) == 1)
        .map(|h| h.text.clone())
}

pub(crate) fn comment_lines(
    comments: &[crate::document::Comment],
) -> Vec<(Option<String>, String)> {
    comments
        .iter()
        .map(|c| (c.author.clone(), c.text.clone()))
        .collect()
}

/// Whether the header or footer [`running`] picks holds hidden text.
pub(super) fn running_hidden(parts: &[HeaderFooter]) -> bool {
    parts
        .iter()
        .find(|h| h.kind == "default" && h.section.unwrap_or(1) == 1)
        .is_some_and(|h| h.hidden)
}

/// Markdown's header (or footer) line: every one, in document order, deduped.
pub(crate) fn header_line(headers: &[HeaderFooter]) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for h in headers {
        if !parts.contains(&h.text.as_str()) {
            parts.push(&h.text);
        }
    }
    parts.join(" | ")
}
