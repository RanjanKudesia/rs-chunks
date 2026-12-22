//! Document properties from the OPC `docProps/` parts, shared by every
//! OOXML format (DOCX, XLSX, PPTX and their template / macro variants).
//!
//! Three parts, each optional:
//!   core.xml    Dublin Core: title, creator, dates, revision, …
//!   app.xml     the producing application and its own statistics
//!   custom.xml  user-defined properties, each with an OLE variant type
//!
//! Measured over the 87 Word-family fixtures: created/modified are present in
//! 79, creator in 73, description in 33, title in only 10. So `title` is
//! usually ABSENT — and absent is what we report. Nothing is ever inferred
//! from the body text to fill a missing property.

use std::io::{Read, Seek};

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde_json::Value;
use zip::ZipArchive;

use crate::document::Metadata;

/// Same ceiling the other auxiliary-part readers use: a hostile package must
/// not make a properties read allocate without bound.
const MAX_PART: u64 = 10 * 1024 * 1024;

pub(crate) fn read_part<R: Read + Seek>(archive: &mut ZipArchive<R>, name: &str) -> Option<String> {
    let f = archive.by_name(name).ok()?;
    if f.size() > MAX_PART {
        return None;
    }
    let mut s = String::new();
    f.take(MAX_PART).read_to_string(&mut s).ok()?;
    Some(s)
}

pub(crate) fn local(name: &[u8]) -> String {
    let s = String::from_utf8_lossy(name);
    s.rsplit(':').next().unwrap_or("").to_string()
}

/// Every element of a flat properties part with its own text, entity
/// references resolved. Text inside `skip` containers is ignored: app.xml's
/// HeadingPairs and TitlesOfParts are vectors describing the document outline,
/// not properties.
pub(crate) fn leaves(xml: &str, skip: &[&str]) -> Vec<(BytesStart<'static>, String)> {
    let mut reader = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut open: Option<BytesStart<'static>> = None;
    let mut text = String::new();
    let mut skipping = 0usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if skip.contains(&local(e.name().as_ref()).as_str()) {
                    skipping += 1;
                }
                open = Some(e.into_owned());
                text.clear();
            }
            Ok(Event::Empty(e)) => {
                if skipping == 0 {
                    out.push((e.into_owned(), String::new()));
                }
            }
            Ok(Event::End(e)) => {
                if let Some(el) = open.take() {
                    if skipping == 0 {
                        out.push((el, text.trim().to_string()));
                    }
                }
                if skip.contains(&local(e.name().as_ref()).as_str()) {
                    skipping = skipping.saturating_sub(1);
                }
            }
            Ok(Event::Text(t)) => text.push_str(&t.decode().unwrap_or_default()),
            Ok(Event::GeneralRef(r)) => {
                text.push_str(&crate::entities::resolve_entity_bytes(r.as_ref()));
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// `cp:keywords` is one free-text string. Split only on the delimiters people
/// actually type between keywords; never on spaces, which would break
/// "machine learning" into two.
pub(crate) fn split_keywords(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn apply_core(meta: &mut Metadata, xml: &str) {
    for (el, text) in leaves(xml, &[]) {
        if text.is_empty() {
            continue;
        }
        let name = local(el.name().as_ref());
        let slot = match name.as_str() {
            "title" => &mut meta.title,
            "subject" => &mut meta.subject,
            "creator" => &mut meta.author,
            "description" => &mut meta.description,
            "category" => &mut meta.category,
            "language" => &mut meta.language,
            "created" => &mut meta.created,
            "modified" => &mut meta.modified,
            "lastModifiedBy" => &mut meta.last_modified_by,
            "revision" => &mut meta.revision,
            "keywords" => {
                meta.keywords = split_keywords(&text);
                continue;
            }
            "lastPrinted" | "contentStatus" | "identifier" | "version" => {
                meta.custom.insert(name, Value::String(text));
                continue;
            }
            _ => continue,
        };
        *slot = Some(text);
    }
}

/// app.xml statistics, as integers where the source is an integer.
const STATS: &[(&str, &str)] = &[
    ("Pages", "pages"),
    ("Words", "words"),
    ("Characters", "characters"),
    ("CharactersWithSpaces", "characters_with_spaces"),
    ("Paragraphs", "paragraphs"),
    ("Lines", "lines"),
    ("Slides", "slides"),
    ("Notes", "notes"),
    ("HiddenSlides", "hidden_slides"),
    ("TotalTime", "edit_minutes"),
];

fn apply_app(meta: &mut Metadata, xml: &str) {
    for (el, text) in leaves(xml, &["HeadingPairs", "TitlesOfParts"]) {
        if text.is_empty() {
            continue;
        }
        let name = local(el.name().as_ref());
        if let Some((_, key)) = STATS.iter().find(|(src, _)| *src == name) {
            if let Ok(n) = text.parse::<i64>() {
                meta.stats.insert((*key).to_string(), Value::from(n));
            }
            continue;
        }
        match name.as_str() {
            "Application" => meta.application = Some(text),
            "Company" => meta.company = Some(text),
            "Template" => meta.template = Some(text),
            "AppVersion" => {
                meta.custom
                    .insert("app_version".into(), Value::String(text));
            }
            "Manager" => {
                meta.custom.insert("manager".into(), Value::String(text));
            }
            _ => {}
        }
    }
}

/// A custom property value, typed by its OLE variant element.
fn typed(kind: &str, text: &str) -> Value {
    match kind {
        "i1" | "i2" | "i4" | "i8" | "int" | "ui1" | "ui2" | "ui4" | "ui8" | "uint" => text
            .parse::<i64>()
            .map(Value::from)
            .unwrap_or_else(|_| Value::String(text.into())),
        "r4" | "r8" | "decimal" => text
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(text.into())),
        "bool" => Value::Bool(matches!(text, "true" | "1")),
        _ => Value::String(text.into()),
    }
}

fn apply_custom(meta: &mut Metadata, xml: &str) {
    let mut reader = Reader::from_str(xml);
    let mut prop: Option<String> = None;
    let mut kind = String::new();
    let mut text = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let n = local(e.name().as_ref());
                text.clear();
                if n == "property" {
                    prop = e
                        .attributes()
                        .flatten()
                        .find(|a| local(a.key.as_ref()) == "name")
                        .map(|a| crate::entities::decode_attr(&a));
                } else if prop.is_some() {
                    kind = n;
                }
            }
            Ok(Event::Text(t)) => text.push_str(&t.decode().unwrap_or_default()),
            Ok(Event::GeneralRef(r)) => {
                text.push_str(&crate::entities::resolve_entity_bytes(r.as_ref()));
            }
            Ok(Event::End(e)) => {
                if local(e.name().as_ref()) == "property" {
                    prop = None;
                } else if let Some(name) = &prop {
                    if !text.trim().is_empty() {
                        meta.custom.insert(name.clone(), typed(&kind, text.trim()));
                    }
                }
                text.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

/// Read every properties part present. A missing or malformed part contributes
/// nothing; this never fails, because absent metadata is a normal document.
pub(crate) fn read<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Metadata {
    let mut meta = Metadata::default();
    if let Some(xml) = read_part(archive, "docProps/core.xml") {
        apply_core(&mut meta, &xml);
    }
    if let Some(xml) = read_part(archive, "docProps/app.xml") {
        apply_app(&mut meta, &xml);
    }
    if let Some(xml) = read_part(archive, "docProps/custom.xml") {
        apply_custom(&mut meta, &xml);
    }
    meta
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_split_on_separators_but_not_spaces() {
        assert_eq!(
            split_keywords("machine learning; RAG, chunking"),
            vec!["machine learning", "RAG", "chunking"]
        );
        assert!(split_keywords("  ").is_empty());
    }

    #[test]
    fn app_vectors_are_not_mistaken_for_properties() {
        let xml = r#"<Properties><Pages>3</Pages><HeadingPairs><vector><variant>
            <lpstr>Title</lpstr></variant></vector></HeadingPairs>
            <Application>Microsoft Office Word</Application></Properties>"#;
        let mut m = Metadata::default();
        apply_app(&mut m, xml);
        assert_eq!(m.stats.get("pages"), Some(&Value::from(3)));
        assert_eq!(m.application.as_deref(), Some("Microsoft Office Word"));
        assert!(!m.custom.contains_key("lpstr"));
    }

    #[test]
    fn entity_references_do_not_split_a_value() {
        let mut m = Metadata::default();
        apply_core(&mut m, "<p><dc:title>R&amp;D &#8212; plan</dc:title></p>");
        apply_custom(
            &mut m,
            r#"<p><property name="Owner"><vt:lpwstr>A &amp; B</vt:lpwstr></property></p>"#,
        );
        assert_eq!(m.title.as_deref(), Some("R&D — plan"));
        assert_eq!(m.custom["Owner"], Value::String("A & B".into()));
    }

    #[test]
    fn custom_values_keep_their_type() {
        let xml = r#"<Properties><property name="Budget" pid="2"><vt:i4>42</vt:i4></property>
            <property name="Approved" pid="3"><vt:bool>true</vt:bool></property>
            <property name="Owner" pid="4"><vt:lpwstr>Ops</vt:lpwstr></property></Properties>"#;
        let mut m = Metadata::default();
        apply_custom(&mut m, xml);
        assert_eq!(m.custom["Budget"], Value::from(42));
        assert_eq!(m.custom["Approved"], Value::Bool(true));
        assert_eq!(m.custom["Owner"], Value::String("Ops".into()));
    }
}
