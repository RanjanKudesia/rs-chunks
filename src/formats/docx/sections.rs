//! Running headers and footers, per section and per page type.
//!
//! Each `<w:sectPr>` — inline in a paragraph's `pPr` (ending that section) or
//! the final one as a direct child of `<w:body>` — may declare up to three
//! headers and three footers: `default`, `first` and `even`. Whether `first`
//! and `even` are ever DISPLAYED is a separate switch: `<w:titlePg/>` on the
//! section, and `<w:evenAndOddHeaders/>` in settings.xml. Three fixtures carry
//! an `even` header in a document that never turns the switch on, so those are
//! reported with `unused: true` rather than presented as live.
//!
//! Only what a section itself declares is reported. Word inherits a missing
//! reference from the previous section; synthesising those copies would
//! duplicate text the file contains once.

use std::collections::HashMap;
use std::io::{Read, Seek};

use quick_xml::events::Event;
use quick_xml::Reader;
use zip::ZipArchive;

use crate::shared::{repeated, MAX_REPEATED_BYTES};

use crate::document::HeaderFooter;

use super::docx_aux::{extract_text_from_xml, holds_hidden, read_zip_entry};
use super::images_rels::parse_rels_targets;

const MAX_PART: u64 = 10 * 1024 * 1024;

#[derive(Debug, Default, Clone)]
pub(crate) struct SectionRefs {
    title_pg: bool,
    headers: Vec<(String, String)>,
    footers: Vec<(String, String)>,
}

fn attr(e: &quick_xml::events::BytesStart<'_>, local: &[u8]) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        let k = a.key.as_ref();
        (k.rsplit(|b| *b == b':').next() == Some(local)).then(|| crate::entities::decode_attr(&a))
    })
}

/// An on/off element: present means on, unless `w:val` says false.
fn switched_on(e: &quick_xml::events::BytesStart<'_>) -> bool {
    !matches!(attr(e, b"val").as_deref(), Some("0" | "false" | "off"))
}

/// Collects every section's header/footer references and title-page switch
/// while the canonical walker streams the body — the body is read once, not
/// a second time just to find its `<w:sectPr>`s (that re-read cost +15% on
/// the Word corpus).
#[derive(Debug, Default)]
pub(crate) struct SectionScan {
    done: Vec<SectionRefs>,
    cur: Option<SectionRefs>,
}

impl SectionScan {
    /// A Start (`empty: false`) or Empty (`empty: true`) element.
    pub(crate) fn element(&mut self, e: &quick_xml::events::BytesStart<'_>, empty: bool) {
        match e.local_name().as_ref() {
            // A self-closing `<w:sectPr/>` is still a section, and gets no End
            // event. Treating it as an open section would let the NEXT one
            // overwrite it and shift every later section number by one.
            b"sectPr" if empty => self.done.push(SectionRefs::default()),
            b"sectPr" => self.cur = Some(SectionRefs::default()),
            b"titlePg" => {
                if let Some(s) = self.cur.as_mut() {
                    s.title_pg = switched_on(e);
                }
            }
            name @ (b"headerReference" | b"footerReference") => {
                if let (Some(s), Some(rid)) = (self.cur.as_mut(), attr(e, b"id")) {
                    let kind = attr(e, b"type").unwrap_or_else(|| "default".into());
                    if name == b"headerReference" {
                        s.headers.push((kind, rid));
                    } else {
                        s.footers.push((kind, rid));
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn end(&mut self, local_name: &[u8]) {
        if local_name == b"sectPr" {
            if let Some(s) = self.cur.take() {
                self.done.push(s);
            }
        }
    }

    pub(crate) fn finish(mut self) -> Vec<SectionRefs> {
        if let Some(s) = self.cur.take() {
            self.done.push(s);
        }
        self.done
    }
}

#[cfg(test)]
fn scan_sections(xml: &str) -> Vec<SectionRefs> {
    let mut reader = Reader::from_str(xml);
    let mut scan = SectionScan::default();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => scan.element(&e, false),
            Ok(Event::Empty(e)) => scan.element(&e, true),
            Ok(Event::End(e)) => scan.end(e.local_name().as_ref()),
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    scan.finish()
}

fn even_and_odd<R: Read + Seek>(archive: &mut ZipArchive<R>) -> bool {
    let Some(xml) = read_zip_entry(archive, "word/settings.xml", MAX_PART)
        .ok()
        .flatten()
    else {
        return false;
    };
    let mut reader = Reader::from_str(&xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e))
                if e.local_name().as_ref() == b"evenAndOddHeaders" =>
            {
                return switched_on(&e)
            }
            Ok(Event::Eof) | Err(_) => return false,
            _ => {}
        }
    }
}

/// `(headers, footers)` across every section, in document order, from the
/// references the walker collected.
pub(crate) fn resolve<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    main_part: &str,
    sections: &[SectionRefs],
) -> (Vec<HeaderFooter>, Vec<HeaderFooter>) {
    if sections
        .iter()
        .all(|s| s.headers.is_empty() && s.footers.is_empty())
    {
        return (Vec::new(), Vec::new());
    }
    let (dir, file) = main_part.rsplit_once('/').unwrap_or(("", main_part));
    let rels_path = if dir.is_empty() {
        format!("_rels/{file}.rels")
    } else {
        format!("{dir}/_rels/{file}.rels")
    };
    let rels = parse_rels_targets(archive, &rels_path);
    let odd_even = even_and_odd(archive);

    // Any number of sections may name one part: it is read once, and the
    // copies of its text come out of the same allowance as a table cell's.
    let styles = super::styles::read(archive);
    let mut texts: HashMap<String, Option<(String, bool)>> = HashMap::new();
    let mut budget = MAX_REPEATED_BYTES;
    let mut resolve =
        |refs: &[(String, String)], idx: usize, title_pg: bool| -> Vec<HeaderFooter> {
            refs.iter()
                .filter_map(|(kind, rid)| {
                    let target = rels.get(rid)?;
                    let path = if dir.is_empty() || target.starts_with('/') {
                        target.trim_start_matches('/').to_string()
                    } else {
                        format!("{dir}/{target}")
                    };
                    let (text, hidden) = match texts.get(&path) {
                        Some(known) => {
                            let (text, hidden) = known.as_ref()?;
                            (repeated(text, &mut budget)?, *hidden)
                        }
                        None => {
                            let text = read_zip_entry(archive, &path, MAX_PART)
                                .ok()
                                .flatten()
                                .and_then(|xml| {
                                    let text = extract_text_from_xml(&xml).ok()?;
                                    Some((text.trim().to_string(), holds_hidden(&xml, &styles)))
                                })
                                .filter(|(t, _)| !t.is_empty());
                            texts.insert(path, text.clone());
                            text?
                        }
                    };
                    let unused = (kind == "even" && !odd_even) || (kind == "first" && !title_pg);
                    Some(HeaderFooter {
                        kind: kind.clone(),
                        section: Some(idx as u32 + 1),
                        text,
                        unused,
                        hidden,
                    })
                })
                .collect()
        };

    let mut headers = Vec::new();
    let mut footers = Vec::new();
    for (i, s) in sections.iter().enumerate() {
        headers.extend(resolve(&s.headers, i, s.title_pg));
        footers.extend(resolve(&s.footers, i, s.title_pg));
    }
    (headers, footers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_collect_refs_and_title_page_switch() {
        let xml = r#"<w:body>
          <w:p><w:pPr><w:sectPr><w:headerReference w:type="default" r:id="rId1"/></w:sectPr></w:pPr></w:p>
          <w:sectPr><w:headerReference w:type="first" r:id="rId2"/><w:footerReference w:type="default" r:id="rId3"/><w:titlePg/></w:sectPr>
        </w:body>"#;
        let s = scan_sections(xml);
        assert_eq!(s.len(), 2);
        assert_eq!(
            s[0].headers,
            vec![("default".to_string(), "rId1".to_string())]
        );
        assert!(!s[0].title_pg);
        assert!(s[1].title_pg);
        assert_eq!(s[1].footers.len(), 1);
    }

    #[test]
    fn empty_section_is_counted_not_overwritten() {
        let s = scan_sections(
            r#"<w:p><w:pPr><w:sectPr/></w:pPr></w:p><w:sectPr><w:titlePg/></w:sectPr>"#,
        );
        assert_eq!(s.len(), 2);
        assert!(s[1].title_pg);
    }

    #[test]
    fn title_page_off_is_respected() {
        let s = scan_sections(r#"<w:sectPr><w:titlePg w:val="0"/></w:sectPr>"#);
        assert!(!s[0].title_pg);
    }
}
