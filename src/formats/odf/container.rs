//! ODF container handling: open the zip, detect kind/encryption, and pull out
//! `content.xml`, `meta.xml`, and the `Pictures/` images. ODF text/presentation
//! files are a zip of XML parts (same container family as `.ods`/`.epub`).

use std::io::{Cursor, Read};

use quick_xml::events::BytesStart;
use serde_json::Value;
use zip::ZipArchive;

use crate::document::Metadata;
use crate::formats::opc_props::{leaves, local, read_part};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OdfKind {
    Text,
    Presentation,
}

pub struct OdfContainer {
    pub content_xml: String,
    pub meta_xml: Option<String>,
    /// (basename, bytes) for each `Pictures/` image, in archive order.
    pub images: crate::chunk::ExtractedImages,
    /// Original `Pictures/…` basename → hashed key, so `content.xml`'s
    /// `xlink:href` can be turned into a reference the caller can resolve.
    pub image_names: std::collections::HashMap<String, String>,
}

/// `<16 hex chars>.<ext>`, matching every other format's image naming.
///
/// ODF stored the raw internal name (`100000010000049D…8055A9FB.png`), so the
/// same picture appearing in two files got two different keys and identical
/// bytes inside one file were never deduped. (#53)
fn image_hash_name(bytes: &[u8], zip_path: &str) -> Option<String> {
    crate::image_naming::name_for_path(bytes, zip_path)
}

fn read_entry<R: Read + std::io::Seek>(archive: &mut ZipArchive<R>, name: &str) -> Option<Vec<u8>> {
    let mut file = archive.by_name(name).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Load and validate an ODF file for the expected extension.
pub fn load(bytes: &[u8], expected: OdfKind) -> Result<OdfContainer, String> {
    let mut archive =
        crate::formats::zip_limits::open(Cursor::new(bytes), "Not a valid ODF (zip) file")?;

    // Encryption: encrypted ODF declares per-part encryption in the manifest.
    if let Some(manifest) = read_entry(&mut archive, "META-INF/manifest.xml") {
        let manifest = String::from_utf8_lossy(&manifest);
        if manifest.contains("manifest:encryption-data") {
            return Err("ODF file is encrypted (password-protected); cannot extract".to_string());
        }
    }

    let content_bytes = read_entry(&mut archive, "content.xml")
        .ok_or_else(|| "ODF file has no content.xml".to_string())?;
    let content_xml = String::from_utf8_lossy(&content_bytes).into_owned();

    // Verify the mimetype matches the expected kind when present (some files
    // omit the optional mimetype entry — fall back to the extension's expectation).
    if let Some(mime) = read_entry(&mut archive, "mimetype") {
        let mime = String::from_utf8_lossy(&mime);
        let is_text = mime.contains("opendocument.text");
        let is_pres = mime.contains("opendocument.presentation");
        if (is_text || is_pres)
            && ((expected == OdfKind::Text && !is_text)
                || (expected == OdfKind::Presentation && !is_pres))
        {
            return Err(format!("ODF mimetype mismatch: {}", mime.trim()));
        }
    }

    let meta_xml =
        read_entry(&mut archive, "meta.xml").map(|b| String::from_utf8_lossy(&b).into_owned());

    // Collect Pictures/ images.
    let mut images: crate::chunk::ExtractedImages = Vec::new();
    let mut image_names: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let names: Vec<String> = archive
        .file_names()
        .flatten()
        .map(|s| s.to_string())
        .collect();
    for name in names {
        if name.starts_with("Pictures/") && !name.ends_with('/') {
            if let Some(bytes) = read_entry(&mut archive, &name) {
                // Unsupported codecs (.wmf/.emf) have no hash name and are
                // skipped, exactly as the OOXML formats skip them.
                if let Some(hash_name) = image_hash_name(&bytes, &name) {
                    // content.xml references images by their original path, so
                    // keep a map to the hashed key for the inline refs. (#53)
                    let base = name.rsplit('/').next().unwrap_or(&name).to_string();
                    image_names.insert(base, hash_name.clone());
                    if !images.iter().any(|(n, _)| n == &hash_name) {
                        images.push((hash_name, bytes));
                    }
                }
            }
        }
    }

    Ok(OdfContainer {
        content_xml,
        meta_xml,
        images,
        image_names,
    })
}

/// Document properties from `meta.xml`, with the meanings the OOXML formats
/// give the same fields: ODF's `dc:creator` is whoever saved last, so `author`
/// is `meta:initial-creator` when the file has one. Dates lose their fraction
/// of a second; one written without a zone stays without.
pub(crate) fn parse_meta(meta_xml: &str) -> Metadata {
    let mut meta = Metadata::default();
    let attr = |el: &BytesStart, key: &str| {
        el.attributes()
            .flatten()
            .find(|a| local(a.key.as_ref()) == key)
            .map(|a| crate::entities::decode_attr(&a))
    };
    for (el, text) in leaves(meta_xml, &[]) {
        let name = local(el.name().as_ref());
        if name == "document-statistic" {
            for (source, key) in [
                ("page-count", "pages"),
                ("word-count", "words"),
                ("character-count", "characters"),
                ("paragraph-count", "paragraphs"),
            ] {
                if let Some(n) = attr(&el, source).and_then(|v| v.parse::<i64>().ok()) {
                    meta.stats.insert(key.into(), n.into());
                }
            }
        }
        if text.is_empty() {
            continue;
        }
        let slot = match name.as_str() {
            "title" => &mut meta.title,
            "subject" => &mut meta.subject,
            "description" => &mut meta.description,
            "language" => &mut meta.language,
            "initial-creator" => &mut meta.author,
            "creator" => &mut meta.last_modified_by,
            "editing-cycles" => &mut meta.revision,
            "generator" => &mut meta.application,
            "creation-date" | "date" => {
                let slot = if name == "date" {
                    &mut meta.modified
                } else {
                    &mut meta.created
                };
                *slot = Some(without_fraction(&text));
                continue;
            }
            "keyword" => {
                meta.keywords.push(text);
                continue;
            }
            "user-defined" => {
                if let Some(key) = attr(&el, "name") {
                    let value = match attr(&el, "value-type").as_deref() {
                        Some("float") => text.parse::<i64>().map(Value::from).ok().or_else(|| {
                            let n = text.parse().ok().and_then(serde_json::Number::from_f64);
                            n.map(Value::Number)
                        }),
                        Some("boolean") => Some(Value::Bool(text == "true")),
                        _ => None,
                    };
                    meta.custom
                        .insert(key, value.unwrap_or(Value::String(text)));
                }
                continue;
            }
            _ => continue,
        };
        *slot = Some(text);
    }
    if meta.author.is_none() {
        meta.author = meta.last_modified_by.clone();
    }
    meta
}

/// `2023-04-04T09:50:19.754590121Z` → `2023-04-04T09:50:19Z`.
fn without_fraction(date: &str) -> String {
    match date.split_once('.') {
        Some((head, tail)) => {
            let zone = tail.trim_start_matches(|c: char| c.is_ascii_digit());
            format!("{head}{zone}")
        }
        None => date.to_string(),
    }
}

/// One XML part of an ODF package held in memory.
pub(super) fn part(data: &[u8], name: &str) -> Option<String> {
    read_part(
        &mut crate::formats::zip_limits::open(Cursor::new(data), "").ok()?,
        name,
    )
}

/// `meta.xml` properties of an ODF package held in memory.
pub(crate) fn properties(data: &[u8]) -> Metadata {
    crate::formats::zip_limits::open(Cursor::new(data), "")
        .ok()
        .and_then(|mut a| read_part(&mut a, "meta.xml"))
        .map(|xml| parse_meta(&xml))
        .unwrap_or_default()
}
