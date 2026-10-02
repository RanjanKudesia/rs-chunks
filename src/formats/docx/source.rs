//! What a DOCX chunk mode or the markdown renderer reads: the block list plus
//! the package facts that live outside the body. Built once per call.
//!
//! It is the seam of the JSON-first design: today it is built from the file
//! (the fast walker + side reads of the package); `chunk_json` builds the same
//! `Source` from a JSON document. The modes never know which.

use std::collections::HashMap;
use std::io::Cursor;

use zip::ZipArchive;

use super::block_model::DocxBlock;
use super::docx_aux::{count_prefixed_entries, extract_notes_map, extract_text_from_xml, read_first_prefixed_entry, read_zip_entry};
use super::structural_model::MAX_DOCX_AUX_XML_BYTES as MAX_AUX_XML_BYTES;

pub(super) struct Source {
    pub blocks: Vec<DocxBlock>,
    pub aux: Aux,
}

/// Package facts outside the body. Only what a consumer asked for is read
/// ([`Needs`]): a mode that never used the footnotes must not start paying
/// for them — or start failing on an oversized `footnotes.xml`.
#[derive(Debug, Default)]
pub(super) struct Aux {
    pub footnotes: HashMap<String, String>,
    pub endnotes: HashMap<String, String>,
    /// Structural `document_metadata`: text of the first `word/header*` /
    /// `word/footer*` part in zip order (`None` when there is none).
    pub header_text: Option<String>,
    pub footer_text: Option<String>,
    /// Structural `document_metadata.image_count`: entries under `word/media/`.
    pub media_count: usize,
    /// Markdown: hyperlink relationship id -> URL.
    pub hyperlinks: HashMap<String, String>,
    /// Markdown's `> header` line: every header the rels reference, deduped,
    /// joined with " | ".
    pub md_header: String,
}

/// Which side reads a consumer needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Needs {
    /// section, semantic, sentence, page_aware, sliding_window.
    Blocks,
    /// default / structural: notes, first header/footer, media count.
    Structural,
    /// get_markdown: notes, hyperlinks, header line.
    Markdown,
}

impl Source {
    pub fn from_bytes(bytes: &[u8], needs: Needs) -> Result<Source, String> {
        let mut archive =
            ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("DOCX is not a valid zip archive: {e}"))?;
        let (blocks, _) = super::block_api::blocks_from_archive(&mut archive, false)?;
        let mut aux = Aux::default();
        if needs != Needs::Blocks {
            let notes = |archive: &mut ZipArchive<Cursor<&[u8]>>, part: &str, tag: &str| {
                read_zip_entry(archive, part, MAX_AUX_XML_BYTES)
                    .map(|x| x.as_deref().map(|x| extract_notes_map(x, tag)).unwrap_or_default())
            };
            aux.footnotes = notes(&mut archive, "word/footnotes.xml", "footnote")?;
            aux.endnotes = notes(&mut archive, "word/endnotes.xml", "endnote")?;
        }
        match needs {
            Needs::Blocks => {}
            Needs::Structural => {
                let header = read_first_prefixed_entry(&mut archive, "word/header", MAX_AUX_XML_BYTES)?;
                let footer = read_first_prefixed_entry(&mut archive, "word/footer", MAX_AUX_XML_BYTES)?;
                aux.media_count = count_prefixed_entries(&mut archive, "word/media/")?;
                aux.header_text = header.and_then(|x| extract_text_from_xml(&x).ok());
                aux.footer_text = footer.and_then(|x| extract_text_from_xml(&x).ok());
            }
            Needs::Markdown => {
                let rels = read_zip_entry(&mut archive, "word/_rels/document.xml.rels", MAX_AUX_XML_BYTES)?;
                let (hyperlinks, header_paths) =
                    rels.as_deref().map(super::to_markdown::parse_rels_xml).unwrap_or_default();
                aux.hyperlinks = hyperlinks;
                let mut parts: Vec<String> = Vec::new();
                for path in &header_paths {
                    if let Ok(Some(xml)) = read_zip_entry(&mut archive, path, MAX_AUX_XML_BYTES) {
                        let t = extract_text_from_xml(&xml).unwrap_or_default();
                        if !t.is_empty() && !parts.contains(&t) {
                            parts.push(t);
                        }
                    }
                }
                aux.md_header = parts.join(" | ");
            }
        }
        Ok(Source { blocks, aux })
    }
}
