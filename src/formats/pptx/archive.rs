//! PPTX zip-archive access and speaker-notes lookup.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};

use quick_xml::events::Event;
use quick_xml::Reader;
use zip::ZipArchive;

// ── Archive helpers ───────────────────────────────────────────────────────────

pub type PptxArchive = ZipArchive<Cursor<Vec<u8>>>;

pub fn open_pptx(bytes: &[u8]) -> Result<PptxArchive, String> {
    let cursor = Cursor::new(bytes.to_vec());
    crate::formats::zip_limits::open(cursor, "PPTX is not a valid zip")
}

pub fn read_zip_entry(archive: &mut PptxArchive, name: &str) -> Result<Vec<u8>, String> {
    crate::formats::zip_limits::check_xml_name(name)?;
    let mut entry = archive
        .by_name(name)
        .map_err(|_| format!("Entry '{name}' not found in PPTX archive"))?;
    let mut buf = Vec::new();
    entry
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed to read '{name}': {e}"))?;
    Ok(match name.ends_with(".xml") || name.ends_with(".rels") {
        true => crate::text_encoding::decode_xml(buf).into_bytes(),
        false => buf,
    })
}

/// (slide_number, zip_entry_name) pairs in presentation order: `p:sldIdLst`
/// through its relationships. A deck that names no slide that way is read by
/// part name, layouts and masters excluded.
pub fn collect_slide_names(archive: &mut PptxArchive) -> Vec<(usize, String)> {
    let listed = listed_slides(archive);
    if !listed.is_empty() {
        return (1..).zip(listed).collect();
    }
    let mut slides: Vec<(usize, String)> = (0..archive.len())
        .filter_map(|i| {
            let name = archive.name_for_index(i)?.ok()?.to_string();
            parse_slide_number(&name).map(|n| (n, name))
        })
        .collect();
    slides.sort_by_key(|(n, _)| *n);
    slides
}

/// The slide parts `p:sldIdLst` names, in its order.
fn listed_slides(archive: &mut PptxArchive) -> Vec<String> {
    let targets: HashMap<String, String> =
        elements(archive, "ppt/_rels/presentation.xml.rels", b"Relationship")
            .into_iter()
            .filter_map(|mut a| {
                let target = a.remove("Target")?;
                let part = match target.strip_prefix('/') {
                    Some(absolute) => absolute.to_string(),
                    None => resolve_relative_path("ppt", &target),
                };
                Some((a.remove("Id")?, part))
            })
            .collect();
    // A section list's `sldId` carries no `r:id`, so it adds nothing.
    let mut seen = HashSet::new();
    elements(archive, "ppt/presentation.xml", b"sldId")
        .into_iter()
        .filter_map(|a| {
            let (_, rid) = a.iter().find(|(k, _)| k.ends_with(":id"))?;
            targets.get(rid).cloned()
        })
        .filter(|part| archive.index_for_name(part).is_some() && seen.insert(part.clone()))
        .collect()
}

/// The attributes of every element with this local name in an XML part.
fn elements(archive: &mut PptxArchive, part: &str, name: &[u8]) -> Vec<HashMap<String, String>> {
    let Ok(xml) = read_zip_entry(archive, part) else {
        return Vec::new();
    };
    let mut reader = Reader::from_reader(xml.as_slice());
    let mut buf = Vec::new();
    let mut out = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) if e.local_name().as_ref() == name => {
                out.push(
                    e.attributes()
                        .flatten()
                        .map(|a| {
                            let key = String::from_utf8_lossy(a.key.as_ref()).into_owned();
                            (key, crate::entities::decode_attr(&a))
                        })
                        .collect(),
                );
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

fn parse_slide_number(name: &str) -> Option<usize> {
    let stem = name
        .strip_prefix("ppt/slides/slide")?
        .strip_suffix(".xml")?;
    if stem.contains("Layout")
        || stem.contains("Master")
        || stem.contains("layout")
        || stem.contains("master")
    {
        return None;
    }
    stem.parse::<usize>().ok()
}

// ── Speaker-notes helpers ─────────────────────────────────────────────────────

/// Resolves a relative path (e.g. `../notesSlides/notesSlide1.xml`) against a
/// base directory (e.g. `ppt/slides`), returning the canonical archive path.
pub fn resolve_relative_path(base_dir: &str, relative: &str) -> String {
    let mut parts: Vec<&str> = base_dir.split('/').collect();
    for segment in relative.split('/') {
        match segment {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// Locates the notes-slide archive path for `slide_name` by reading its .rels
/// file.  Returns `None` if the slide has no associated notes slide.
pub(super) fn find_notes_for_slide(archive: &mut PptxArchive, slide_name: &str) -> Option<String> {
    let last_slash = slide_name.rfind('/')?;
    let dir = &slide_name[..last_slash];
    let file = &slide_name[last_slash + 1..];
    let rels_path = format!("{}/_rels/{}.rels", dir, file);
    let xml_bytes = read_zip_entry(archive, &rels_path).ok()?;
    let content = std::str::from_utf8(&xml_bytes).ok()?;
    for chunk in content.split("<Relationship ") {
        // Must reference notesSlide but NOT notesSlideLayout.
        if chunk.contains("notesSlide") && !chunk.contains("notesSlideLayout") {
            if let Some(target_start) = chunk.find("Target=\"") {
                let rest = &chunk[target_start + 8..];
                if let Some(target_end) = rest.find('"') {
                    // Attribute values are escaped; decode before resolving.
                    let target = crate::entities::decode_attr_value(&rest.as_bytes()[..target_end]);
                    return Some(resolve_relative_path(dir, &target));
                }
            }
        }
    }
    None
}
