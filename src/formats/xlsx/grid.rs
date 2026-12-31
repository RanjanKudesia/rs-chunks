//! How large a workbook's grids may get.
//!
//! calamine hands a sheet over as a dense grid from its first filled cell to
//! its last, so two cells, `A1` and `XFD1048576`, make 17 billion: a 1 KB file
//! that asks for 550 GB. Shared strings multiply the same way, each cell that
//! names one getting its own copy. One budget covers a whole workbook, because
//! every sheet of it is held at once.

use std::io::{BufReader, Cursor, Read, Seek};
use std::rc::Rc;

use calamine::{Cell, Data, DataRef, Range, Reader, Sheets, XlsbError, XlsxError};
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::QName;

use super::cell_formats::{show, CellFormats, Raw, StyleFormats};
use super::common::{Workbook, MAX_SHEET_COLS, MAX_SHEET_ROWS};
use super::hidden::{biff, le16, le32, BOF, EOF};
use super::package::Package;
use super::package::Zip;
use super::repair::utf8_parts;
use crate::formats::zip_limits::bytes;

pub(super) const CFB_MAGIC: &[u8] = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1";

/// Cells the grids of a workbook may cover however few are filled: three
/// sheets of the `.xls` format's full 65,536 x 256, 1.6 GB of them.
pub(super) const MAX_CELLS: usize = 50_331_648;
/// Further cells allowed for each filled one, for a large workbook.
const CELLS_PER_LISTED: usize = 8;
/// Text the cells of a workbook may hold however little is filled. Every mode
/// copies it several times over, so it is bounded apart from the grid.
const MAX_TEXT: usize = 256 << 20;
/// Further text allowed for each filled cell.
const TEXT_PER_LISTED: usize = 256;
/// Text a workbook may hold however much is filled: what a whole file may
/// unpack to.
const TEXT_CEILING: usize = 1_000_000_000;

/// Cells the grids over `listed` filled ones may cover.
pub(super) fn grid_budget(listed: usize) -> usize {
    MAX_CELLS.saturating_add(listed.saturating_mul(CELLS_PER_LISTED))
}

/// Bytes of text `listed` filled cells may hold.
pub(crate) fn text_budget(listed: usize) -> usize {
    MAX_TEXT
        .saturating_add(listed.saturating_mul(TEXT_PER_LISTED))
        .min(TEXT_CEILING)
}

pub(crate) fn check_text(text: usize, listed: usize) -> Result<(), String> {
    let limit = text_budget(listed);
    if text > limit {
        return Err(format!(
            "Refused: the cells' text comes to {}; the limit is {}",
            bytes(text as u64),
            bytes(limit as u64)
        ));
    }
    Ok(())
}

/// What the sheets read so far have used.
#[derive(Default)]
pub struct GridBudget<'a> {
    listed: usize,
    used: usize,
    text: usize,
    /// The number formats calamine does not give with the cells.
    formats: CellFormats<'a>,
    /// An `.xlsx` workbook's cell formats, made at its first sheet.
    styles: Option<Rc<StyleFormats>>,
    /// Where the plain numbers behind formatted ones go, when wanted.
    pub(super) raw: Option<Raw>,
    /// Text of the copies made of merged cells.
    repeated: usize,
    /// The file, to read again from a UTF-8 copy should a sheet fail. Once.
    source: Option<(Zip<'a>, String)>,
}

impl<'a> GridBudget<'a> {
    /// A budget that also shows numbers as the file's cell formats do.
    pub(super) fn new(package: &Package<'a>, workbook: &Workbook) -> GridBudget<'a> {
        GridBudget {
            formats: CellFormats::read(package, workbook),
            source: package.zip().map(|zip| (zip, package.ext.clone())),
            ..GridBudget::default()
        }
    }

    /// The workbook from a UTF-8 copy of the file, if that changes anything.
    pub(super) fn lossy(&mut self) -> Option<Workbook> {
        let (zip, ext) = self.source.take()?;
        let data = utf8_parts(zip, true)?;
        super::common::open_spreadsheet_from_bytes(&data, &ext).ok()
    }

    /// Whether there is room for one more copy of a merged cell's value. The
    /// copies never fail a sheet: they only stop.
    pub(super) fn repeat(&mut self, bytes: usize) -> bool {
        let total = self
            .text
            .saturating_add(self.repeated)
            .saturating_add(bytes);
        let fits = total <= text_budget(self.listed);
        if fits {
            self.repeated += bytes;
        }
        fits
    }

    fn check(&self, more: usize) -> Result<(), String> {
        let used = self.used.saturating_add(more);
        if used > grid_budget(self.listed) {
            return Err(format!(
                "the sheet is too large: {} filled cells need a grid of {used} cells",
                self.listed
            ));
        }
        Ok(())
    }

    /// A sheet's grid, if there is room for it.
    pub(super) fn range(
        &mut self,
        workbook: &mut Workbook,
        sheet: &str,
    ) -> Result<Range<Data>, String> {
        // Where the sheet stands, for the formats kept apart from the cells.
        let index = || workbook.sheet_names().iter().position(|n| n == sheet);
        let index = match workbook {
            Sheets::Xlsx(_) => None,
            _ => index(),
        };
        let mut range = match workbook {
            Sheets::Xlsx(w) => match w.worksheet_cells_reader(sheet) {
                Ok(mut cells) => {
                    let formats = self
                        .styles
                        .get_or_insert_with(|| Rc::new(StyleFormats::of(cells.styles())))
                        .clone();
                    return self.grid_of(&formats, || cells.next_cell_with_style_id());
                }
                Err(XlsxError::NotAWorksheet(_)) => return Ok(Range::default()),
                Err(e) => return Err(calamine::Error::Xlsx(e).to_string()),
            },
            Sheets::Xlsb(w) => match w.worksheet_cells_reader(sheet) {
                Ok(mut cells) => {
                    let next = || Ok::<_, XlsbError>(cells.next_cell()?.map(|c| (c, 0)));
                    self.grid_of(&StyleFormats::default(), next)?
                }
                Err(e) => return Err(calamine::Error::Xlsb(e).to_string()),
            },
            // Read whole at open, where the limit was applied.
            other => other
                .worksheet_range(sheet)
                .map(without_blank_strings)
                .map_err(|e| e.to_string())?,
        };
        if let Some(index) = index {
            let room = text_budget(self.listed).saturating_sub(self.text);
            let added = self
                .formats
                .apply(index, sheet, &mut range, &mut self.raw, room);
            self.text = self.text.saturating_add(added);
            check_text(self.text, self.listed)?;
        }
        Ok(range)
    }

    fn grid_of<'c, E: Into<calamine::Error>>(
        &mut self,
        formats: &StyleFormats,
        mut next_cell: impl FnMut() -> Result<Option<(Cell<DataRef<'c>>, usize)>, E>,
    ) -> Result<Range<Data>, String> {
        let mut cells = Vec::new();
        let (mut first, mut last) = ((u32::MAX, u32::MAX), (0, 0));
        let mut text = self.text;
        // The filled cells there were when the text went over.
        let mut over = None;
        while let Some((cell, style)) = next_cell().map_err(|e| e.into().to_string())? {
            text += match cell.get_value() {
                DataRef::Empty | DataRef::SharedString("") => continue,
                DataRef::String(s) if s.is_empty() => continue,
                DataRef::SharedString(s) => s.len(),
                DataRef::String(s) => s.len(),
                _ => 0,
            };
            let (r, c) = cell.get_position();
            // A damaged column number makes a sheet hundreds of thousands of
            // columns wide, and every chunk of it repeats their headers.
            if c as usize >= MAX_SHEET_COLS || r as usize >= MAX_SHEET_ROWS {
                return Err(format!(
                    "a cell is in row {}, column {}; a sheet ends at row {MAX_SHEET_ROWS}, \
                     column {MAX_SHEET_COLS}",
                    u64::from(r) + 1,
                    u64::from(c) + 1
                ));
            }
            first = (first.0.min(r), first.1.min(c));
            last = (last.0.max(r), last.1.max(c));
            self.listed += 1;
            self.check(0)?;
            // Once over, the rest is only counted, so that the message gives
            // the size.
            if over.is_some() || text > text_budget(self.listed) {
                over.get_or_insert(self.listed);
                cells = Vec::new();
                continue;
            }
            let mut value = Data::from(cell.get_value().clone());
            if let Some(format) = formats.get(style) {
                text += show(format, &mut value, (r, c), &mut self.raw).unwrap_or(0);
            }
            cells.push(Cell::new((r, c), value));
        }
        if let Some(listed) = over {
            check_text(text, listed)?;
        }
        self.text = text;
        if cells.is_empty() {
            return Ok(Range::empty());
        }
        let size = (last.0 - first.0 + 1) as usize * (last.1 - first.1 + 1) as usize;
        self.check(size)?;
        self.used += size;
        Range::from_sparse(cells).map_err(|e| e.to_string())
    }
}

/// A cell holding an empty string is an empty cell, so that a row of them is
/// an empty row.
fn without_blank_strings(mut range: Range<Data>) -> Range<Data> {
    let Some((row, col)) = range.start() else {
        return range;
    };
    let blank: Vec<_> = range
        .used_cells()
        .filter(|(_, _, v)| matches!(v, Data::String(s) if s.is_empty()))
        .map(|(r, c, _)| (row + r as u32, col + c as u32))
        .collect();
    for at in blank {
        range.set_value(at, Data::Empty);
    }
    range
}

/// The workbook stream of a compound file that has one.
pub(super) fn workbook_stream(data: &[u8]) -> Option<Vec<u8>> {
    let mut file = cfb::CompoundFile::open(Cursor::new(data)).ok()?;
    let mut stream = Vec::new();
    let read = ["Workbook", "Book"].iter().any(|name| {
        file.open_stream(name)
            .is_ok_and(|mut s| s.read_to_end(&mut stream).is_ok())
    });
    read.then_some(stream)
}

/// calamine reads an `.xls` whole at open, giving every cell that names a
/// shared string its own copy of it, so the copies are added up first.
pub(super) fn check_xls(stream: &[u8]) -> Result<(), String> {
    let lengths = shared_string_lengths(stream);
    let (mut text, mut listed) = (0usize, 0usize);
    let mut formulas = 0usize;
    let globals = biff(stream, 0).take_while(|&(id, _)| id != EOF);
    // Every sheet in the list is read, two that start at one place included.
    for (_, sheet) in globals.filter(|&(id, _)| id == 0x0085) {
        let Some(at) = le32(sheet, 0) else { continue };
        let mut depth = 0usize;
        let mut shared = SharedFormulas::default();
        for (id, body) in biff(stream, at) {
            match id {
                BOF => depth += 1,
                EOF if depth <= 1 => break,
                EOF => depth -= 1,
                _ => {}
            }
            // A damaged column number makes a sheet tens of thousands of
            // columns wide, and every chunk of it repeats their headers.
            if depth == 1 {
                if let Some(column) = last_column(id, body).filter(|&c| c >= XLS_COLUMNS) {
                    return Err(format!(
                        "Refused: a cell is in column {}; an .xls sheet ends at column {XLS_COLUMNS}",
                        column + 1
                    ));
                }
            }
            shared.read(id, body);
            match id {
                // LabelSst: the cell, its style, then the string's index.
                0x00FD => {
                    let index = le32(body, 6).unwrap_or(0);
                    text += lengths.get(index).copied().unwrap_or(0);
                    listed += 1;
                }
                // Text kept in the record itself.
                0x0204 | 0x00D6 | 0x0207 => text += body.len(),
                _ => {}
            }
            if text > text_budget(listed) {
                // Counted to the end, so that the message gives the size.
                let cells = biff(stream, at).filter(|&(id, _)| id == 0x00FD);
                let whole: usize = cells.filter_map(|(_, b)| lengths.get(le32(b, 6)?)).sum();
                check_text(whole.max(text), listed)?;
            }
        }
        formulas = formulas.saturating_add(shared.written_out());
        if formulas > MAX_TEXT {
            return Err(format!(
                "Refused: the shared formulas, written out for each cell, come to {}; \
                 the limit is {}",
                bytes(formulas as u64),
                bytes(MAX_TEXT as u64)
            ));
        }
    }
    Ok(())
}

/// A formula stored once for a range of cells: calamine writes it out again
/// for each of them, so a long one in many cells costs far more than the file.
#[derive(Default)]
struct SharedFormulas {
    /// Cells that only point at a shared or array formula.
    pointers: usize,
    /// The longest of those formulas, in bytes.
    longest: usize,
    /// Each formula's length times the cells of its range.
    over_ranges: usize,
}

impl SharedFormulas {
    fn read(&mut self, id: usize, body: &[u8]) {
        let length_at = match id {
            // Formula: a lone PtgExp is the pointer.
            0x0006 if body.get(22) == Some(&0x01) => return self.pointers += 1,
            0x04BC => 8,
            0x0221 => 12,
            _ => return,
        };
        let (Some(top), Some(bottom), Some(&[left, right]), Some(length)) = (
            le16(body, 0),
            le16(body, 2),
            body.get(4..6),
            le16(body, length_at),
        ) else {
            return;
        };
        let rows = (bottom + 1).saturating_sub(top);
        let cells = rows * usize::from(right.saturating_sub(left)) + rows;
        self.longest = self.longest.max(length);
        self.over_ranges = self.over_ranges.saturating_add(cells * length);
    }

    /// No less than the bytes calamine will decode.
    fn written_out(&self) -> usize {
        self.over_ranges
            .min(self.pointers.saturating_mul(self.longest))
    }
}

/// The columns of an `.xls` sheet.
const XLS_COLUMNS: usize = 256;

/// The rightmost column a cell record writes to.
fn last_column(id: usize, body: &[u8]) -> Option<usize> {
    let first = le16(body, 2);
    match id {
        0x0006 | 0x00D6 | 0x00FD | 0x0203 | 0x0204 | 0x0205 | 0x027E => first,
        // MulRk: six bytes a cell, between the first column and the last.
        0x00BD => Some(first? + (body.len().checked_sub(6)? / 6).checked_sub(1)?),
        _ => None,
    }
}

/// The bytes a run of a BIFF8 string takes as UTF-8, its letters written in
/// one byte each or two.
fn utf8_length(run: &[u8], wide: bool) -> usize {
    if !wide {
        return run.len() + run.iter().filter(|&&b| b >= 0x80).count();
    }
    run.chunks_exact(2)
        .map(|b| match u16::from_le_bytes([b[0], b[1]]) {
            0..=0x7F => 1,
            // Each half of a surrogate pair is two of its four.
            0x80..=0x7FF | 0xD800..=0xDFFF => 2,
            _ => 3,
        })
        .sum()
}

/// The length in bytes of each string of the shared string table, which runs
/// on through `CONTINUE` records ([MS-XLS] 2.5.293).
fn shared_string_lengths(stream: &[u8]) -> Vec<usize> {
    let mut records = biff(stream, 0)
        .take_while(|&(id, _)| id != EOF)
        .skip_while(|&(id, _)| id != 0x00FC);
    let Some((_, first)) = records.next() else {
        return Vec::new();
    };
    let mut rest = records.take_while(|&(id, _)| id == 0x003C).map(|r| r.1);
    let mut part = first.get(8..).unwrap_or_default();
    let mut lengths = Vec::new();
    loop {
        while part.is_empty() {
            match rest.next() {
                Some(next) => part = next,
                None => return lengths,
            }
        }
        let (Some(length), Some(&flags)) = (le16(part, 0), part.get(2)) else {
            return lengths;
        };
        let mut at = 3;
        let mut after = 0;
        if flags & 8 != 0 {
            after += 4 * le16(part, at).unwrap_or(0);
            at += 2;
        }
        if flags & 4 != 0 {
            after += le32(part, at).unwrap_or(0);
            at += 4;
        }
        part = part.get(at..).unwrap_or_default();
        let (mut left, mut wide) = (length, flags & 1 != 0);
        let mut bytes = 0;
        while left > 0 {
            let width = if wide { 2 } else { 1 };
            let here = left.min(part.len() / width);
            left -= here;
            bytes += utf8_length(&part[..here * width], wide);
            part = &part[here * width..];
            if left > 0 {
                // A string cut in two says again how wide its letters are.
                let Some(next) = rest.next() else {
                    lengths.push(bytes);
                    return lengths;
                };
                wide = next.first().is_some_and(|f| f & 1 != 0);
                part = next.get(1..).unwrap_or_default();
            }
        }
        lengths.push(bytes);
        while after > part.len() {
            after -= part.len();
            let Some(next) = rest.next() else {
                return lengths;
            };
            part = next;
        }
        part = &part[after..];
    }
}

/// Refuse an `.ods` whose sheets are too large, before calamine reads them all
/// at open. A zip that is not an `.ods`, or not readable, is left to it.
pub(super) fn check_ods<R: Read + Seek>(mut zip: zip::ZipArchive<R>) -> Result<(), String> {
    // Only an OpenDocument package has this part at its root.
    let Ok(part) = zip.by_name("content.xml") else {
        return Ok(());
    };
    let mut xml = quick_xml::Reader::from_reader(BufReader::new(part));
    xml.config_mut().expand_empty_elements = true;
    xml.config_mut().check_end_names = false;
    let mut budget = GridBudget::default();
    let mut sheet = OdsSheet::default();
    let mut buf = Vec::new();
    // Inside a cell: its element name's count, for a table within a table.
    let mut depth = 0usize;
    let is_cell = |n: QName| matches!(n.0, b"table:table-cell" | b"table:covered-table-cell");
    loop {
        match xml.read_event_into(&mut buf) {
            Ok(Event::Start(e)) if is_cell(e.name()) => {
                depth += 1;
                if depth == 1 {
                    sheet.repeat = repeated(&e, b"table:number-columns-repeated", MAX_SHEET_COLS);
                    sheet.filled = e
                        .attributes()
                        .flatten()
                        .any(|a| matches!(a.key.0, b"office:value-type" | b"table:formula"));
                    sheet.text = e.attributes().flatten().map(|a| a.value.len()).sum();
                }
            }
            Ok(Event::End(e)) if is_cell(e.name()) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    sheet.end_cell();
                }
            }
            Ok(Event::Text(t)) if depth > 0 => {
                sheet.filled = true;
                sheet.text += t.len();
            }
            Ok(Event::Start(e)) if depth == 0 => match e.name().0 {
                b"table:table" => sheet = OdsSheet::default(),
                b"table:table-row" => {
                    sheet.row_repeat = repeated(&e, b"table:number-rows-repeated", MAX_SHEET_ROWS);
                }
                _ => {}
            },
            Ok(Event::End(e)) if depth == 0 => match e.name().0 {
                b"table:table-row" => {
                    sheet.end_row();
                    budget.listed += std::mem::take(&mut sheet.listed);
                    budget.check(sheet.size())?;
                    check_text(budget.text.saturating_add(sheet.total_text), budget.listed)?;
                }
                b"table:table" => {
                    budget.used += sheet.size();
                    budget.text = budget.text.saturating_add(sheet.total_text);
                    sheet = OdsSheet::default();
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => return Ok(()),
            _ => {}
        }
        buf.clear();
    }
}

fn repeated(e: &BytesStart, name: &[u8], max: usize) -> usize {
    let value = e.attributes().flatten().find(|a| a.key.0 == name);
    value
        .and_then(|a| std::str::from_utf8(&a.value).ok()?.parse().ok())
        .unwrap_or(1)
        .min(max)
}

/// The size of the grid calamine builds for one `.ods` sheet.
#[derive(Default)]
struct OdsSheet {
    /// The cell being read.
    repeat: usize,
    filled: bool,
    text: usize,
    /// The row being read: its cells, its filled width and its text.
    row_repeat: usize,
    col: usize,
    width: usize,
    row_text: usize,
    listed: usize,
    /// The sheet: rows down to the last filled one, empty ones since it, the
    /// widest row, the cells of the rows as written, and the text.
    rows: usize,
    empty_rows: usize,
    max_width: usize,
    written: usize,
    total_text: usize,
}

impl OdsSheet {
    fn end_cell(&mut self) {
        self.col = (self.col + self.repeat).min(MAX_SHEET_COLS);
        if self.filled {
            self.width = self.col;
            self.listed += 1;
            self.row_text = self
                .row_text
                .saturating_add(self.text.saturating_mul(self.repeat));
        }
    }

    fn end_row(&mut self) {
        if self.width == 0 {
            self.empty_rows = self.empty_rows.saturating_add(self.row_repeat);
        } else {
            // Rows above the first filled one are not part of the grid.
            let gap = if self.rows == 0 { 0 } else { self.empty_rows };
            self.rows = self
                .rows
                .saturating_add(gap)
                .saturating_add(self.row_repeat);
            self.empty_rows = 0;
            self.max_width = self.max_width.max(self.width);
            self.written += self.width;
            self.total_text = self
                .total_text
                .saturating_add(self.row_text.saturating_mul(self.row_repeat));
        }
        (self.col, self.width, self.row_text) = (0, 0, 0);
    }

    fn size(&self) -> usize {
        self.rows.saturating_mul(self.max_width).max(self.written)
    }
}
