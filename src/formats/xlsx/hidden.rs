//! Hidden sheets, rows and columns. They are read like any others; this is
//! only how they are marked.
//!
//! calamine reports a sheet's visibility. Hidden rows and columns are read
//! here from the same parts, by looking at those elements only; so are the
//! merged ranges and, when asked for, the comments, to spare a second pass
//! over each sheet.

use std::io::{BufReader, Read};

use quick_xml::events::Event;
use serde_json::{json, Value};

use super::comments::{self, Limits};
use super::common::{parse_range_ref, resolve_sheet_part, MAX_SHEET_COLS, MAX_SHEET_ROWS};
use super::grid::CFB_MAGIC;
use super::merged::{self, Rect};
use super::page_aware::col_index_to_letter;
use crate::document::Comment;

/// Separate runs kept per sheet and axis; a hostile file gets no more.
const MAX_RANGES: usize = 10_000;

/// First and last index of a run, from 0.
type Ranges = Vec<(usize, usize)>;

#[derive(Clone, Default)]
pub(crate) struct Hidden {
    /// `"hidden"` or `"very_hidden"`.
    pub sheet: Option<String>,
    pub rows: Ranges,
    pub columns: Ranges,
    /// The merged ranges, sorted.
    pub merged: Vec<Rect>,
    /// The sheet's comments, when they were asked for.
    pub comments: Vec<Comment>,
}

impl Hidden {
    fn visibility(visible: calamine::SheetVisible) -> Option<String> {
        match visible {
            calamine::SheetVisible::Visible => None,
            calamine::SheetVisible::Hidden => Some("hidden".into()),
            calamine::SheetVisible::VeryHidden => Some("very_hidden".into()),
        }
    }

    /// Mark a chunk that shows these sheet rows (from 0) and columns: each
    /// key is written only when it has something to say.
    pub fn stamp(
        &self,
        metadata: &mut Value,
        rows: impl IntoIterator<Item = usize>,
        columns: std::ops::RangeInclusive<usize>,
    ) {
        let Some(map) = metadata.as_object_mut() else {
            return;
        };
        if self.sheet.is_some() {
            map.insert("sheet_hidden".into(), json!(true));
        }
        if !self.rows.is_empty() {
            let rows: Vec<usize> = rows
                .into_iter()
                .filter(|&r| contains(&self.rows, r))
                .map(|r| r + 1)
                .collect();
            if !rows.is_empty() {
                map.insert("hidden_rows".into(), json!(rows));
            }
        }
        if !self.columns.is_empty() {
            let columns: Vec<String> = columns
                .filter(|&c| contains(&self.columns, c))
                .map(col_index_to_letter)
                .collect();
            if !columns.is_empty() {
                map.insert("hidden_columns".into(), json!(columns));
            }
        }
    }

    /// The runs as the structured document writes them: `"3"`, `"5:9"`.
    pub fn row_names(&self) -> Vec<String> {
        names(&self.rows, |r| (r + 1).to_string())
    }

    pub fn column_names(&self) -> Vec<String> {
        names(&self.columns, col_index_to_letter)
    }

    /// The reverse of [`Hidden::row_names`] and [`Hidden::column_names`].
    pub fn from_names(sheet: Option<String>, rows: &[String], columns: &[String]) -> Hidden {
        let row = |s: &str| {
            s.parse::<usize>()
                .ok()
                .filter(|&r| (1..=MAX_SHEET_ROWS).contains(&r))
                .map(|r| r - 1)
        };
        let column = |s: &str| {
            (!s.is_empty() && s.bytes().all(|b| b.is_ascii_alphabetic()))
                .then(|| super::common::col_letter_to_index(s))
                .filter(|&c| c < MAX_SHEET_COLS)
        };
        fn runs(names: &[String], index: impl Fn(&str) -> Option<usize>) -> Ranges {
            let mut out = Ranges::new();
            for name in names {
                let (a, b) = name.split_once(':').unwrap_or((name, name));
                if let (Some(a), Some(b)) = (index(a), index(b)) {
                    push(&mut out, a.min(b), a.max(b));
                }
            }
            tidy(&mut out);
            out
        }
        Hidden {
            sheet,
            rows: runs(rows, row),
            columns: runs(columns, column),
            merged: Vec::new(),
            comments: Vec::new(),
        }
    }
}

fn names(ranges: &Ranges, name: impl Fn(usize) -> String) -> Vec<String> {
    ranges
        .iter()
        .map(|&(a, b)| {
            if a == b {
                name(a)
            } else {
                format!("{}:{}", name(a), name(b))
            }
        })
        .collect()
}

/// Whether `i` is in one of the sorted, separate runs.
fn contains(ranges: &Ranges, i: usize) -> bool {
    let at = ranges.partition_point(|&(_, b)| b < i);
    ranges.get(at).is_some_and(|&(a, _)| a <= i)
}

/// Sort the runs and join those that touch: a file may list them in any order.
fn tidy(ranges: &mut Ranges) {
    ranges.sort_unstable();
    ranges.dedup_by(|next, run| {
        let joins = next.0 <= run.1.saturating_add(1);
        if joins {
            run.1 = run.1.max(next.1);
        }
        joins
    });
}

/// Add a run, joining it to the last one when they touch.
fn push(ranges: &mut Ranges, first: usize, last: usize) {
    match ranges.last_mut() {
        Some((a, b)) if first >= *a && first <= b.saturating_add(1) => *b = (*b).max(last),
        _ => {
            if ranges.len() < MAX_RANGES {
                ranges.push((first, last));
            }
        }
    }
}

/// What is hidden in each of the workbook's `sheets`, in their order. A part
/// that cannot be read hides nothing: the mark never fails a workbook.
pub(super) fn read(
    data: &[u8],
    ext: &str,
    sheets: &[calamine::Sheet],
    limits: Option<&mut Limits>,
) -> Vec<Hidden> {
    let names: Vec<String> = sheets.iter().map(|s| s.name.clone()).collect();
    let mut out: Vec<Hidden> = sheets
        .iter()
        .map(|s| Hidden {
            sheet: Hidden::visibility(s.visible),
            ..Hidden::default()
        })
        .collect();
    parts(data, ext, &names, &mut out, limits);
    for hidden in &mut out {
        tidy(&mut hidden.rows);
        tidy(&mut hidden.columns);
        hidden.merged.sort_unstable();
        hidden.merged.dedup();
    }
    out
}

fn parts(
    data: &[u8],
    ext: &str,
    names: &[String],
    out: &mut [Hidden],
    mut limits: Option<&mut Limits>,
) {
    // A compound file under an OOXML name is a BIFF workbook.
    if data.starts_with(CFB_MAGIC) {
        return xls(data, out, limits);
    }
    let Ok(mut archive) =
        crate::formats::zip_limits::open_workbook(std::io::Cursor::new(data.to_vec()), "")
    else {
        return;
    };
    if ext == "ods" {
        if let Ok(content) = archive.by_name("content.xml") {
            ods(content, names, out, limits);
        }
        return;
    }
    let persons = limits
        .as_deref_mut()
        .map(|limits| comments::persons(&mut archive, limits))
        .unwrap_or_default();
    for (i, (name, hidden)) in names.iter().zip(out).enumerate() {
        let path = match resolve_sheet_part(&mut archive, name) {
            Some(p) => format!("xl/{p}"),
            None if ext == "xlsb" => format!("xl/worksheets/sheet{}.bin", i + 1),
            None => format!("xl/worksheets/sheet{}.xml", i + 1),
        };
        if let Some(limits) = limits.as_deref_mut() {
            let found = comments::ooxml(&mut archive, &path, &persons, limits);
            hidden.comments = comments::finish(found, limits);
        }
        let Ok(part) = archive.by_name(&path) else {
            continue;
        };
        if path.ends_with(".bin") {
            xlsb(BufReader::new(part), hidden);
        } else {
            ooxml(part, hidden);
        }
    }
}

/// Hand `each` the XML a window at a time, cut before a `<` so that no tag is
/// split. A part is never held whole: it may unpack to far more than the file.
fn windows(mut part: impl Read, mut each: impl FnMut(&[u8])) {
    const WINDOW: u64 = 1 << 20;
    let mut held = Vec::new();
    loop {
        let read = part.by_ref().take(WINDOW).read_to_end(&mut held);
        let done = !matches!(read, Ok(n) if n > 0);
        let cut = match held.iter().rposition(|&b| b == b'<') {
            _ if done => held.len(),
            Some(at) => at,
            None => 0,
        };
        each(&held[..cut]);
        held.drain(..cut);
        if done {
            return;
        }
        // No tag is this long; what is left is text.
        if held.len() > 2 * WINDOW as usize {
            held.clear();
        }
    }
}

/// Where each `needle` starts.
fn find<'a>(haystack: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    // Test the first byte on its own: far quicker than comparing every window.
    haystack.iter().enumerate().filter_map(move |(i, b)| {
        (*b == needle[0] && haystack[i..].starts_with(needle)).then_some(i)
    })
}

type Attributes = Vec<(Vec<u8>, String)>;

/// The tag starting at `xml[start]` (a `<`): its local name and attributes.
fn tag(xml: &[u8], start: usize) -> Option<(Vec<u8>, Attributes)> {
    let mut reader = quick_xml::Reader::from_reader(&xml[start..]);
    let mut buf = Vec::new();
    let (Ok(Event::Start(e)) | Ok(Event::Empty(e))) = reader.read_event_into(&mut buf) else {
        return None;
    };
    let attributes = e
        .attributes()
        .flatten()
        .map(|a| (a.key.as_ref().to_vec(), crate::entities::decode_attr(&a)))
        .collect();
    Some((e.local_name().as_ref().to_vec(), attributes))
}

fn value<'a>(attributes: &'a [(Vec<u8>, String)], key: &str) -> Option<&'a str> {
    attributes
        .iter()
        .find(|(k, _)| k == key.as_bytes())
        .map(|(_, v)| v.as_str())
}

/// `<row hidden>` and `<col min max hidden>`.
fn ooxml(part: impl Read, hidden: &mut Hidden) {
    // The row after the last one read.
    let mut next = 0;
    windows(part, |xml| {
        ooxml_rows(xml, &mut next, hidden);
        ooxml_cols(xml, hidden);
        ooxml_merges(xml, hidden);
    });
}

/// `<mergeCell ref="A1:B2"/>`. A sheet may list tens of thousands, so the
/// reference is taken straight from the tag.
fn ooxml_merges(xml: &[u8], hidden: &mut Hidden) {
    const NAME: &[u8] = b"mergeCell ";
    for at in find(xml, NAME) {
        if merged::full(&hidden.merged) {
            return;
        }
        // `<` or a prefix before the name, so not the text of a cell.
        if !matches!(xml[..at].last(), Some(b'<' | b':')) {
            continue;
        }
        let rest = &xml[at + NAME.len()..];
        let rest = &rest[..tag_end(rest)];
        if let Some(rect) = attribute(rest, b"ref=").and_then(parse_range_ref) {
            merged::push(&mut hidden.merged, rect);
        }
    }
}

/// The text of the attribute `name` (`r=`) in the head of a tag, unparsed.
fn attribute<'a>(head: &'a [u8], name: &'a [u8]) -> Option<&'a str> {
    let at = find(head, name).find(|&i| i == 0 || head[i - 1].is_ascii_whitespace())?;
    let (quote, value) = head[at + name.len()..].split_first()?;
    std::str::from_utf8(value.split(|b| b == quote).next()?).ok()
}

/// Whether the `row` at `at` is the name of an opening tag, prefixed or not.
fn is_row(xml: &[u8], at: usize) -> bool {
    let mut before = &xml[..at];
    if let Some(prefix) = before.strip_suffix(b":") {
        let name = prefix
            .iter()
            .rev()
            .take_while(|b| b.is_ascii_alphanumeric());
        before = &prefix[..prefix.len() - name.count()];
    }
    before.ends_with(b"<") && xml.get(at + 3).is_some_and(|b| b" \t\r\n/>".contains(b))
}

/// The number (from 1) a row tag gives itself.
fn row_number(head: &[u8]) -> Option<usize> {
    attribute(head, b"r=")?.parse().ok().filter(|&r| r > 0)
}

/// Every `<row>` is looked at: its `r` is optional, and without it a row is
/// the one after the last, as calamine counts them.
fn ooxml_rows(xml: &[u8], next: &mut usize, hidden: &mut Hidden) {
    // Nothing to mark: only the last row's number is wanted, if it gives one.
    if find(xml, b"hidden").next().is_none() {
        let last = (0..xml.len().saturating_sub(3))
            .rev()
            .find(|&i| xml[i] == b'r' && xml[i..].starts_with(b"row") && is_row(xml, i));
        let after = last.map(|at| &xml[at + 3..]);
        if let Some(number) = after.and_then(|after| row_number(&after[..tag_end(after)])) {
            *next = number;
            return;
        }
    }
    for at in find(xml, b"row") {
        if !is_row(xml, at) {
            continue;
        }
        let after = &xml[at + 3..];
        let end = tag_end(after);
        let head = &after[..end];
        let row = match row_number(head) {
            Some(r) => r - 1,
            // Its cells may still say where they are.
            None => first_cell_row(after.get(end + 1..).unwrap_or_default()).unwrap_or(*next),
        };
        *next = row.saturating_add(1);
        if row < MAX_SHEET_ROWS
            && find(head, b"hidden").next().is_some()
            && matches!(attribute(head, b"hidden="), Some("1" | "true"))
        {
            push(&mut hidden.rows, row, row);
        }
    }
}

/// The row (from 0) that the `r` of the cell opening `xml` names.
fn first_cell_row(xml: &[u8]) -> Option<usize> {
    let cell = &xml[xml.iter().position(|&b| b == b'<')?..];
    let cell = &cell[..tag_end(cell)];
    if !cell.starts_with(b"<c ") && !find(cell, b":c ").next().is_some() {
        return None;
    }
    let reference = attribute(cell, b"r=")?;
    let digits = reference.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    digits.parse::<usize>().ok()?.checked_sub(1)
}

/// `<col min max hidden>`. Only tags that say `hidden` are parsed.
fn ooxml_cols(xml: &[u8], hidden: &mut Hidden) {
    let mut seen = 0;
    for at in find(xml, b"hidden") {
        // Some writers say on every row that it is not hidden.
        if [&b"=\"0\""[..], b"=\"false\""]
            .iter()
            .any(|no| xml[at + 6..].starts_with(no))
        {
            continue;
        }
        let start = xml[seen..at]
            .iter()
            .rposition(|&b| b == b'<' || b == b'>')
            .map(|i| seen + i);
        seen = at;
        // None: still in the tag or text of the one before, dealt with there.
        let Some(start) = start else {
            continue;
        };
        if xml[start] != b'<' {
            continue; // Text, not an attribute.
        }
        let Some((name, attributes)) = tag(xml, start) else {
            continue;
        };
        if name != b"col" || !matches!(value(&attributes, "hidden"), Some("1" | "true")) {
            continue;
        }
        let number = |key| {
            value(&attributes, key)
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|&n| n > 0)
        };
        if let (Some(a), Some(b)) = (number("min"), number("max")) {
            let b = b.min(MAX_SHEET_COLS);
            if a <= b {
                push(&mut hidden.columns, a - 1, b - 1);
            }
        }
    }
}

/// `table:visibility` of `table:table-row` and `table:table-column`
/// (`collapse`, or `filter` for a filtered-out row).
fn ods(part: impl Read, names: &[String], out: &mut [Hidden], limits: Option<&mut Limits>) {
    let mut at = OdsAt {
        notes: limits
            .is_some()
            .then(|| names.iter().map(|_| Vec::new()).collect()),
        ..OdsAt::default()
    };
    windows(part, |xml| at.tags(xml, names, out));
    if let (Some(limits), Some(notes)) = (limits, at.notes) {
        for (hidden, found) in out.iter_mut().zip(notes) {
            hidden.comments = comments::finish(found, limits);
        }
    }
}

/// Where the reading of `content.xml` has got to.
#[derive(Default)]
struct OdsAt {
    sheet: Option<usize>,
    depth: usize,
    row: usize,
    column: usize,
    /// The first sheet row of the row being read, and its next cell's column.
    cell_row: usize,
    cell_column: usize,
    /// How many sheet rows it stands for.
    row_repeat: usize,
    /// Where the last cell started, the annotation being read, and those read,
    /// by sheet: `None` when nobody asks for them.
    note_column: usize,
    note: Option<comments::Odf>,
    notes: Option<Vec<Vec<comments::Raw>>>,
    note_count: usize,
    /// Where in this window a CDATA section ends: a `<` before it is text.
    cdata_end: usize,
}

impl OdsAt {
    fn tags(&mut self, xml: &[u8], names: &[String], out: &mut [Hidden]) {
        self.cdata_end = 0;
        for at in find(xml, b"<") {
            if at < self.cdata_end {
                continue;
            }
            let rest = &xml[at + 1..];
            if let (Some(note), Some(data)) = (&mut self.note, rest.strip_prefix(b"![CDATA[")) {
                let end = find(data, b"]]>").next().unwrap_or(data.len());
                let after = data.get(end + 3..).unwrap_or_default();
                let after = after.split(|&b| b == b'<').next().unwrap_or_default();
                note.cdata(&data[..end], after);
                self.cdata_end = at + b"<![CDATA[".len() + end;
                continue;
            }
            if self.notes.is_some() && self.annotation(&xml[at..]) {
                continue;
            }
            if rest.starts_with(b"/table:table>") {
                self.depth = self.depth.saturating_sub(1);
                continue;
            }
            let is = |name: &[u8]| {
                rest.strip_prefix(name)
                    .is_some_and(|r| r.first().is_some_and(|b| b" \t\r\n/>".contains(b)))
            };
            if is(b"table:table-cell") || is(b"table:covered-table-cell") {
                self.cell(&xml[at..], out);
                continue;
            }
            let (table, is_row) = (is(b"table:table"), is(b"table:table-row"));
            if !(table || is_row || is(b"table:table-column")) {
                continue;
            }
            let Some((_, attributes)) = tag(xml, at) else {
                continue;
            };
            if table {
                self.depth += 1;
                if self.depth == 1 {
                    let name = value(&attributes, "table:name");
                    self.sheet = names.iter().position(|n| Some(n.as_str()) == name);
                    (self.row, self.column) = (0, 0);
                    (self.cell_row, self.cell_column) = (0, 0);
                }
                continue;
            }
            // A table inside a cell is not the sheet's grid.
            let (1, Some(sheet)) = (self.depth, self.sheet) else {
                continue;
            };
            let (index, limit, repeat) = if is_row {
                (&mut self.row, MAX_SHEET_ROWS, "table:number-rows-repeated")
            } else {
                (
                    &mut self.column,
                    MAX_SHEET_COLS,
                    "table:number-columns-repeated",
                )
            };
            let count = value(&attributes, repeat)
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, limit);
            if matches!(
                value(&attributes, "table:visibility"),
                Some("collapse" | "filter")
            ) && *index < limit
            {
                let last = (*index + count - 1).min(limit - 1);
                let ranges = if is_row {
                    &mut out[sheet].rows
                } else {
                    &mut out[sheet].columns
                };
                push(ranges, *index, last);
            }
            if is_row {
                (self.cell_row, self.cell_column) = (*index, 0);
                self.row_repeat = count;
            }
            *index = index.saturating_add(count);
        }
    }

    /// One cell of the row: how many columns it takes, and the merge it
    /// starts. Parsed only if it says either, so most cost a short look.
    fn cell(&mut self, xml: &[u8], out: &mut [Hidden]) {
        let (1, Some(sheet)) = (self.depth, self.sheet) else {
            return;
        };
        let head = &xml[..tag_end(xml)];
        let says = |what: &[u8]| find(head, what).next().is_some();
        let spans = says(b"-spanned");
        let attributes = match spans || says(b"-repeated") {
            true => tag(xml, 0).map(|t| t.1).unwrap_or_default(),
            false => Vec::new(),
        };
        let number = |key, limit| {
            value(&attributes, key)
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, limit)
        };
        let column = self.cell_column;
        self.note_column = column;
        if spans && self.cell_row < MAX_SHEET_ROWS && column < MAX_SHEET_COLS {
            let rows = number("table:number-rows-spanned", MAX_SHEET_ROWS);
            let columns = number("table:number-columns-spanned", MAX_SHEET_COLS);
            // A merge within the row is one in each repeat of the row.
            let repeats = if rows == 1 { self.row_repeat } else { 1 };
            for row in (self.cell_row..MAX_SHEET_ROWS).take(repeats) {
                if merged::full(&out[sheet].merged) {
                    break;
                }
                let last = (row + rows - 1, column + columns - 1);
                merged::push(&mut out[sheet].merged, (row, column, last.0, last.1));
            }
        }
        let repeated = number("table:number-columns-repeated", MAX_SHEET_COLS);
        self.cell_column = column.saturating_add(repeated);
    }
}

impl OdsAt {
    fn end_note(&mut self) {
        if let (Some(note), Some(sheet), Some(notes)) =
            (self.note.take(), self.sheet, &mut self.notes)
        {
            if self.note_count < 10_000 {
                self.note_count += 1;
                notes[sheet].push(note.finish());
            }
        }
    }

    /// Whether the tag at the start of `xml` belongs to an annotation, which
    /// is read into the sheet's notes.
    fn annotation(&mut self, xml: &[u8]) -> bool {
        let rest = &xml[1..];
        if rest.starts_with(b"/office:annotation>") {
            self.end_note();
            return true;
        }
        // An annotation left open ends with its cell, row or sheet.
        const ENDS: [&[u8]; 4] = [
            b"/table:table-cell>",
            b"/table:covered-table-cell>",
            b"/table:table-row>",
            b"/table:table>",
        ];
        if ENDS.iter().any(|end| rest.starts_with(end)) {
            self.end_note();
            return false;
        }
        let end = tag_end(xml);
        let name_end = rest
            .iter()
            .position(|b| b" \t\r\n>".contains(b))
            .unwrap_or(rest.len());
        let mut name = &rest[..name_end];
        // `<text:s/>` and its like.
        if name.len() > 1 {
            name = name.strip_suffix(b"/").unwrap_or(name);
        }
        let starts = name == b"office:annotation";
        if !starts && self.note.is_none() {
            return false;
        }
        let attributes = match starts || name == b"text:s" {
            true => tag(xml, 0).map(|t| t.1).unwrap_or_default(),
            false => Vec::new(),
        };
        if starts && xml[..end].ends_with(b"/") {
            return true; // `<office:annotation/>` says nothing.
        }
        if starts {
            // Annotations of drawings and nested tables have no cell.
            if self.depth == 1 {
                let at = (self.cell_row, self.note_column);
                self.note = Some(comments::Odf::new(at, &attributes));
            }
        } else if let Some(note) = &mut self.note {
            let after = xml.get(end + 1..).unwrap_or_default();
            let after = after.split(|&b| b == b'<').next().unwrap_or_default();
            note.tag(name, &attributes, after);
        }
        true
    }
}

/// The length of the tag at the start of `xml`: a quoted `>` does not end it.
fn tag_end(xml: &[u8]) -> usize {
    let mut quote = 0;
    let end = xml.iter().position(|&b| {
        if quote == 0 && (b == b'"' || b == b'\'') {
            quote = b;
        } else if b == quote {
            quote = 0;
        }
        quote == 0 && b == b'>'
    });
    end.unwrap_or(xml.len())
}

pub(super) fn le16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

pub(super) fn le32(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// The next BIFF12 record: its type, and in `body` no more than the first
/// `keep` bytes of what it holds.
pub(super) fn biff12_record(
    part: &mut impl Read,
    body: &mut Vec<u8>,
    keep: usize,
) -> Option<usize> {
    // A record's type and size are 7 bits a byte, high bit set on all but the
    // last: at most 2 and 4 bytes.
    fn number(part: &mut impl Read, max: usize) -> Option<usize> {
        let mut n = 0;
        for i in 0..max {
            let mut byte = [0];
            part.read_exact(&mut byte).ok()?;
            n |= ((byte[0] & 0x7f) as usize) << (7 * i);
            if byte[0] & 0x80 == 0 {
                break;
            }
        }
        Some(n)
    }
    let (kind, len) = (number(part, 2)?, number(part, 4)?);
    body.clear();
    let head = len.min(keep) as u64;
    part.by_ref().take(head).read_to_end(body).ok()?;
    std::io::copy(
        &mut part.by_ref().take(len as u64 - head),
        &mut std::io::sink(),
    )
    .ok()?;
    Some(kind)
}

/// BIFF12: `BrtRowHdr` (0, `fDyZero`) and `BrtColInfo` (60, `fHidden`).
fn xlsb(mut part: impl Read, hidden: &mut Hidden) {
    let mut record = Vec::new();
    // The records read here say all of it in their first 20 bytes.
    while let Some(kind) = biff12_record(&mut part, &mut record, 20) {
        match kind {
            0 if record.get(11).is_some_and(|f| f & 0x10 != 0) => {
                if let Some(r) = le32(&record, 0).filter(|&r| r < MAX_SHEET_ROWS) {
                    push(&mut hidden.rows, r, r);
                }
            }
            // BrtMergeCell: the rows, then the columns.
            176 => {
                let at = |i| le32(&record, i);
                if let (Some(r0), Some(r1), Some(c0), Some(c1)) = (at(0), at(4), at(8), at(12)) {
                    if r0 <= r1 && c0 <= c1 && r1 < MAX_SHEET_ROWS && c1 < MAX_SHEET_COLS {
                        merged::push(&mut hidden.merged, (r0, c0, r1, c1));
                    }
                }
            }
            60 if record.get(16).is_some_and(|f| f & 1 != 0) => {
                if let (Some(a), Some(b)) = (le32(&record, 0), le32(&record, 4)) {
                    let b = b.min(MAX_SHEET_COLS - 1);
                    if a <= b {
                        push(&mut hidden.columns, a, b);
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) const BOF: usize = 0x0809;
pub(super) const EOF: usize = 0x000A;

/// The records of a BIFF stream from `at`: id and body.
pub(super) fn biff(stream: &[u8], mut at: usize) -> impl Iterator<Item = (usize, &[u8])> {
    std::iter::from_fn(move || {
        let (id, len) = (le16(stream, at)?, le16(stream, at.checked_add(2)?)?);
        let body = stream.get(at + 4..at + 4 + len)?;
        at += 4 + len;
        Some((id, body))
    })
}

/// BIFF8: `ROW` (`fDyZero`) and `COLINFO` (`fHidden`) of each sheet, found by
/// the offsets in `BoundSheet8`, which lists them in the order calamine does.
fn xls(data: &[u8], out: &mut [Hidden], mut limits: Option<&mut Limits>) {
    let Ok(mut file) = cfb::CompoundFile::open(std::io::Cursor::new(data)) else {
        return;
    };
    let mut stream = Vec::new();
    let read = ["Workbook", "Book"].iter().any(|name| {
        file.open_stream(name)
            .is_ok_and(|mut s| s.read_to_end(&mut stream).is_ok())
    });
    if !read {
        return;
    }
    let offsets = biff(&stream, 0)
        .take_while(|&(id, _)| id != EOF)
        .filter(|&(id, _)| id == 0x0085)
        .filter_map(|(_, body)| le32(body, 0));
    // Before BIFF8 the notes' bytes are in the workbook's code page
    // (`CODEPAGE`; 0x8000 is the Mac's, 0x8001 Windows Latin).
    let old = biff(&stream, 0)
        .next()
        .is_some_and(|(id, body)| id == BOF && le16(body, 0) != Some(0x0600));
    let code_page = old.then(|| {
        let page = biff(&stream, 0)
            .take_while(|&(id, _)| id != EOF)
            .find(|&(id, _)| id == 0x0042)
            .and_then(|(_, body)| le16(body, 0));
        crate::formats::ole_props::encoding_of(match page {
            Some(0x8000) => 10000,
            Some(0x8001) | None => 1252,
            Some(page) => page as u16,
        })
    });
    for (at, hidden) in offsets.zip(out) {
        // A chart drawn on the sheet is a substream of its own inside it.
        let mut depth = 0usize;
        let mut notes = comments::Biff::new(code_page);
        for (id, body) in biff(&stream, at) {
            if depth == 1 && limits.is_some() {
                notes.record(id, body);
            }
            match id {
                BOF => depth += 1,
                EOF => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                0x0208 if depth == 1 && body.get(12).is_some_and(|f| f & 0x20 != 0) => {
                    if let Some(r) = le16(body, 0) {
                        push(&mut hidden.rows, r, r);
                    }
                }
                // MergeCells: a count, then first and last row and column.
                0x00E5 if depth == 1 => {
                    let count = le16(body, 0).unwrap_or(0);
                    for r in body
                        .get(2..)
                        .unwrap_or_default()
                        .chunks_exact(8)
                        .take(count)
                    {
                        let at = |i| le16(r, i).unwrap_or(0);
                        let (r0, r1, c0, c1) = (at(0), at(2), at(4), at(6));
                        if r0 <= r1 && c0 <= c1 && c1 < MAX_SHEET_COLS {
                            merged::push(&mut hidden.merged, (r0, c0, r1, c1));
                        }
                    }
                }
                0x007D if depth == 1 && body.get(8).is_some_and(|f| f & 1 != 0) => {
                    if let (Some(a), Some(b)) = (le16(body, 0), le16(body, 2)) {
                        let b = b.min(MAX_SHEET_COLS - 1);
                        if a <= b {
                            push(&mut hidden.columns, a, b);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(limits) = limits.as_deref_mut() {
            hidden.comments = comments::finish(notes.finish(), limits);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_records_mark_rows_and_columns() {
        // BrtRowHdr for row 3 with fDyZero, BrtColInfo for columns 1..=2.
        let mut bin = vec![0, 12, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10];
        bin.extend([60, 18, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0]);
        let mut hidden = Hidden::default();
        xlsb(&bin[..], &mut hidden);
        assert_eq!(hidden.rows, [(2, 2)]);
        assert_eq!(hidden.column_names(), ["B:C"]);
    }

    #[test]
    fn an_annotation_never_swallows_the_rest_of_the_part() {
        // Self-closing, then one with no end tag; CDATA with a tag in it.
        let xml = br#"<table:table table:name="S"><table:table-row><table:table-cell><office:annotation/></table:table-cell><table:table-cell><office:annotation><text:p>open<![CDATA[ <a> ]]>end</text:p></table:table-cell></table:table-row><table:table-row table:visibility="collapse"><table:table-cell table:number-columns-spanned="2"/></table:table-row></table:table>"#;
        let mut out = [Hidden::default()];
        ods(
            &xml[..],
            &["S".into()],
            &mut out,
            Some(&mut Limits::default()),
        );
        assert_eq!(out[0].merged, [(1, 0, 1, 1)]);
        assert_eq!(out[0].rows, [(1, 1)]);
        let texts: Vec<&str> = out[0].comments.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["open <a> end"]);
    }

    #[test]
    fn binary_records_mark_merges() {
        // BrtMergeCell: rows 1..=2, columns 0..=3.
        let mut bin = vec![0xB0, 0x01, 16];
        bin.extend([1u32, 2, 0, 3].iter().flat_map(|n| n.to_le_bytes()));
        let mut hidden = Hidden::default();
        xlsb(&bin[..], &mut hidden);
        assert_eq!(hidden.merged, [(1, 0, 2, 3)]);
    }

    #[test]
    fn hidden_rows_without_a_number_are_counted() {
        let xml = br#"<sheetData><row r="2"/><row hidden="1"><c r="A3"/></row><row/><x:row hidden="true"><x:c><x:v>row</x:v></x:c></x:row><row hidden="1"><c r="B9"/></row><row hidden="1"/></sheetData><rowBreaks/>"#;
        let mut hidden = Hidden::default();
        ooxml(&xml[..], &mut hidden);
        assert_eq!(hidden.row_names(), ["3", "5", "9:10"]);
    }

    #[test]
    fn a_hidden_row_past_the_first_window_is_found() {
        let mut xml = b"<sheetData>".to_vec();
        for r in 1..60_000 {
            let flag = if r % 20_000 == 0 { " hidden=\"1\"" } else { "" };
            xml.extend(format!("<row r=\"{r}\"{flag}><c><v>hidden</v></c></row>").bytes());
        }
        let mut hidden = Hidden::default();
        ooxml(&xml[..], &mut hidden);
        assert_eq!(hidden.row_names(), ["20000", "40000"]);
    }
}
