//! Cell comments, classic notes and threaded ones. They are no part of a
//! sheet's text: the structured document and Markdown carry them.
//!
//! - xlsx family: the parts the sheet's relationships name (`comments`,
//!   `threadedComment`) and the workbook's `person` list; `.xlsb` writes the
//!   classic ones in binary.
//! - `.xls`: `NOTE` records, and the text box each one's object holds.
//! - `.ods`: `office:annotation` inside a cell.
//!
//! What a hostile file can multiply is bounded by [`Limits`].

use std::collections::HashMap;
use std::io::{BufReader, Read, Seek};

use quick_xml::events::Event;
use zip::ZipArchive;

use super::common::{parse_cell_ref, resolve_target, sheet_rels_path};
use super::common::{MAX_SHEET_COLS, MAX_SHEET_ROWS};
use super::hidden::{biff12_record, le16, le32};
use super::page_aware::col_index_to_letter;
use crate::document::Comment;
use crate::entities::{decode_attr, decode_attr_value, read_event_folding_entities};

/// Comments kept per workbook.
const MAX_COMMENTS: usize = 10_000;
/// Bytes of text kept of each.
const MAX_TEXT: usize = 32 << 10;
/// Of an author's name or a date.
const MAX_NAME: usize = 255;
/// Bytes of comment parts unpacked per workbook, however often the sheets
/// name the same one.
const MAX_PART_BYTES: u64 = 64 << 20;

/// What the workbook has left.
pub(super) struct Limits {
    comments: usize,
    bytes: u64,
    next_id: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            comments: MAX_COMMENTS,
            bytes: MAX_PART_BYTES,
            next_id: 0,
        }
    }
}

/// A comment as read, before it is numbered.
#[derive(Default)]
pub(super) struct Raw {
    /// Row and column, from 0.
    pub at: (usize, usize),
    pub author: String,
    pub date: String,
    pub text: String,
    /// The file's id of it, and of the one it answers.
    pub key: String,
    pub parent: String,
    pub resolved: bool,
}

/// Add as much of `more` as keeps `into` within `max` bytes.
fn append(into: &mut String, more: &str, max: usize) {
    let mut end = max.saturating_sub(into.len()).min(more.len());
    while !more.is_char_boundary(end) {
        end -= 1;
    }
    into.push_str(&more[..end]);
}

fn short(s: &str) -> String {
    let mut out = String::new();
    append(&mut out, s, MAX_NAME);
    out
}

/// A sheet's comments in cell order, numbered through the workbook; replies
/// stay after the comment they answer.
pub(super) fn finish(mut raws: Vec<Raw>, limits: &mut Limits) -> Vec<Comment> {
    raws.retain(|r| {
        r.at.0 < MAX_SHEET_ROWS && r.at.1 < MAX_SHEET_COLS && !r.text.trim().is_empty()
    });
    raws.sort_by_key(|r| r.at);
    raws.truncate(limits.comments);
    limits.comments -= raws.len();
    let mut ids = HashMap::new();
    raws.into_iter()
        .map(|r| {
            let id = limits.next_id.to_string();
            limits.next_id += 1;
            if !r.key.is_empty() {
                ids.insert(r.key, id.clone());
            }
            let said = |s: String| (!s.is_empty()).then_some(s);
            Comment {
                id,
                author: said(r.author),
                date: said(r.date),
                text: r.text.trim().to_string(),
                parent: ids.get(&r.parent).cloned(),
                resolved: r.resolved,
                cell: Some(format!("{}{}", col_index_to_letter(r.at.1), r.at.0 + 1)),
                ..Comment::default()
            }
        })
        .collect()
}

// ── xlsx family ──────────────────────────────────────────────────────────────

/// `(type, target)` of each relationship of the part at `rels`.
fn relationships<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    rels: &str,
    limits: &mut Limits,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    elements(archive, rels, limits, |event| relationship(event, &mut out));
    out
}

fn relationship(event: Event, out: &mut Vec<(String, String)>) {
    let Event::Start(e) = event else { return };
    if e.local_name().as_ref() != b"Relationship" {
        return;
    }
    let attribute = |name: &[u8]| {
        let a = e.attributes().flatten().find(|a| a.key.as_ref() == name);
        a.map(|a| decode_attr(&a)).unwrap_or_default()
    };
    if out.len() < 1000 {
        out.push((attribute(b"Type"), attribute(b"Target")));
    }
}

/// Hand `each` the events of the XML part `name`, an empty element as a start
/// and an end, as far as the limit on unpacked bytes goes.
fn elements<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    limits: &mut Limits,
    each: impl FnMut(Event),
) {
    if let Ok(part) = archive.by_name(name) {
        events(part, limits, each);
    }
}

/// [`elements`] of a part's bytes.
fn events(part: impl Read, limits: &mut Limits, mut each: impl FnMut(Event)) {
    let mut part = part.take(limits.bytes);
    let mut xml = quick_xml::Reader::from_reader(BufReader::new(&mut part));
    xml.config_mut().expand_empty_elements = true;
    let mut buf = Vec::new();
    loop {
        let mut spill = String::new();
        match read_event_folding_entities!(xml, &mut buf, &mut spill) {
            Ok(Event::Eof) | Err(_) => break,
            // Text like any other.
            Ok(Event::CData(data)) => {
                let text = String::from_utf8_lossy(&data);
                each(Event::Text(quick_xml::events::BytesText::from_escaped(
                    text,
                )));
            }
            Ok(event) => each(event),
        }
        buf.clear();
    }
    drop(xml);
    limits.bytes = part.limit();
}

/// The workbook's `person` list: id to display name.
pub(super) fn persons<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    // `xl/_rels/workbook.xml.rels`, when it has been unpacked already.
    workbook_rels: Option<&[u8]>,
    limits: &mut Limits,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for rels in ["xl/_rels/workbook.xml.rels", "xl/_rels/workbook.bin.rels"] {
        let found = match workbook_rels.filter(|_| rels.ends_with(".xml.rels")) {
            Some(bytes) => {
                let mut found = Vec::new();
                events(bytes, limits, |event| relationship(event, &mut found));
                found
            }
            None => relationships(archive, rels, limits),
        };
        for (kind, target) in found {
            if !kind.ends_with("/person") {
                continue;
            }
            elements(archive, &resolve_target("xl", &target), limits, |event| {
                let Event::Start(e) = event else { return };
                let attribute = |name: &[u8]| {
                    let a = e.attributes().flatten().find(|a| a.key.as_ref() == name);
                    a.map(|a| decode_attr(&a)).unwrap_or_default()
                };
                if e.local_name().as_ref() == b"person" && out.len() < MAX_COMMENTS {
                    out.insert(attribute(b"id"), short(&attribute(b"displayName")));
                }
            });
        }
    }
    out
}

/// The comments of the sheet at `part` ("xl/worksheets/sheet1.xml"). Where a
/// cell has a thread, the classic note standing in for it for older readers
/// is left out.
pub(super) fn ooxml<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    part: &str,
    persons: &HashMap<String, String>,
    limits: &mut Limits,
) -> Vec<Raw> {
    let dir = part.rsplit_once('/').map_or("xl", |(dir, _)| dir);
    let rels = sheet_rels_path(part.strip_prefix("xl/").unwrap_or(part));
    let (mut notes, mut threaded) = (Vec::new(), Vec::new());
    for (kind, target) in relationships(archive, &rels, limits) {
        let target = resolve_target(dir, &target);
        if kind.ends_with("/threadedComment") {
            xml_comments(archive, &target, persons, limits, &mut threaded);
        } else if !kind.ends_with("/comments") {
            continue;
        } else if target.ends_with(".bin") {
            binary_comments(archive, &target, limits, &mut notes);
        } else {
            xml_comments(archive, &target, persons, limits, &mut notes);
        }
    }
    if !threaded.is_empty() {
        let cells: std::collections::HashSet<_> = threaded.iter().map(|r| r.at).collect();
        notes.retain(|n| !cells.contains(&n.at));
        notes.append(&mut threaded);
    }
    notes
}

/// A classic `comments` part or a `threadedComment` one.
fn xml_comments<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    persons: &HashMap<String, String>,
    limits: &mut Limits,
    out: &mut Vec<Raw>,
) {
    let room = limits.comments;
    let mut authors: Vec<String> = Vec::new();
    let mut now: Option<Raw> = None;
    // Inside `<author>`, a comment's text, and phonetic guides over it.
    let (mut in_author, mut in_text, mut phonetic) = (false, false, false);
    let mut threaded = false;
    elements(archive, name, limits, |event| match event {
        Event::Start(e) => match e.local_name().as_ref() {
            b"author" if authors.len() < MAX_COMMENTS => {
                authors.push(String::new());
                in_author = true;
            }
            tag @ (b"comment" | b"threadedComment") => {
                let mut raw = Raw::default();
                for a in e.attributes().flatten() {
                    let value = decode_attr(&a);
                    match a.key.as_ref() {
                        b"ref" => {
                            raw.at = parse_cell_ref(&value).unwrap_or((MAX_SHEET_ROWS, 0));
                        }
                        b"authorId" => {
                            let author = value.parse().ok().and_then(|i: usize| authors.get(i));
                            raw.author = author.cloned().unwrap_or_default();
                        }
                        b"personId" => {
                            raw.author = persons.get(&value).cloned().unwrap_or_default();
                        }
                        b"dT" => raw.date = short(&value),
                        b"id" if tag == b"threadedComment" => raw.key = short(&value),
                        b"parentId" => raw.parent = short(&value),
                        b"done" => raw.resolved = matches!(value.as_str(), "1" | "true"),
                        _ => {}
                    }
                }
                threaded = tag == b"threadedComment";
                now = Some(raw);
            }
            // A classic note's text is in `<t>` runs, a threaded one's in
            // `<text>` itself.
            b"t" => in_text = !phonetic,
            b"text" => in_text = threaded,
            b"rPh" => phonetic = true,
            _ => {}
        },
        Event::End(e) => match e.local_name().as_ref() {
            b"author" => in_author = false,
            b"t" | b"text" => in_text = false,
            b"rPh" => phonetic = false,
            b"comment" | b"threadedComment" => {
                if let Some(raw) = now.take() {
                    if out.len() < room {
                        out.push(raw);
                    }
                }
            }
            _ => {}
        },
        Event::Text(t) => {
            let text = String::from_utf8_lossy(&t);
            if in_author {
                if let Some(author) = authors.last_mut() {
                    append(author, &text, MAX_NAME);
                }
            } else if let (true, Some(raw)) = (in_text, now.as_mut()) {
                append(&mut raw.text, &text, MAX_TEXT);
            }
        }
        _ => {}
    });
}

/// An `XLWideString` at the start of `b`: a count, then UTF-16.
fn wide(b: &[u8], max: usize) -> String {
    let count = le32(b, 0).unwrap_or(0);
    let units = b.get(4..).unwrap_or_default().chunks_exact(2);
    let units = units.take(count).map(|c| u16::from_le_bytes([c[0], c[1]]));
    let mut out = String::new();
    for c in char::decode_utf16(units) {
        let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}

/// BIFF12: `BrtCommentAuthor` (632), `BrtBeginComment` (635) and the
/// `BrtCommentText` (637) after it.
fn binary_comments<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    limits: &mut Limits,
    out: &mut Vec<Raw>,
) {
    let Ok(part) = archive.by_name(name) else {
        return;
    };
    let mut part = BufReader::new(part.take(limits.bytes));
    let mut authors: Vec<String> = Vec::new();
    let mut now: Option<Raw> = None;
    let mut record = Vec::new();
    // No record of interest says more than this.
    while let Some(kind) = biff12_record(&mut part, &mut record, 4 * MAX_TEXT) {
        match kind {
            632 if authors.len() < MAX_COMMENTS => authors.push(wide(&record, MAX_NAME)),
            635 => {
                let author = le32(&record, 0).and_then(|i| authors.get(i));
                now = Some(Raw {
                    at: (
                        le32(&record, 4).unwrap_or(MAX_SHEET_ROWS),
                        le32(&record, 12).unwrap_or(0),
                    ),
                    author: author.cloned().unwrap_or_default(),
                    ..Raw::default()
                });
            }
            // A flags byte, then the string.
            637 => {
                if let Some(mut raw) = now.take().filter(|_| out.len() < limits.comments) {
                    raw.text = wide(record.get(1..).unwrap_or_default(), MAX_TEXT);
                    out.push(raw);
                }
            }
            _ => {}
        }
    }
    limits.bytes = part.into_inner().limit();
}

// ── xls ──────────────────────────────────────────────────────────────────────

/// What a sheet's records have said so far about its notes.
#[derive(Default)]
pub(super) struct Biff {
    /// The object last described, and the text of each.
    object: Option<usize>,
    texts: HashMap<usize, String>,
    /// The text box whose `CONTINUE` records are being read: its object and
    /// the characters still to come.
    open: Option<(usize, usize)>,
    notes: Vec<(usize, Raw)>,
    /// Set for BIFF5, where a `NOTE` holds its text itself, in this code page.
    code_page: Option<&'static encoding_rs::Encoding>,
    /// The cell and bytes of each such note.
    old_notes: Vec<((usize, usize), Vec<u8>)>,
}

/// An `XLUnicodeString` without its count: a flags byte, then `count`
/// characters of one or two bytes. Returns how many were there.
fn characters(b: &[u8], count: usize, into: &mut String, max: usize) -> usize {
    let Some((flags, b)) = b.split_first() else {
        return 0;
    };
    let units: Vec<u16> = if flags & 1 != 0 {
        let pairs = b.chunks_exact(2).take(count);
        pairs.map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
    } else {
        b.iter().take(count).map(|&c| c.into()).collect()
    };
    append(into, &String::from_utf16_lossy(&units), max);
    units.len()
}

impl Biff {
    /// Reads BIFF8, or BIFF5 when given the workbook's code page.
    pub fn new(code_page: Option<&'static encoding_rs::Encoding>) -> Biff {
        Biff {
            code_page,
            ..Biff::default()
        }
    }

    /// `NOTE` of BIFF5: row, column, length, text. A long text goes on in
    /// further ones whose row is `0xFFFF` and length that of their part.
    fn old_note(&mut self, body: &[u8]) {
        let (Some(row), Some(column), Some(length)) = (le16(body, 0), le16(body, 2), le16(body, 4))
        else {
            return;
        };
        let text = body.get(6..).unwrap_or_default();
        let text = &text[..text.len().min(length)];
        if row != 0xFFFF {
            if self.old_notes.len() < MAX_COMMENTS {
                self.old_notes.push(((row, column), text.to_vec()));
            }
        } else if let Some((_, held)) = self.old_notes.last_mut() {
            held.extend_from_slice(&text[..text.len().min(MAX_TEXT.saturating_sub(held.len()))]);
        }
    }

    /// One record of the sheet's substream.
    pub fn record(&mut self, id: usize, body: &[u8]) {
        if self.code_page.is_some() {
            if id == 0x001C {
                self.old_note(body);
            }
            return;
        }
        if let Some((object, left)) = self.open.take() {
            if id == 0x003C {
                let text = self.texts.entry(object).or_default();
                let left = left.saturating_sub(characters(body, left, text, MAX_TEXT));
                self.open = (left > 0).then_some((object, left));
                return;
            }
        }
        match id {
            // OBJ: its first part, `ftCmo`, gives the object's id.
            0x005D if le16(body, 0) == Some(0x15) => self.object = le16(body, 6),
            // TXO: the text follows in `CONTINUE` records.
            0x01B6 => {
                let length = le16(body, 10).unwrap_or(0);
                if let Some(object) = self.object.take().filter(|_| length > 0) {
                    if self.texts.len() < MAX_COMMENTS {
                        self.texts.entry(object).or_default().clear();
                        self.open = Some((object, length));
                    }
                }
            }
            // NOTE: row, column, flags, object, author.
            0x001C if self.notes.len() < MAX_COMMENTS => {
                let (Some(row), Some(column), Some(object), Some(count)) =
                    (le16(body, 0), le16(body, 2), le16(body, 6), le16(body, 8))
                else {
                    return;
                };
                let mut raw = Raw {
                    at: (row, column),
                    ..Raw::default()
                };
                let author = body.get(10..).unwrap_or_default();
                characters(author, count, &mut raw.author, MAX_NAME);
                self.notes.push((object, raw));
            }
            _ => {}
        }
    }

    /// The sheet's notes with their text. A text box is one note's.
    pub fn finish(mut self) -> Vec<Raw> {
        if let Some(code_page) = self.code_page {
            let notes = self.old_notes.into_iter();
            return notes
                .map(|(at, bytes)| {
                    let mut raw = Raw {
                        at,
                        ..Raw::default()
                    };
                    let (text, _) = code_page.decode_without_bom_handling(&bytes);
                    append(&mut raw.text, &text, MAX_TEXT);
                    raw
                })
                .collect();
        }
        let notes = self.notes.into_iter();
        notes
            .map(|(object, mut raw)| {
                raw.text = self.texts.remove(&object).unwrap_or_default();
                raw
            })
            .collect()
    }
}

// ── ods ──────────────────────────────────────────────────────────────────────

/// An `office:annotation` being read, one tag at a time.
#[derive(Default)]
pub(super) struct Odf {
    raw: Raw,
    field: Field,
}

#[derive(Default, PartialEq)]
enum Field {
    #[default]
    None,
    Author,
    Date,
    Text,
}

impl Odf {
    pub fn new(at: (usize, usize), attributes: &[(Vec<u8>, String)]) -> Odf {
        let resolved = attributes
            .iter()
            .any(|(k, v)| k.ends_with(b":resolved") && v == "true");
        Odf {
            raw: Raw {
                at,
                resolved,
                ..Raw::default()
            },
            field: Field::None,
        }
    }

    /// A CDATA section, taken as it is, and the text after it.
    pub fn cdata(&mut self, data: &[u8], after: &[u8]) {
        let (into, max) = match self.field {
            Field::None => return,
            Field::Author => (&mut self.raw.author, MAX_NAME),
            Field::Date => (&mut self.raw.date, MAX_NAME),
            Field::Text => (&mut self.raw.text, MAX_TEXT),
        };
        append(into, &String::from_utf8_lossy(data), max);
        append(into, &decode_attr_value(after), max);
    }

    /// The tag `name`, its attributes, and the text up to the next tag.
    pub fn tag(&mut self, name: &[u8], attributes: &[(Vec<u8>, String)], after: &[u8]) {
        match name {
            b"dc:creator" => self.field = Field::Author,
            b"dc:date" => self.field = Field::Date,
            b"/dc:creator" | b"/dc:date" => self.field = Field::None,
            b"text:p" | b"text:h" => {
                if !self.raw.text.is_empty() {
                    append(&mut self.raw.text, "\n", MAX_TEXT);
                }
                self.field = Field::Text;
            }
            b"/text:p" | b"/text:h" => self.field = Field::None,
            _ if self.field != Field::Text => {}
            b"text:tab" => append(&mut self.raw.text, "\t", MAX_TEXT),
            b"text:line-break" => append(&mut self.raw.text, "\n", MAX_TEXT),
            b"text:s" => {
                let count = attributes.iter().find(|(k, _)| k == b"text:c");
                let count = count
                    .and_then(|(_, v)| v.parse::<usize>().ok())
                    .unwrap_or(1);
                append(
                    &mut self.raw.text,
                    &" ".repeat(count.min(MAX_NAME)),
                    MAX_TEXT,
                );
            }
            _ => {}
        }
        let (into, max) = match self.field {
            Field::None => return,
            Field::Author => (&mut self.raw.author, MAX_NAME),
            Field::Date => (&mut self.raw.date, MAX_NAME),
            Field::Text => (&mut self.raw.text, MAX_TEXT),
        };
        if !after.is_empty() {
            append(into, &decode_attr_value(after), max);
        }
    }

    pub fn finish(self) -> Raw {
        self.raw
    }
}
