//! Image placeholders, relationship parsing and image-chunk assembly.

use std::collections::HashMap;
use std::io::{Cursor, Read};

use crate::entities::read_event_folding_entities;

use quick_xml::events::Event;
use quick_xml::Reader;
use zip::ZipArchive;

/// Render the placeholder string used in place of an image-only paragraph's
/// body. Includes the harvested alt text when available so downstream
/// consumers (embedders, search) get a real semantic signal instead of an
/// opaque marker.
pub(super) fn image_placeholder(alt: Option<&str>) -> String {
    // One line: alt text may carry real line breaks (`&#xA;` in all_round.docx),
    // which would split the marker across lines. The JSON keeps them verbatim.
    let alt = alt.map(|a| a.split_whitespace().collect::<Vec<_>>().join(" "));
    match alt.filter(|s| !s.is_empty()) {
        Some(a) => format!("[Image: {a}]"),
        None => "[Image]".to_string(),
    }
}

/// A paragraph's chunk text, keeping **both** its words and its image marker.
///
/// `get_markdown` emits the text and then the placeholder.
/// `get_chunks` did the opposite of what markdown used to do — it kept the text
/// and dropped the marker — so a paragraph holding both lost its alt text from
/// the chunks entirely, while a paragraph holding *only* an image did get
/// `[Image: …]`. Chunks disagreed with markdown and with themselves.
pub(super) fn text_with_image_marker(text: String, has_drawing: bool, alt: Option<&str>) -> String {
    if !has_drawing {
        return text;
    }
    let placeholder = image_placeholder(alt);
    if text.trim().is_empty() {
        return placeholder;
    }
    format!("{text}\n{placeholder}")
}

/// Parse `word/_rels/document.xml.rels` and return a map of `rId → zip path`
/// for image relationships (Type ending in `/image`).
/// Resolve the main document part from the package-level `_rels/.rels`.
///
/// The main part is **not** required to be called `word/document.xml`; that is
/// only the name Word happens to write. OPC says it is whatever the package
/// relationship of type `.../officeDocument` points at, and a package that
/// names it anything else is spec-legal. The engine path-guessed, so such a
/// file failed to open at all with "word/document.xml not found in DOCX" —
/// a conformant document the flagship format could not read.
///
/// Returns `None` when `.rels` is absent, unparseable, or names no
/// `officeDocument` relationship, so the caller keeps the historical guess.
/// That is not laziness: 61 of the 62 zip-valid Word fixtures resolve to
/// exactly `word/document.xml`, so the fallback preserves every existing byte
/// of output while the resolver handles the unusual case.
pub(super) fn resolve_main_part<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
) -> Option<String> {
    let mut xml = String::new();
    archive
        .by_name("_rels/.rels")
        .ok()?
        .read_to_string(&mut xml)
        .ok()?;

    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    loop {
        let mut spill = String::new();
        let mut is_entity = false;
        match read_event_folding_entities!(reader, &mut buf, &mut spill, &mut is_entity) {
            Ok(Event::Empty(ref e)) | Ok(Event::Start(ref e)) => {
                let ename = e.name();
                let ebytes = ename.as_ref();
                let local: &[u8] = ebytes.rsplit(|b| *b == b':').next().unwrap_or(ebytes);
                if local == b"Relationship" {
                    let mut target = String::new();
                    let mut rel_type = String::new();
                    let mut external = false;
                    for attr in e.attributes().flatten() {
                        let key = String::from_utf8_lossy(attr.key.as_ref()).to_string();
                        let val = crate::entities::decode_attr(&attr);
                        match key.as_str() {
                            "Target" => target = val,
                            "Type" => rel_type = val,
                            "TargetMode" => external = val.eq_ignore_ascii_case("External"),
                            _ => {}
                        }
                    }
                    // Matching on the suffix covers both the Transitional
                    // namespace and the ISO Strict one
                    // (`http://purl.oclc.org/ooxml/...`), which the `strict.docx`
                    // specimen proves is in play. Nothing else in the OPC
                    // namespace ends this way.
                    if rel_type.ends_with("/relationships/officeDocument")
                        && !external
                        && !target.is_empty()
                    {
                        // Package-relative: a leading "/" is the package root,
                        // not a filesystem root.
                        return Some(target.trim_start_matches('/').to_string());
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }
}

/// Read a `.rels` part into an `Id -> Target` map, unfiltered by type.
///
/// `parse_rels_xml_images` filters on `/image` and rewrites targets to be
/// `word/`-rooted. An altChunk resolves by `r:id` alone, and its caller knows
/// the main part's own directory, so it needs the raw pairs.
pub(super) fn parse_rels_targets<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    rels_path: &str,
) -> HashMap<String, String> {
    let mut xml = String::new();
    if archive
        .by_name(rels_path)
        .map(|mut f| f.read_to_string(&mut xml))
        .is_err()
    {
        return HashMap::new();
    }
    let mut out = HashMap::new();
    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    loop {
        let mut spill = String::new();
        let mut is_entity = false;
        match read_event_folding_entities!(reader, &mut buf, &mut spill, &mut is_entity) {
            Ok(Event::Empty(ref e)) | Ok(Event::Start(ref e)) => {
                let ename = e.name();
                let ebytes = ename.as_ref();
                let local: &[u8] = ebytes.rsplit(|b| *b == b':').next().unwrap_or(ebytes);
                if local == b"Relationship" {
                    let mut id = String::new();
                    let mut target = String::new();
                    let mut external = false;
                    for attr in e.attributes().flatten() {
                        let key = String::from_utf8_lossy(attr.key.as_ref()).to_string();
                        let val = crate::entities::decode_attr(&attr);
                        match key.as_str() {
                            "Id" => id = val,
                            "Target" => target = val,
                            "TargetMode" => external = val.eq_ignore_ascii_case("External"),
                            _ => {}
                        }
                    }
                    if !external && !id.is_empty() && !target.is_empty() {
                        out.insert(id, target);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

/// The main part's folder and its relationships part.
pub(super) fn rels_path(main: &str) -> (String, String) {
    let (dir, file) = main.rsplit_once('/').unwrap_or(("", main));
    let rels = if dir.is_empty() {
        format!("_rels/{file}.rels")
    } else {
        format!("{dir}/_rels/{file}.rels")
    };
    (dir.to_string(), rels)
}

/// Relationship target -> archive path, relative to the main part's folder.
pub(super) fn join(dir: &str, target: &str) -> String {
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

/// `r:embed` -> image part path, from the main part's relationships.
pub(super) fn image_rids<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
) -> HashMap<String, String> {
    let main = resolve_main_part(archive).unwrap_or_else(|| "word/document.xml".into());
    let (dir, rels) = rels_path(&main);
    let mut xml = String::new();
    if let Ok(mut f) = archive.by_name(&rels) {
        let _ = f.read_to_string(&mut xml);
    }
    parse_rels_xml_images(&xml, &dir)
}

fn parse_rels_xml_images(xml: &str, dir: &str) -> HashMap<String, String> {
    let mut images = HashMap::new();
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();

    loop {
        // Entity references arrive as their own event; fold them back into text.
        let mut spill = String::new();
        let mut is_entity = false;
        match read_event_folding_entities!(reader, &mut buf, &mut spill, &mut is_entity) {
            Ok(Event::Empty(ref e)) | Ok(Event::Start(ref e)) => {
                let ename = e.name();
                let ebytes = ename.as_ref();
                let local: &[u8] = ebytes.rsplit(|b| *b == b':').next().unwrap_or(ebytes);
                if local == b"Relationship" {
                    let mut id = String::new();
                    let mut target = String::new();
                    let mut rel_type = String::new();

                    for attr in e.attributes().flatten() {
                        let key = String::from_utf8_lossy(attr.key.as_ref()).to_string();
                        // Escaped like every attribute value: a part name holding
                        // "&" is written "&amp;" and must be decoded before it can
                        // be looked up in the zip.
                        let val = crate::entities::decode_attr(&attr);
                        match key.as_str() {
                            "Id" => id = val,
                            "Target" => target = val,
                            "Type" => rel_type = val,
                            _ => {}
                        }
                    }

                    if rel_type.ends_with("/image") && !id.is_empty() && !target.is_empty() {
                        images.insert(id, join(dir, &target));
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    images
}

/// Hash image bytes and return `"<16hex>.<ext>"` or `None` for unsupported
/// formats (`.emf`, `.wmf`, etc.).
pub(super) fn image_hash_name(bytes: &[u8], zip_path: &str) -> Option<String> {
    let path = zip_path.to_ascii_lowercase();
    crate::image_naming::name_for_path(bytes, &path)
}

/// An opened DOCX archive paired with its `r:embed` → image-part-path map.
pub(super) type DocxArchiveWithRids = (
    zip::ZipArchive<std::io::Cursor<Vec<u8>>>,
    std::collections::HashMap<String, String>,
);

/// Open a DOCX zip from bytes and read the `r:embed` → image-part-path map from
/// the main part's relationships. Shared by the `*_with_images` chunkers.
pub(super) fn open_docx_archive_with_rids(bytes: &[u8]) -> Result<DocxArchiveWithRids, String> {
    let cursor = std::io::Cursor::new(bytes.to_vec());
    let mut archive = crate::formats::zip_limits::open(cursor, "Not a valid DOCX ZIP")?;
    let image_rids_map = image_rids(&mut archive);
    Ok((archive, image_rids_map))
}

/// From a list of `(rid, alt)` image references, extract deduped image bytes and
/// build `(hash_name, {image_name, alt_text})` chunk entries. Shared by the
/// item-splitting `*_with_images` chunkers (sentence/page_aware/sliding_window).
pub(super) fn collect_image_chunks_from_items(
    image_items: Vec<(Option<String>, Option<String>)>,
    image_rids_map: &HashMap<String, String>,
    archive: &mut ZipArchive<Cursor<Vec<u8>>>,
) -> (
    Vec<(String, serde_json::Value)>,
    crate::chunk::ExtractedImages,
) {
    let mut image_out: crate::chunk::ExtractedImages = Vec::new();
    let mut entries: Vec<(String, serde_json::Value)> = Vec::new();
    let mut seen = crate::formats::zip_limits::Pictures::default();
    for (rid, alt) in image_items {
        let Some(rid) = rid else { continue };
        let Some(zip_path) = image_rids_map.get(&rid) else {
            continue;
        };
        if let Some(hash_name) = seen.name(archive, zip_path, &mut image_out) {
            let alt_str = alt.as_deref().map_or("", str::trim);
            entries.push((
                hash_name.clone(),
                serde_json::json!({ "image_name": hash_name, "alt_text": alt_str }),
            ));
        }
    }
    (entries, image_out)
}

/// The main part and what its relationships lead to, read once for a package.
#[derive(Debug, Default)]
pub(super) struct Parts {
    pub main: String,
    /// The first part of each kind, by the last piece of its `Type`.
    kinds: HashMap<String, String>,
}

impl Parts {
    pub(super) fn read<R: std::io::Read + std::io::Seek>(archive: &mut ZipArchive<R>) -> Parts {
        let main = resolve_main_part(archive).unwrap_or_else(|| "word/document.xml".into());
        let (dir, rels) = rels_path(&main);
        let mut xml = String::new();
        if let Ok(f) = archive.by_name(&rels) {
            let _ = std::io::Read::take(f, 10 << 20).read_to_string(&mut xml);
        }
        let mut kinds = HashMap::new();
        let mut reader = Reader::from_str(&xml);
        while let Ok(event) = reader.read_event() {
            let e = match &event {
                Event::Start(e) | Event::Empty(e) => e,
                Event::Eof => break,
                _ => continue,
            };
            let attr = |key: &str| {
                e.try_get_attribute(key)
                    .ok()
                    .flatten()
                    .map(|a| crate::entities::decode_attr(&a))
            };
            if attr("TargetMode").is_some() {
                continue;
            }
            if let (Some(kind), Some(target)) = (attr("Type"), attr("Target")) {
                let kind = kind.rsplit('/').next().unwrap_or_default().to_string();
                kinds.entry(kind).or_insert_with(|| join(&dir, &target));
            }
        }
        Parts { main, kinds }
    }

    /// The part the relationships name under `.../kind`, else `fallback`, the
    /// name Word gives it.
    pub(super) fn get<'a>(&'a self, kind: &str, fallback: &'a str) -> &'a str {
        self.kinds.get(kind).map_or(fallback, String::as_str)
    }
}
