//! In-memory repair of OOXML workbooks calamine refuses to open.
//!
//! Sibling of `common::repair_ods_bytes` (which adds a missing `mimetype`).
//! This one deals with `<sheet>` entries in `xl/workbook.xml` that calamine
//! cannot dispatch, and which make it reject the **entire** workbook before a
//! single cell is read:
//!
//! * `poi_xlmmacro.xlsm` — a legacy XLM macro sheet, related as
//!   `.../office/2006/relationships/xlMacrosheet`. calamine reports
//!   "Unrecognized sheet:type: xl/macrosheets/sheet1.xml".
//! * `closedxml_tdf111974.xlsm` — two `<sheet>` entries carry `r:id=""` and so
//!   resolve to nothing. calamine reports "Relationship not found".
//!
//! In both files the ordinary worksheets are perfectly readable; they were
//! simply unreachable. Dropping the undispatchable entries from the sheet list
//! — and nothing else — makes the rest load.
//!
//! This is deliberately *not* per-sheet error isolation (see the sheet loops in
//! `common.rs` for that). The failure here happens at `open_workbook_auto`,
//! before any sheet is read, so it has to be fixed in the package.

use super::package::{Package, Zip};
use crate::text_encoding::{decode_xml, starts_as_xml};
use flate2::{Decompress, FlushDecompress, Status};
use std::io::{Read, Write};
use zip::CompressionMethod;

/// The package's own relationships. calamine will not open a workbook without
/// them, though it needs nothing from them but the usual place of the workbook.
const PACKAGE_RELS: &str = "_rels/.rels";
const PACKAGE_RELS_XML: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
const WORKBOOK: &str = "xl/workbook.xml";
/// The only relationship type calamine can turn into a readable sheet.
const WORKSHEET_REL_SUFFIX: &str = "/worksheet";

/// Rewrite a workbook so it only lists sheets calamine can open, and has the
/// package relationships it asks for.
///
/// Returns `None` when there is nothing to repair or the package cannot be
/// read. When *every* sheet would be dropped the list stays as it is: an empty
/// workbook is a worse answer than calamine's own error.
pub fn repair_ooxml_workbook_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    repaired(&Package::new(bytes, "").ok()?)
}

pub(super) fn repaired(package: &Package) -> Option<Vec<u8>> {
    let mut archive = package.zip()?;
    let (workbook, rels) = package.workbook_parts();
    let workbook = std::str::from_utf8(workbook.as_deref()?).ok()?;
    let rels = rels
        .as_deref()
        .and_then(|r| std::str::from_utf8(r).ok())
        .unwrap_or_default();

    let worksheet_ids = worksheet_rel_ids(rels);
    let (patched, dropped, kept) = strip_unopenable_sheets(workbook, &worksheet_ids);
    let relist = dropped > 0 && kept > 0;
    let no_rels = !archive
        .file_names()
        .flatten()
        .any(|n| n.replace('\\', "/").eq_ignore_ascii_case(PACKAGE_RELS));
    if !relist && !no_rels {
        return None;
    }

    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut out);
        for i in 0..archive.len() {
            let file = archive.by_index_raw(i).ok()?;
            if relist && file.name().is_ok_and(|n| n == WORKBOOK) {
                continue;
            }
            writer.raw_copy_file(file).ok()?;
        }
        let new = [
            (relist, WORKBOOK, patched.as_str()),
            (no_rels, PACKAGE_RELS, PACKAGE_RELS_XML),
        ];
        for (_, name, body) in new.iter().filter(|n| n.0) {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .ok()?;
            writer.write_all(body.as_bytes()).ok()?;
        }
        writer.finish().ok()?;
    }
    Some(out.into_inner())
}

/// The first bytes of a part still packed, and how many there were. `inflate`
/// is used again: a new one for each part costs more than the whole check.
fn head(
    method: CompressionMethod,
    mut raw: impl Read,
    inflate: &mut Decompress,
    out: &mut [u8],
) -> usize {
    // More than the longest preamble a deflate block can have.
    let mut packed = [0; 512];
    let mut got = 0;
    while got < packed.len() {
        match raw.read(&mut packed[got..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => got += n,
        }
    }
    if method == CompressionMethod::Stored {
        let n = got.min(out.len());
        out[..n].copy_from_slice(&packed[..n]);
        return n;
    }
    inflate.reset(false);
    // A little at a time: all that is given gets unpacked, wanted or not.
    loop {
        let (read, made) = (inflate.total_in() as usize, inflate.total_out() as usize);
        if made >= out.len() || read >= got {
            return made.min(out.len());
        }
        let some = &packed[read..got.min(read + 64)];
        let done = inflate.decompress(some, &mut out[made..], FlushDecompress::None);
        // What could be unpacked before an error still counts.
        if !matches!(done, Ok(Status::Ok | Status::BufError)) {
            return inflate.total_out() as usize;
        }
    }
}

fn is_utf8(zip: &mut Zip, i: usize) -> bool {
    let Ok(mut part) = zip.by_index(i) else {
        return true;
    };
    let size = part.size();
    let mut bytes = Vec::new();
    let read = part.by_ref().take(size).read_to_end(&mut bytes);
    read.is_err() || std::str::from_utf8(&bytes).is_ok()
}

/// Whether a reader here takes the part for XML. Not the theme, nor what says
/// nothing of the sheets; the document properties are read in any encoding.
fn is_read_as_xml(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [".xml", ".rels", ".vml"].iter().any(|e| name.ends_with(e))
        && !["docprops/", "xl/theme/", "[content_types]", "xl/calcchain"]
            .iter()
            .any(|p| name.starts_with(p))
}

/// The zip with its XML parts rewritten as UTF-8 where they are not: those in
/// UTF-16, and with `bad_bytes` also those holding a byte their encoding cannot.
/// `None` when no part needs it.
pub(super) fn utf8_parts(mut zip: Zip, bad_bytes: bool) -> Option<Vec<u8>> {
    let mut changed = Vec::new();
    let mut inflate = Decompress::new(false);
    for i in 0..zip.len() {
        let Ok(part) = zip.by_index_raw(i) else {
            continue;
        };
        if !part.name().is_ok_and(|name| is_read_as_xml(&name)) {
            continue;
        }
        // UTF-16 comes in pairs of bytes: half the parts need no look at all.
        let mut two = [0; 2];
        let read = if part.size() % 2 == 0 {
            head(part.compression(), part, &mut inflate, &mut two)
        } else {
            drop(part);
            0
        };
        let utf16 = matches!(
            two[..read],
            [0xff, 0xfe] | [0xfe, 0xff] | [b'<', 0] | [0, b'<']
        );
        if utf16 || (bad_bytes && !is_utf8(&mut zip, i)) {
            changed.push(i);
        }
    }
    if changed.is_empty() {
        return None;
    }

    let mut out = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(&mut out);
    for i in 0..zip.len() {
        if !changed.contains(&i) {
            writer.raw_copy_file(zip.by_index_raw(i).ok()?).ok()?;
            continue;
        }
        let mut part = zip.by_index(i).ok()?;
        let name = part.name().ok()?.to_string();
        let size = part.size();
        let mut bytes = Vec::new();
        part.by_ref().take(size).read_to_end(&mut bytes).ok()?;
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .ok()?;
        writer.write_all(decode_xml(bytes).as_bytes()).ok()?;
    }
    writer.finish().ok()?;
    Some(out.into_inner())
}

/// Whether there are sheets and none of their parts is XML: empty or garbage.
/// calamine reads such a part as a sheet with no cells.
pub(super) fn no_sheet_is_xml(package: &Package) -> bool {
    let Some(mut zip) = package.zip() else {
        return false;
    };
    let names: Vec<String> = match package.ext.as_str() {
        "ods" => vec!["content.xml".to_string()],
        _ => package.parts().all().map(|p| format!("xl/{p}")).collect(),
    };
    let mut broken = 0;
    let mut inflate = Decompress::new(false);
    for name in &names {
        let Some(i) = zip.index_for_name(name) else {
            return false;
        };
        let Ok(part) = zip.by_index_raw(i) else {
            return false;
        };
        let mut start = [0; 64];
        let read = head(part.compression(), part, &mut inflate, &mut start);
        let start = &start[..read];
        if starts_as_xml(start) || read == 64 && start.trim_ascii().is_empty() {
            return false;
        }
        broken += 1;
    }
    broken > 0
}

/// Relationship ids whose Type is a plain worksheet.
fn worksheet_rel_ids(rels_xml: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for fragment in rels_xml.split("<Relationship ") {
        let Some(ty) = attr(fragment, "Type") else {
            continue;
        };
        if !ty.ends_with(WORKSHEET_REL_SUFFIX) {
            continue;
        }
        if let Some(id) = attr(fragment, "Id") {
            ids.push(id);
        }
    }
    ids
}

/// Remove `<sheet .../>` entries that do not point at a readable worksheet.
/// Returns the patched XML plus how many sheets were dropped and kept.
fn strip_unopenable_sheets(workbook_xml: &str, worksheet_ids: &[String]) -> (String, usize, usize) {
    let mut out = String::with_capacity(workbook_xml.len());
    let mut rest = workbook_xml;
    let (mut dropped, mut kept) = (0usize, 0usize);

    while let Some(start) = rest.find("<sheet ") {
        let Some(len) = rest[start..].find('>') else {
            break;
        };
        let end = start + len + 1;
        let element = &rest[start..end];
        // Guard against matching <sheetPr>, <sheetView>, … — only the space
        // after "sheet" makes this a <sheet> element, which `find` already
        // enforces, but a self-closing check keeps it honest.
        let rid = attr(element, "r:id").or_else(|| attr(element, "id"));
        let keep = rid
            .as_deref()
            .is_some_and(|id| !id.is_empty() && worksheet_ids.iter().any(|w| w == id));

        out.push_str(&rest[..start]);
        if keep {
            out.push_str(element);
            kept += 1;
        } else {
            dropped += 1;
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    (out, dropped, kept)
}

/// Read `name="value"` from an XML fragment.
fn attr(fragment: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let start = fragment.find(&needle)? + needle.len();
    let rest = &fragment[start..];
    Some(rest[..rest.find('"')?].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELS: &str = r#"<Relationships>
<Relationship Id="rId1" Type="http://schemas.microsoft.com/office/2006/relationships/xlMacrosheet" Target="macrosheets/sheet1.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

    #[test]
    fn keeps_worksheets_and_drops_macrosheets() {
        let wb = r#"<workbook><sheets><sheet name="Macro1" sheetId="3" r:id="rId1"/><sheet name="Sheet1" sheetId="1" r:id="rId2"/></sheets></workbook>"#;
        let (patched, dropped, kept) = strip_unopenable_sheets(wb, &worksheet_rel_ids(RELS));
        assert_eq!((dropped, kept), (1, 1));
        assert!(!patched.contains("Macro1"));
        assert!(patched.contains("Sheet1"));
        assert!(patched.contains("</sheets></workbook>"));
    }

    #[test]
    fn drops_sheets_whose_relationship_id_is_empty() {
        let wb = r#"<workbook><sheets><sheet name="Ghost" r:id=""/><sheet name="Sheet1" r:id="rId2"/></sheets></workbook>"#;
        let (patched, dropped, kept) = strip_unopenable_sheets(wb, &worksheet_rel_ids(RELS));
        assert_eq!((dropped, kept), (1, 1));
        assert!(!patched.contains("Ghost"));
    }

    #[test]
    fn a_healthy_workbook_is_left_alone() {
        let wb = r#"<workbook><sheets><sheet name="Sheet1" r:id="rId2"/></sheets></workbook>"#;
        let (_, dropped, kept) = strip_unopenable_sheets(wb, &worksheet_rel_ids(RELS));
        assert_eq!((dropped, kept), (0, 1));
    }

    #[test]
    fn other_sheet_prefixed_elements_are_not_touched() {
        let wb = r#"<workbook><sheetPr/><sheets><sheet name="Sheet1" r:id="rId2"/></sheets><sheetView tabSelected="1"/></workbook>"#;
        let (patched, dropped, _) = strip_unopenable_sheets(wb, &worksheet_rel_ids(RELS));
        assert_eq!(dropped, 0);
        assert!(patched.contains("<sheetPr/>"));
        assert!(patched.contains("<sheetView tabSelected=\"1\"/>"));
    }
}
