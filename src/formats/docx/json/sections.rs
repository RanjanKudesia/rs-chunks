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

use std::io::{Read, Seek};

use quick_xml::events::Event;
use quick_xml::Reader;
use zip::ZipArchive;

use crate::document::HeaderFooter;

use super::super::docx_aux::{extract_text_from_xml, read_zip_entry};
use super::super::images_rels::parse_rels_targets;

const MAX_PART: u64 = 10 * 1024 * 1024;

#[derive(Default)]
struct SectionRefs {
    title_pg: bool,
    headers: Vec<(String, String)>,
    footers: Vec<(String, String)>,
}

fn attr(e: &quick_xml::events::BytesStart<'_>, local: &[u8]) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        let k = a.key.as_ref();
        (k.rsplit(|b| *b == b':').next() == Some(local))
            .then(|| crate::entities::decode_attr(&a))
    })
}

/// An on/off element: present means on, unless `w:val` says false.
fn switched_on(e: &quick_xml::events::BytesStart<'_>) -> bool {
    !matches!(attr(e, b"val").as_deref(), Some("0" | "false" | "off"))
}

fn scan_sections(xml: &str) -> Vec<SectionRefs> {
    let mut reader = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut cur: Option<SectionRefs> = None;
    loop {
        match reader.read_event() {
            // A self-closing `<w:sectPr/>` is still a section, and gets no End
            // event. Treating it as an open section would let the NEXT one
            // overwrite it and shift every later section number by one.
            Ok(Event::Empty(e)) if e.local_name().as_ref() == b"sectPr" => {
                out.push(SectionRefs::default());
            }
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                b"sectPr" => cur = Some(SectionRefs::default()),
                b"titlePg" => {
                    if let Some(s) = cur.as_mut() {
                        s.title_pg = switched_on(&e);
                    }
                }
                name @ (b"headerReference" | b"footerReference") => {
                    if let (Some(s), Some(rid)) = (cur.as_mut(), attr(&e, b"id")) {
                        let kind = attr(&e, b"type").unwrap_or_else(|| "default".into());
                        if name == b"headerReference" {
                            s.headers.push((kind, rid));
                        } else {
                            s.footers.push((kind, rid));
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::End(e)) if e.local_name().as_ref() == b"sectPr" => {
                if let Some(s) = cur.take() {
                    out.push(s);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    if let Some(s) = cur.take() {
        out.push(s);
    }
    out
}

fn even_and_odd<R: Read + Seek>(archive: &mut ZipArchive<R>) -> bool {
    let Some(xml) = read_zip_entry(archive, "word/settings.xml", MAX_PART).ok().flatten() else {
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

/// `(headers, footers)` across every section, in document order.
pub(super) fn read<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    main_part: &str,
) -> (Vec<HeaderFooter>, Vec<HeaderFooter>) {
    let Some(doc) = read_zip_entry(archive, main_part, 256 * 1024 * 1024).ok().flatten() else {
        return (Vec::new(), Vec::new());
    };
    let sections = scan_sections(&doc);
    if sections.iter().all(|s| s.headers.is_empty() && s.footers.is_empty()) {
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

    let mut resolve = |refs: &[(String, String)], idx: usize, title_pg: bool| -> Vec<HeaderFooter> {
        refs.iter()
            .filter_map(|(kind, rid)| {
                let target = rels.get(rid)?;
                let path = if dir.is_empty() || target.starts_with('/') {
                    target.trim_start_matches('/').to_string()
                } else {
                    format!("{dir}/{target}")
                };
                let xml = read_zip_entry(archive, &path, MAX_PART).ok().flatten()?;
                let text = extract_text_from_xml(&xml).ok()?.trim().to_string();
                if text.is_empty() {
                    return None;
                }
                let unused = (kind == "even" && !odd_even) || (kind == "first" && !title_pg);
                Some(HeaderFooter {
                    kind: kind.clone(),
                    section: Some(idx as u32 + 1),
                    text,
                    unused,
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
        assert_eq!(s[0].headers, vec![("default".to_string(), "rId1".to_string())]);
        assert!(!s[0].title_pg);
        assert!(s[1].title_pg);
        assert_eq!(s[1].footers.len(), 1);
    }

    #[test]
    fn empty_section_is_counted_not_overwritten() {
        let s = scan_sections(r#"<w:p><w:pPr><w:sectPr/></w:pPr></w:p><w:sectPr><w:titlePg/></w:sectPr>"#);
        assert_eq!(s.len(), 2);
        assert!(s[1].title_pg);
    }

    #[test]
    fn title_page_off_is_respected() {
        let s = scan_sections(r#"<w:sectPr><w:titlePg w:val="0"/></w:sectPr>"#);
        assert!(!s[0].title_pg);
    }
}
