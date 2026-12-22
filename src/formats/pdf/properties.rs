//! A PDF's document properties: the trailer's `/Info` dictionary, the
//! catalog's XMP `/Metadata` stream, and the catalog's `/Lang`.
//!
//! Precedence follows ISO 32000-1 §14.3.2: the XMP stream is authoritative
//! unless `/Info`'s `/ModDate` is later than the XMP date stamp
//! (`xmp:MetadataDate`, else `xmp:ModifyDate`) — then the file was last saved
//! by a writer unaware of XMP, and `/Info` wins. Either way the other source
//! fills what the winner lacks. PDF 2.0 deprecates `/Info` (all but its dates)
//! in favour of XMP, which this rule already prefers.
//! Text strings are decoded per their byte-order mark (UTF-16BE, UTF-8) or
//! else as PDFDocEncoding; dates become ISO 8601, to the precision the PDF
//! gives and with a zone only when the PDF states one.

use lopdf::{Dictionary, Document, Object};
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::Value;

use crate::document::Metadata;
use crate::entities::read_event_folding_entities;

/// The keys `/Info` defines; anything else goes to `custom`.
const STANDARD: &[&str] = &[
    "Title",
    "Author",
    "Subject",
    "Keywords",
    "Creator",
    "Producer",
    "CreationDate",
    "ModDate",
    "Trapped",
];

pub(crate) fn read(doc: &Document) -> Metadata {
    let mut info = Metadata::default();
    if let Some(dict) = doc
        .trailer
        .get(b"Info")
        .ok()
        .and_then(|o| deref_dict(doc, o))
    {
        from_info(doc, dict, &mut info);
    }
    let Ok(catalog) = doc.catalog() else {
        return info;
    };
    let lang = catalog.get(b"Lang").ok().and_then(|o| text(doc, o));
    let xmp = catalog
        .get(b"Metadata")
        .ok()
        .and_then(|o| xmp_bytes(doc, o))
        .map(|x| from_xmp(&String::from_utf8_lossy(&x)));
    let mut m = match xmp {
        Some((xmp, stamp)) => {
            let xmp_wins = match (&info.modified, stamp.as_deref().and_then(utc_key)) {
                (None, _) => true,
                (Some(info_mod), Some(stamp)) => utc_key(info_mod).is_none_or(|i| stamp >= i),
                (Some(_), None) => false,
            };
            if xmp_wins {
                merge(xmp, info)
            } else {
                merge(info, xmp)
            }
        }
        None => info,
    };
    m.language = lang.or(m.language);
    m
}

/// `primary`, with every field it lacks taken from `other`.
fn merge(mut primary: Metadata, other: Metadata) -> Metadata {
    primary.title = primary.title.or(other.title);
    primary.author = primary.author.or(other.author);
    primary.subject = primary.subject.or(other.subject);
    if primary.keywords.is_empty() {
        primary.keywords = other.keywords;
    }
    primary.application = primary.application.or(other.application);
    primary.created = primary.created.or(other.created);
    primary.modified = primary.modified.or(other.modified);
    for (k, v) in other.custom {
        primary.custom.entry(k).or_insert(v);
    }
    primary
}

/// An ISO 8601 date as seconds since 0000-03-01 UTC, for ordering only. A
/// time with no zone is taken as UTC (ISO 32000-1 §7.9.4); missing fields
/// default as the PDF date does (month and day 1, the rest 0).
fn utc_key(s: &str) -> Option<i64> {
    // The zone starts at the first Z / + / - after the date part.
    let cut = s
        .get(10..)
        .and_then(|t| t.find(['Z', '+', '-']))
        .map_or(s.len(), |i| i + 10);
    let (s, zone) = s.split_at(cut);
    let num = |a: usize, b: usize| s.get(a..b).and_then(|x| x.parse::<i64>().ok());
    let y = num(0, 4)?;
    let mo = num(5, 7).unwrap_or(1);
    let d = num(8, 10).unwrap_or(1);
    let (h, mi, sec) = (
        num(11, 13).unwrap_or(0),
        num(14, 16).unwrap_or(0),
        num(17, 19).unwrap_or(0),
    );
    let off = match zone.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let z: String = zone[1..].chars().filter(char::is_ascii_digit).collect();
            let m = z.get(0..2)?.parse::<i64>().ok()? * 60
                + z.get(2..4).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
            if sign == '+' {
                m
            } else {
                -m
            }
        }
        _ => 0,
    };
    // Days from civil (Howard Hinnant), year starting in March.
    let (y2, m2) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let days = 365 * y2 + y2 / 4 - y2 / 100 + y2 / 400 + (153 * m2 + 2) / 5 + d - 1;
    Some(((days * 24 + h) * 60 + mi - off) * 60 + sec)
}

fn deref_dict<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Dictionary> {
    doc.dereference(o).ok().and_then(|(_, o)| o.as_dict().ok())
}

fn xmp_bytes(doc: &Document, o: &Object) -> Option<Vec<u8>> {
    let stream = doc.dereference(o).ok()?.1.as_stream().ok()?;
    match super::filters::decode(doc, stream) {
        Ok((bytes, super::filters::Codec::Samples)) => Some(bytes),
        _ => None,
    }
}

fn text(doc: &Document, o: &Object) -> Option<String> {
    let s = match doc.dereference(o).ok()?.1 {
        Object::String(bytes, _) => decode_text_string(bytes),
        Object::Name(n) => String::from_utf8_lossy(n).into_owned(),
        _ => return None,
    };
    let s = s
        .trim_matches(|c: char| c.is_whitespace() || c == '\0')
        .to_string();
    (!s.is_empty()).then_some(s)
}

fn from_info(doc: &Document, info: &Dictionary, m: &mut Metadata) {
    let get = |k: &str| info.get(k.as_bytes()).ok().and_then(|o| text(doc, o));
    m.title = get("Title");
    m.author = get("Author");
    m.subject = get("Subject");
    m.keywords = get("Keywords")
        .map(|k| crate::formats::opc_props::split_keywords(&k))
        .unwrap_or_default();
    m.application = get("Creator");
    m.created = get("CreationDate").map(|d| pdf_date(&d));
    m.modified = get("ModDate").map(|d| pdf_date(&d));
    if let Some(p) = get("Producer") {
        m.custom.insert("producer".into(), Value::String(p));
    }
    for (k, v) in info.iter() {
        let key = String::from_utf8_lossy(k);
        if STANDARD.contains(&key.as_ref()) {
            continue;
        }
        if let Some(v) = text(doc, v) {
            m.custom.insert(key.into_owned(), Value::String(v));
        }
    }
}

/// PDF date (`D:YYYYMMDDHHmmSSOHH'mm`, every part after the year optional) ->
/// ISO 8601 at the precision given. A string that is not a PDF date is kept
/// as written rather than guessed at.
pub(crate) fn pdf_date(raw: &str) -> String {
    let s = raw.trim().strip_prefix("D:").unwrap_or(raw.trim());
    let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() < 4 || digits.len() > 14 || digits.len() % 2 == 1 {
        return raw.trim().to_string();
    }
    let part = |i: usize| &digits[i..i + 2];
    let mut out = digits[..4].to_string();
    for (i, sep) in [(4, "-"), (6, "-"), (8, "T"), (10, ":"), (12, ":")] {
        if digits.len() > i {
            out.push_str(sep);
            out.push_str(part(i));
        }
    }
    let zone = &s[digits.len()..];
    if digits.len() >= 10 {
        match zone.chars().next() {
            Some('Z') => out.push('Z'),
            Some(sign @ ('+' | '-')) => {
                let z: String = zone[1..].chars().filter(char::is_ascii_digit).collect();
                if z.len() >= 2 {
                    let mm = z.get(2..4).unwrap_or("00");
                    out.push_str(&format!("{sign}{}:{mm}", &z[..2]));
                }
            }
            _ => {}
        }
    }
    out
}

/// A PDF text string: UTF-16BE or UTF-8 behind its byte-order mark, else
/// PDFDocEncoding.
pub(crate) fn decode_text_string(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return strip_language_escapes(&String::from_utf16_lossy(&units));
    }
    if let Some(rest) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return strip_language_escapes(&String::from_utf8_lossy(rest));
    }
    b.iter().filter_map(|&c| pdf_doc_char(c)).collect()
}

/// A Unicode text string may carry a language tag between two U+001B
/// (ISO 32000-1 §7.9.2.2) — markup, not text. In PDFDocEncoding 0x1B is a
/// character (˙), so this never runs there.
fn strip_language_escapes(s: &str) -> String {
    if !s.contains('\u{1B}') {
        return s.to_string();
    }
    s.split('\u{1B}').step_by(2).collect()
}

/// PDFDocEncoding (ISO 32000-1 Annex D, Table D.2): Latin-1 except where
/// listed. `None` = a code with no Unicode mapping (0x7F, 0x9F, 0xAD).
fn pdf_doc_char(c: u8) -> Option<char> {
    let u: u32 = match c {
        0x18 => 0x02D8,
        0x19 => 0x02C7,
        0x1A => 0x02C6,
        0x1B => 0x02D9,
        0x1C => 0x02DD,
        0x1D => 0x02DB,
        0x1E => 0x02DA,
        0x1F => 0x02DC,
        0x7F => return None,
        0x80 => 0x2022,
        0x81 => 0x2020,
        0x82 => 0x2021,
        0x83 => 0x2026,
        0x84 => 0x2014,
        0x85 => 0x2013,
        0x86 => 0x0192,
        0x87 => 0x2044,
        0x88 => 0x2039,
        0x89 => 0x203A,
        0x8A => 0x2212,
        0x8B => 0x2030,
        0x8C => 0x201E,
        0x8D => 0x201C,
        0x8E => 0x201D,
        0x8F => 0x2018,
        0x90 => 0x2019,
        0x91 => 0x201A,
        0x92 => 0x2122,
        0x93 => 0xFB01,
        0x94 => 0xFB02,
        0x95 => 0x0141,
        0x96 => 0x0152,
        0x97 => 0x0160,
        0x98 => 0x0178,
        0x99 => 0x017D,
        0x9A => 0x0131,
        0x9B => 0x0142,
        0x9C => 0x0153,
        0x9D => 0x0161,
        0x9E => 0x017E,
        0x9F | 0xAD => return None,
        0xA0 => 0x20AC,
        other => other as u32,
    };
    char::from_u32(u)
}

/// The XMP properties (`dc:title`, `dc:creator`, `dc:description`,
/// `dc:subject` / `pdf:Keywords`, `xmp:CreatorTool`, `xmp:CreateDate`,
/// `xmp:ModifyDate`, `pdf:Producer`) and the stream's date stamp. Values may be
/// element text, `rdf:li` items, or attributes of `rdf:Description`.
fn from_xmp(xml: &str) -> (Metadata, Option<String>) {
    let mut m = Metadata::default();
    let mut props: Vec<(String, String)> = Vec::new();
    let mut reader = Reader::from_str(xml);
    let mut stack: Vec<String> = Vec::new();
    // Text since the last tag: a value split by entity references (`A&amp;B`)
    // arrives as several events and is one value.
    let mut text = String::new();
    let mut buf = Vec::new();
    let attrs = |e: &quick_xml::events::BytesStart, props: &mut Vec<(String, String)>| {
        for a in e.attributes().flatten() {
            props.push((
                String::from_utf8_lossy(a.key.as_ref()).into_owned(),
                crate::entities::decode_attr(&a),
            ));
        }
    };
    loop {
        let mut spill = String::new();
        let mut is_entity = false;
        match read_event_folding_entities!(reader, &mut buf, &mut spill, &mut is_entity) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                if name == "rdf:Description" {
                    attrs(&e, &mut props);
                }
                stack.push(name);
                text.clear();
            }
            Ok(Event::Empty(e)) if e.name().as_ref() == b"rdf:Description" => attrs(&e, &mut props),
            Ok(Event::Text(t)) => text.push_str(&t.decode().unwrap_or_default()),
            Ok(Event::End(_)) => {
                // The property is the nearest element that is not RDF syntax.
                let v = text.trim();
                if !v.is_empty() {
                    if let Some(p) = stack.iter().rev().find(|n| !n.starts_with("rdf:")) {
                        props.push((p.clone(), v.to_string()));
                    }
                }
                text.clear();
                stack.pop();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    let first = |k: &str| props.iter().find(|(p, _)| p == k).map(|(_, v)| v.clone());
    let all = |k: &str| {
        props
            .iter()
            .filter(|(p, _)| p == k)
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>()
    };
    m.title = first("dc:title");
    m.author = Some(all("dc:creator").join("; ")).filter(|s| !s.is_empty());
    m.subject = first("dc:description");
    m.keywords = first("pdf:Keywords")
        .map(|k| crate::formats::opc_props::split_keywords(&k))
        .unwrap_or_else(|| all("dc:subject"));
    m.application = first("xmp:CreatorTool");
    m.created = first("xmp:CreateDate");
    m.modified = first("xmp:ModifyDate");
    if let Some(p) = first("pdf:Producer") {
        m.custom.insert("producer".into(), Value::String(p));
    }
    let stamp = first("xmp:MetadataDate").or_else(|| m.modified.clone());
    (m, stamp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_keep_their_precision_and_zone() {
        assert_eq!(
            pdf_date("D:20130117173016-08'00'"),
            "2013-01-17T17:30:16-08:00"
        );
        assert_eq!(pdf_date("D:20130117173016Z"), "2013-01-17T17:30:16Z");
        assert_eq!(pdf_date("D:2013"), "2013");
        assert_eq!(pdf_date("D:201301"), "2013-01");
        assert_eq!(pdf_date("20130117"), "2013-01-17");
        assert_eq!(pdf_date("D:20130117173016"), "2013-01-17T17:30:16");
        assert_eq!(pdf_date("Thursday"), "Thursday");
    }

    #[test]
    fn text_strings_by_their_mark() {
        assert_eq!(
            decode_text_string(&[0xFE, 0xFF, 0x04, 0x1F, 0x04, 0x40]),
            "Пр"
        );
        assert_eq!(decode_text_string(&[0xEF, 0xBB, 0xBF, 0xC3, 0xA9]), "é");
        assert_eq!(decode_text_string(b"caf\xE9 \x84 \x93x"), "café — ﬁx");
    }

    #[test]
    fn xmp_wins_unless_info_was_saved_later() {
        let xml = r#"<x:xmpmeta><rdf:RDF><rdf:Description pdf:Producer="P" xmp:CreatorTool="T" xmp:ModifyDate="2020-01-01T00:00:00Z">
            <dc:title><rdf:Alt><rdf:li xml:lang="x-default">XMP title</rdf:li></rdf:Alt></dc:title>
            <dc:description><rdf:Alt><rdf:li>R&amp;D</rdf:li></rdf:Alt></dc:description>
            <dc:creator><rdf:Seq><rdf:li>A</rdf:li><rdf:li>B</rdf:li></rdf:Seq></dc:creator>
            </rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let (xmp, stamp) = from_xmp(xml);
        assert_eq!(xmp.author.as_deref(), Some("A; B"));
        assert_eq!(xmp.subject.as_deref(), Some("R&D"));
        assert_eq!(xmp.custom["producer"], "P");
        assert_eq!(stamp.as_deref(), Some("2020-01-01T00:00:00Z"));
        // Info saved one minute later, in another zone: Info is authoritative.
        let info = |m: &str| Metadata {
            title: Some("Info title".into()),
            modified: Some(m.into()),
            ..Metadata::default()
        };
        let later = utc_key("2019-12-31T19:01:00-05:00") > utc_key("2020-01-01T00:00:00Z");
        assert!(later);
        let m = merge(info("2019-12-31T19:01:00-05:00"), xmp.clone());
        assert_eq!(m.title.as_deref(), Some("Info title"));
        assert_eq!(
            m.application.as_deref(),
            Some("T"),
            "the loser still fills gaps"
        );
        // Info saved earlier: XMP is authoritative.
        assert!(utc_key("2019-12-31T18:59:00-05:00") < utc_key("2020-01-01T00:00:00Z"));
        // Minute precision with a zone, fractional seconds.
        assert_eq!(
            utc_key("2020-02-27T10:01-06:00"),
            utc_key("2020-02-27T16:01:00Z")
        );
        assert_eq!(
            utc_key("2020-02-27T16:01:00.250Z"),
            utc_key("2020-02-27T16:01:00Z")
        );
        assert_eq!(utc_key("2020-02-27"), utc_key("2020-02-27T00:00:00Z"));
        assert_eq!(merge(xmp, info("x")).title.as_deref(), Some("XMP title"));
    }

    #[test]
    fn language_escapes_are_not_text() {
        let mut b = vec![0xFE, 0xFF];
        for c in "\u{1B}en\u{1B}Hello".encode_utf16() {
            b.extend(c.to_be_bytes());
        }
        assert_eq!(decode_text_string(&b), "Hello");
        assert_eq!(
            decode_text_string(b"\x1Ba"),
            "\u{2D9}a",
            "0x1B is a character in PDFDocEncoding"
        );
    }
}
