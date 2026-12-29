//! Document properties from the OLE property sets [MS-OLEPS] of a Compound
//! File, shared by the binary Office formats (`.doc`, `.ppt`, `.xls`).
//!
//! Every offset and count comes from the file. Anything that does not fit is
//! left out; a broken property set never fails the document.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};

use encoding_rs::{Encoding, MACINTOSH, UTF_16LE, UTF_8, WINDOWS_1257, WINDOWS_1258, WINDOWS_874};
use serde_json::Value;

use crate::document::Metadata;

const MAX_STREAM: u64 = 10 * 1024 * 1024;
/// Bounds on what one hostile set can make us decode.
const MAX_PROPS: usize = 1000;
const MAX_STRING: usize = 64 * 1024;

const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_BOOL: u16 = 11;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_FILETIME: u16 = 64;

enum Prop {
    Int(i64),
    Bool(bool),
    Text(String),
    Time(u64),
}

fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    let b = d.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes(b.try_into().ok()?))
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    let b = d.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(b.try_into().ok()?))
}

pub(crate) fn encoding_of(codepage: u16) -> &'static Encoding {
    match codepage {
        1200 => UTF_16LE,
        65001 => UTF_8,
        874 => WINDOWS_874,
        1257 => WINDOWS_1257,
        1258 => WINDOWS_1258,
        10000 => MACINTOSH,
        other => crate::formats::rtf::encoding::codepage_to_encoding(other.into()),
    }
}

fn decode(bytes: &[u8], codepage: u16) -> String {
    let (text, _) = encoding_of(codepage).decode_without_bom_handling(bytes);
    text.split('\0').next().unwrap_or("").trim().to_string()
}

/// One property set: where it starts, and where each property id's value is.
struct Set<'a> {
    data: &'a [u8],
    offsets: HashMap<u32, usize>,
    codepage: u16,
}

impl<'a> Set<'a> {
    fn parse(stream: &'a [u8], index: usize) -> Option<Self> {
        if u16_at(stream, 0)? != 0xFFFE || index >= u32_at(stream, 24)?.min(2) as usize {
            return None;
        }
        // Header is 28 bytes, then (16-byte FMTID, u32 offset) per set.
        let start = u32_at(stream, 28 + index * 20 + 16)? as usize;
        let data = stream.get(start..)?;
        let count = (u32_at(data, 4)? as usize).min(MAX_PROPS);
        let mut offsets = HashMap::new();
        for i in 0..count {
            let (Some(id), Some(at)) = (u32_at(data, 8 + i * 8), u32_at(data, 12 + i * 8)) else {
                break;
            };
            offsets.entry(id).or_insert(at as usize);
        }
        let mut set = Set {
            data,
            offsets,
            codepage: 1252,
        };
        // Property 1 is the code page, a VT_I2 read as unsigned (65001 is -535).
        if let Some(Prop::Int(cp)) = set.get(1) {
            set.codepage = cp as u16;
        }
        Some(set)
    }

    fn get(&self, id: u32) -> Option<Prop> {
        let at = *self.offsets.get(&id)?;
        let kind = u16_at(self.data, at)?;
        let body = at.checked_add(4)?;
        Some(match kind {
            VT_I2 => Prop::Int((u16_at(self.data, body)? as i16).into()),
            VT_I4 => Prop::Int((u32_at(self.data, body)? as i32).into()),
            VT_BOOL => Prop::Bool(u16_at(self.data, body)? != 0),
            VT_LPSTR | VT_LPWSTR => {
                let count = u32_at(self.data, body)? as usize;
                let (len, codepage) = if kind == VT_LPWSTR {
                    (count.checked_mul(2)?, 1200)
                } else {
                    (count, self.codepage)
                };
                if len > MAX_STRING {
                    return None;
                }
                let from = body.checked_add(4)?;
                let bytes = self.data.get(from..from.checked_add(len)?)?;
                Prop::Text(decode(bytes, codepage))
            }
            VT_FILETIME => {
                let low = u32_at(self.data, body)? as u64;
                let high = u32_at(self.data, body.checked_add(4)?)? as u64;
                Prop::Time(high << 32 | low)
            }
            _ => return None,
        })
    }

    fn text(&self, id: u32) -> Option<String> {
        match self.get(id)? {
            Prop::Text(s) if !s.is_empty() => Some(s),
            _ => None,
        }
    }

    fn date(&self, id: u32) -> Option<String> {
        match self.get(id)? {
            Prop::Time(t) => date(t),
            _ => None,
        }
    }

    fn stats(&self, meta: &mut Metadata, ids: &[(u32, &str)]) {
        for (id, key) in ids {
            if let Some(Prop::Int(n)) = self.get(*id) {
                meta.stats.insert((*key).to_string(), Value::from(n));
            }
        }
    }

    /// Property 0 of the user-defined set: the names of the other properties.
    fn dictionary(&self) -> Vec<(u32, String)> {
        let mut out = Vec::new();
        let Some(&start) = self.offsets.get(&0) else {
            return out;
        };
        let count = u32_at(self.data, start).unwrap_or(0) as usize;
        let mut at = start.saturating_add(4);
        let mut seen = HashSet::new();
        for _ in 0..count.min(MAX_PROPS) {
            let (Some(id), Some(chars)) = (
                u32_at(self.data, at),
                u32_at(self.data, at.saturating_add(4)),
            ) else {
                break;
            };
            // UTF-16 names count characters and are padded to 4 bytes.
            let wide = self.codepage == 1200;
            let len = (chars as usize).saturating_mul(if wide { 2 } else { 1 });
            let from = at.saturating_add(8);
            if len > MAX_STRING {
                break;
            }
            let Some(bytes) = self.data.get(from..from.saturating_add(len)) else {
                break;
            };
            if seen.insert(id) {
                out.push((id, decode(bytes, self.codepage)));
            }
            at = from + if wide { len.next_multiple_of(4) } else { len };
        }
        out
    }
}

/// FILETIME as `2021-05-02T17:55:17Z`, the form OOXML writes. Zero and other
/// pre-1970 values mean "never set".
fn date(filetime: u64) -> Option<String> {
    let text = crate::formats::msg::extract::filetime_to_iso(filetime)?;
    (text.len() == 19).then(|| format!("{}Z", text.replace(' ', "T")))
}

fn apply_summary(meta: &mut Metadata, set: &Set) {
    meta.title = set.text(2);
    meta.subject = set.text(3);
    meta.author = set.text(4);
    if let Some(k) = set.text(5) {
        meta.keywords = super::opc_props::split_keywords(&k);
    }
    meta.description = set.text(6);
    meta.template = set.text(7);
    meta.last_modified_by = set.text(8);
    meta.revision = set.text(9);
    // Editing time is a FILETIME holding a duration.
    if let Some(Prop::Time(t)) = set.get(10) {
        meta.stats
            .insert("edit_minutes".into(), Value::from(t / 600_000_000));
    }
    if let Some(d) = set.date(11) {
        meta.custom.insert("lastPrinted".into(), Value::String(d));
    }
    meta.created = set.date(12);
    meta.modified = set.date(13);
    set.stats(meta, &[(14, "pages"), (15, "words"), (16, "characters")]);
    meta.application = set.text(18);
}

fn apply_document_summary(meta: &mut Metadata, set: &Set) {
    meta.category = set.text(2);
    meta.company = set.text(15);
    meta.language = set.text(28);
    set.stats(
        meta,
        &[
            (5, "lines"),
            (6, "paragraphs"),
            (7, "slides"),
            (8, "notes"),
            (9, "hidden_slides"),
            (17, "characters_with_spaces"),
        ],
    );
    for (id, key) in [(14, "manager"), (27, "contentStatus")] {
        if let Some(v) = set.text(id) {
            meta.custom.insert(key.into(), Value::String(v));
        }
    }
}

fn apply_user_defined(meta: &mut Metadata, set: &Set) {
    for (id, name) in set.dictionary() {
        let value = match set.get(id) {
            Some(Prop::Int(n)) => Value::from(n),
            Some(Prop::Bool(b)) => Value::Bool(b),
            Some(Prop::Text(s)) if !s.is_empty() => Value::String(s),
            Some(Prop::Time(t)) => match date(t) {
                Some(d) => Value::String(d),
                _ => continue,
            },
            _ => continue,
        };
        if !name.is_empty() {
            meta.custom.insert(name, value);
        }
    }
}

fn read_streams(data: &[u8]) -> Metadata {
    let mut meta = Metadata::default();
    let Ok(mut file) = cfb::CompoundFile::open(Cursor::new(data)) else {
        return meta;
    };
    let mut stream = |name: &str| {
        let mut buf = Vec::new();
        let s = file.open_stream(name).ok()?;
        s.take(MAX_STREAM).read_to_end(&mut buf).ok()?;
        Some(buf)
    };
    if let Some(bytes) = stream("/\u{5}SummaryInformation") {
        if let Some(set) = Set::parse(&bytes, 0) {
            apply_summary(&mut meta, &set);
        }
    }
    if let Some(bytes) = stream("/\u{5}DocumentSummaryInformation") {
        if let Some(set) = Set::parse(&bytes, 0) {
            apply_document_summary(&mut meta, &set);
        }
        if let Some(set) = Set::parse(&bytes, 1) {
            apply_user_defined(&mut meta, &set);
        }
    }
    meta
}

/// The properties of a Compound File; empty for anything else (an `.xls` that
/// is really HTML, say).
pub(crate) fn read(data: &[u8]) -> Metadata {
    std::panic::catch_unwind(|| read_streams(data)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A property-set stream with one or two sets of `(id, typed value)`.
    fn stream(sets: &[Vec<(u32, Vec<u8>)>]) -> Vec<u8> {
        let mut out = vec![0xFE, 0xFF];
        out.resize(24, 0);
        out.extend((sets.len() as u32).to_le_bytes());
        let mut bodies = Vec::new();
        for props in sets {
            let start = 28 + sets.len() * 20 + bodies.len();
            out.extend([0u8; 16]);
            out.extend((start as u32).to_le_bytes());
            let mut at = 8 + props.len() * 8;
            let mut table = Vec::new();
            for (id, value) in props {
                table.extend(id.to_le_bytes());
                table.extend((at as u32).to_le_bytes());
                at += value.len();
            }
            bodies.extend((at as u32).to_le_bytes());
            bodies.extend((props.len() as u32).to_le_bytes());
            bodies.extend(table);
            props.iter().for_each(|(_, v)| bodies.extend(v));
        }
        out.extend(bodies);
        out
    }

    fn value(kind: u16, body: &[u8]) -> Vec<u8> {
        let mut v = (kind as u32).to_le_bytes().to_vec();
        v.extend(body);
        v
    }

    fn lpstr(s: &str) -> Vec<u8> {
        let mut body = (s.len() as u32 + 1).to_le_bytes().to_vec();
        body.extend(s.as_bytes());
        body.push(0);
        value(VT_LPSTR, &body)
    }

    fn compound(streams: &[(&str, &[u8])]) -> Vec<u8> {
        let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        for (name, bytes) in streams {
            file.create_stream(name).unwrap().write_all(bytes).unwrap();
        }
        file.flush().unwrap();
        file.into_inner().into_inner()
    }

    fn sample() -> (Vec<u8>, Vec<u8>) {
        let utf8 = value(VT_I2, &65001u16.to_le_bytes());
        // 2021-05-02T17:55:17Z
        let created = value(VT_FILETIME, &132_644_517_170_000_000u64.to_le_bytes());
        let summary = stream(&[vec![
            (1, utf8.clone()),
            (2, lpstr("Отчёт")),
            (4, lpstr("Ann")),
            (5, lpstr("a; b")),
            (12, created),
            (14, value(VT_I4, &3i32.to_le_bytes())),
        ]]);
        let mut names = 1u32.to_le_bytes().to_vec();
        names.extend(2u32.to_le_bytes());
        names.extend(6u32.to_le_bytes());
        names.extend(b"Owner\0");
        let document = stream(&[
            vec![(1, utf8.clone()), (15, lpstr("Acme"))],
            vec![(0, names), (1, utf8), (2, lpstr("Ops"))],
        ]);
        (summary, document)
    }

    #[test]
    fn property_sets_fill_the_metadata() {
        let (summary, document) = sample();
        let meta = read(&compound(&[
            ("/\u{5}SummaryInformation", &summary),
            ("/\u{5}DocumentSummaryInformation", &document),
        ]));
        assert_eq!(meta.title.as_deref(), Some("Отчёт"));
        assert_eq!(meta.author.as_deref(), Some("Ann"));
        assert_eq!(meta.keywords, ["a", "b"]);
        assert_eq!(meta.created.as_deref(), Some("2021-05-02T17:55:17Z"));
        assert_eq!(meta.stats["pages"], Value::from(3));
        assert_eq!(meta.company.as_deref(), Some("Acme"));
        assert_eq!(meta.custom["Owner"], Value::from("Ops"));
    }

    #[test]
    fn broken_property_sets_are_ignored_not_fatal() {
        let (summary, document) = sample();
        for stream in [&summary, &document] {
            for cut in 0..stream.len() {
                read(&compound(&[("/\u{5}SummaryInformation", &stream[..cut])]));
                read(&compound(&[(
                    "/\u{5}DocumentSummaryInformation",
                    &stream[..cut],
                )]));
            }
            for at in 0..stream.len() {
                let mut bad = stream.clone();
                bad[at] = 0xFF;
                read(&compound(&[("/\u{5}SummaryInformation", &bad)]));
                read(&compound(&[("/\u{5}DocumentSummaryInformation", &bad)]));
            }
        }
        assert!(read(b"<html><title>not a compound file</title>")
            .title
            .is_none());
    }
}
