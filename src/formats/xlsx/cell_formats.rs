//! Where each cell's number format comes from, and what it makes of the
//! number. A number the sheet shows otherwise than plainly (`25%`, `00501`,
//! `36:30:00`) becomes typed text in the grid, so every mode reads it alike.
//!
//! An `.xlsx` sheet gives each cell's style with its value. `.xls` and
//! `.xlsb` cells are read a second time here, only for a workbook that has a
//! format other than General; `.ods` is in `ods_formats`.

use std::collections::HashMap;
use std::io::{BufReader, Cursor, Read};
use std::rc::Rc;

use calamine::{Data, Range, Sheets, Style};
use zip::ZipArchive;

use super::common::{cell_to_string, resolve_sheet_part, Workbook, MAX_SHEET_COLS};
use super::grid::CFB_MAGIC;
use super::hidden::{biff, biff12_number, le16, le32, BOF, EOF};
use super::numfmt::{NumFmt, TimeKind};
use super::ods_formats::OdsFormats;

/// Bytes a shown number may have before it counts against the text budget: a
/// format's own words can be far longer than the number.
const FREE_TEXT: usize = 32;

/// The plain text of each number shown otherwise, by sheet row and column.
pub(super) type Raw = HashMap<(u32, u32), String>;

/// A parsed code, asked once whether it shows a time of day.
pub(super) struct Format {
    number: NumFmt,
    time: Option<TimeKind>,
}

/// The format of each cell style; `None` for General.
#[derive(Default)]
pub(super) struct StyleFormats(Vec<Option<Rc<Format>>>);

impl StyleFormats {
    /// From the format code of each style, in order. Each code is parsed once.
    fn new<'a>(codes: impl Iterator<Item = Option<&'a str>>) -> StyleFormats {
        let mut parsed: HashMap<&str, Rc<Format>> = HashMap::new();
        let mut formats: Vec<_> = codes
            .map(|code| {
                let code = code.filter(|c| !c.eq_ignore_ascii_case("general") && *c != "@")?;
                let format = parsed.entry(code).or_insert_with(|| {
                    let number = NumFmt::parse(code);
                    let time = number.time_kind();
                    Rc::new(Format { number, time })
                });
                Some(format.clone())
            })
            .collect();
        if formats.iter().all(Option::is_none) {
            formats = Vec::new();
        }
        StyleFormats(formats)
    }

    /// The styles calamine read from `styles.xml`.
    pub(super) fn of(styles: &[Style]) -> StyleFormats {
        StyleFormats::new(styles.iter().map(|s| {
            let format = s.number_format.as_ref()?;
            match format.format_id {
                // Currency ids a file need not spell out.
                Some(id @ 5..=8) if format.format_code == "General" => builtin(id),
                _ => Some(format.format_code.as_str()),
            }
        }))
    }

    pub(super) fn get(&self, style: usize) -> Option<&Format> {
        self.0.get(style)?.as_deref()
    }

    fn is_general(&self) -> bool {
        self.0.is_empty()
    }
}

/// The built-in format codes of ECMA-376 18.8.30, with the `en-US` currency
/// ones (5-8, 41-44) it leaves to the locale.
fn builtin(id: u32) -> Option<&'static str> {
    Some(match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        5 => "\"$\"#,##0_);(\"$\"#,##0)",
        6 => "\"$\"#,##0_);[Red](\"$\"#,##0)",
        7 => "\"$\"#,##0.00_);(\"$\"#,##0.00)",
        8 => "\"$\"#,##0.00_);[Red](\"$\"#,##0.00)",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "mm-dd-yy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yy h:mm",
        37 => "#,##0 ;(#,##0)",
        38 => "#,##0 ;[Red](#,##0)",
        39 => "#,##0.00;(#,##0.00)",
        40 => "#,##0.00;[Red](#,##0.00)",
        41 => "_(* #,##0_);_(* (#,##0);_(* \"-\"_);_(@_)",
        42 => "_($* #,##0_);_($* (#,##0);_($* \"-\"_);_(@_)",
        43 => "_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)",
        44 => "_($* #,##0.00_);_($* (#,##0.00);_($* \"-\"??_);_(@_)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mmss.0",
        48 => "##0.0E+0",
        _ => return None,
    })
}

/// `HH:MM:SS` of the day, or `H:MM:SS` of all the days, for a serial number.
pub(super) fn time_text(days: f64, kind: TimeKind) -> Option<String> {
    if !(0.0..1e9).contains(&days) {
        return None;
    }
    let seconds = (days * 86_400.0).round() as u64;
    let (m, s) = (seconds / 60 % 60, seconds % 60);
    Some(match kind {
        TimeKind::Clock => format!("{:02}:{m:02}:{s:02}", seconds / 3600 % 24),
        TimeKind::Elapsed => format!("{}:{m:02}:{s:02}", seconds / 3600),
    })
}

/// Show the number in `cell` as `format` does. `None` when it stays as it
/// was, else the bytes to count against the text budget.
pub(super) fn show(
    format: &Format,
    cell: &mut Data,
    at: (u32, u32),
    raw: &mut Option<Raw>,
) -> Option<usize> {
    let (value, date) = match cell {
        Data::Float(f) => (*f, false),
        Data::Int(i) => (*i as f64, false),
        Data::DateTime(d) => (d.as_f64(), true),
        _ => return None,
    };
    if !value.is_finite() {
        return None;
    }
    let text = match format.time {
        Some(kind) => time_text(value, kind),
        // A date stays as ISO text.
        None if date => None,
        None => format.number.show(value),
    };
    let text = text?;
    let now = cell_to_string(cell);
    if text == now {
        return None;
    }
    // Behind a time is its serial number, not the date it falls on.
    let plain = if date {
        cell_to_string(&Data::Float(value))
    } else {
        now
    };
    Some(replace(cell, text, plain, at, raw))
}

/// Put `text` in `cell`; `plain` is the number it stands for.
pub(super) fn replace(
    cell: &mut Data,
    text: String,
    plain: String,
    at: (u32, u32),
    raw: &mut Option<Raw>,
) -> usize {
    let held = text.len().saturating_sub(FREE_TEXT);
    *cell = Data::DurationIso(text);
    if let Some(raw) = raw {
        raw.insert(at, plain);
    }
    held
}

/// [`show`] on the cell of a grid, if it has one there. Returns the bytes to
/// count.
fn show_at(
    format: &Format,
    range: &mut Range<Data>,
    at: (u32, u32),
    raw: &mut Option<Raw>,
) -> usize {
    let Some(mut cell) = range
        .get_value(at)
        .filter(|c| matches!(c, Data::Float(_) | Data::Int(_) | Data::DateTime(_)))
        .cloned()
    else {
        return 0;
    };
    let Some(held) = show(format, &mut cell, at, raw) else {
        return 0;
    };
    range.set_value(at, cell);
    held
}

/// The formats calamine does not hand over with the cells.
#[derive(Default)]
pub(super) enum CellFormats {
    #[default]
    None,
    /// The workbook stream, where each sheet starts in it, and the XF list.
    Xls(Vec<u8>, Vec<usize>, StyleFormats),
    Xlsb(Box<ZipArchive<Cursor<Vec<u8>>>>, StyleFormats),
    Ods(OdsFormats),
}

impl CellFormats {
    /// What `data`, open as `workbook`, needs; nothing when all is General.
    /// A part that cannot be read formats nothing.
    pub(super) fn read(data: &[u8], workbook: &Workbook) -> CellFormats {
        match workbook {
            Sheets::Xls(_) if data.starts_with(CFB_MAGIC) => xls(data),
            Sheets::Xlsb(_) => xlsb(data),
            Sheets::Ods(_) => OdsFormats::read(data).map_or(CellFormats::None, CellFormats::Ods),
            _ => CellFormats::None,
        }
    }

    /// Show the numbers of sheet `index` as formatted. Returns the bytes of
    /// text to count, and stops once they pass `room`.
    pub(super) fn apply(
        &mut self,
        index: usize,
        name: &str,
        range: &mut Range<Data>,
        raw: &mut Option<Raw>,
        room: usize,
    ) -> usize {
        match self {
            CellFormats::None => 0,
            CellFormats::Xls(stream, sheets, formats) => sheets
                .get(index)
                .map_or(0, |&at| xls_cells(stream, at, formats, range, raw, room)),
            CellFormats::Xlsb(archive, formats) => {
                let path = match resolve_sheet_part(archive, name) {
                    Some(p) => format!("xl/{p}"),
                    None => format!("xl/worksheets/sheet{}.bin", index + 1),
                };
                archive.by_name(&path).map_or(0, |part| {
                    xlsb_cells(BufReader::new(part), formats, range, raw, room)
                })
            }
            CellFormats::Ods(ods) => ods.apply(name, range, raw, room),
        }
    }
}

/// BIFF: `FORMAT` and `XF` of the globals substream.
fn xls(data: &[u8]) -> CellFormats {
    let Ok(mut file) = cfb::CompoundFile::open(Cursor::new(data)) else {
        return CellFormats::None;
    };
    let mut stream = Vec::new();
    let read = ["Workbook", "Book"].iter().any(|name| {
        file.open_stream(name)
            .is_ok_and(|mut s| s.read_to_end(&mut stream).is_ok())
    });
    if !read {
        return CellFormats::None;
    }
    let wide = biff(&stream, 0)
        .next()
        .is_some_and(|(id, body)| id == BOF && le16(body, 0) == Some(0x0600));
    let mut codes: HashMap<usize, String> = HashMap::new();
    let (mut xfs, mut sheets) = (Vec::new(), Vec::new());
    for (id, body) in biff(&stream, 0).take_while(|&(id, _)| id != EOF) {
        match id {
            0x041E => {
                if let (Some(format), Some(code)) = (le16(body, 0), xls_code(body, wide)) {
                    codes.insert(format, code);
                }
            }
            0x00E0 => xfs.push(le16(body, 2).unwrap_or(0)),
            0x0085 => sheets.extend(le32(body, 0)),
            _ => {}
        }
    }
    let formats = StyleFormats::new(xfs.iter().map(|&id| {
        codes
            .get(&id)
            .map(String::as_str)
            .or_else(|| builtin(id as u32))
    }));
    if formats.is_general() {
        return CellFormats::None;
    }
    CellFormats::Xls(stream, sheets, formats)
}

/// The string of a `FORMAT` record: after the id, a length and, in BIFF8, a
/// byte saying how wide the letters are.
fn xls_code(body: &[u8], wide: bool) -> Option<String> {
    if !wide {
        let text = body.get(3..3 + *body.get(2)? as usize)?;
        return Some(text.iter().map(|&b| b as char).collect());
    }
    let (length, flags) = (le16(body, 2)?, *body.get(4)?);
    Some(if flags & 1 == 0 {
        body.get(5..5 + length)?
            .iter()
            .map(|&b| b as char)
            .collect()
    } else {
        utf16(body.get(5..5 + 2 * length)?)
    })
}

fn utf16(bytes: &[u8]) -> String {
    let units = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]));
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// The number cells of one BIFF sheet: `NUMBER`, `RK`, `MULRK` and `FORMULA`
/// all start with row, column and XF.
fn xls_cells(
    stream: &[u8],
    at: usize,
    formats: &StyleFormats,
    range: &mut Range<Data>,
    raw: &mut Option<Raw>,
    room: usize,
) -> usize {
    let (mut depth, mut held) = (0usize, 0);
    for (id, body) in biff(stream, at) {
        if held > room {
            break;
        }
        match id {
            BOF => depth += 1,
            EOF if depth <= 1 => break,
            EOF => depth -= 1,
            0x0006 | 0x0203 | 0x027E | 0x00BD if depth == 1 => {
                let (Some(row), Some(first)) = (le16(body, 0), le16(body, 2)) else {
                    continue;
                };
                // MulRk holds six bytes a cell, then the last column.
                let cells = if id == 0x00BD {
                    body.len().saturating_sub(6) / 6
                } else {
                    1
                };
                for k in 0..cells {
                    if let Some(format) = le16(body, 4 + 6 * k).and_then(|xf| formats.get(xf)) {
                        let at = (row as u32, (first + k) as u32);
                        held += show_at(format, range, at, raw);
                    }
                }
            }
            _ => {}
        }
    }
    held
}

/// The BIFF12 records of a part: the type and up to `head` bytes of each.
fn records(mut part: impl Read, head: usize, mut each: impl FnMut(usize, &[u8])) {
    let mut record = Vec::new();
    while let (Some(kind), Some(len)) = (biff12_number(&mut part, 2), biff12_number(&mut part, 4)) {
        record.clear();
        let take = len.min(head) as u64;
        if part.by_ref().take(take).read_to_end(&mut record).is_err()
            || std::io::copy(
                &mut part.by_ref().take(len as u64 - take),
                &mut std::io::sink(),
            )
            .is_err()
        {
            break;
        }
        each(kind, &record);
    }
}

/// `BrtFmt` and the cell `BrtXF` records of `xl/styles.bin`.
fn xlsb(data: &[u8]) -> CellFormats {
    let Ok(mut archive) = crate::formats::zip_limits::open_workbook(Cursor::new(data.to_vec()), "")
    else {
        return CellFormats::None;
    };
    let mut codes: HashMap<usize, String> = HashMap::new();
    let mut xfs = Vec::new();
    let mut cell_xfs = false;
    if let Ok(part) = archive.by_name("xl/styles.bin") {
        // A format code is at most 255 characters.
        records(BufReader::new(part), 516, |kind, body| match kind {
            0x002C => {
                let length = le32(body, 2).unwrap_or(0).min(255);
                if let (Some(id), Some(text)) = (le16(body, 0), body.get(6..6 + 2 * length)) {
                    codes.insert(id, utf16(text));
                }
            }
            0x0269 => cell_xfs = true,
            0x026A => cell_xfs = false,
            0x002F if cell_xfs => xfs.push(le16(body, 2).unwrap_or(0)),
            _ => {}
        });
    }
    let formats = StyleFormats::new(xfs.iter().map(|&id| {
        codes
            .get(&id)
            .map(String::as_str)
            .or_else(|| builtin(id as u32))
    }));
    if formats.is_general() {
        return CellFormats::None;
    }
    CellFormats::Xlsb(Box::new(archive), formats)
}

/// The number cells of one BIFF12 sheet: `BrtRowHdr`, then `BrtCellRk`,
/// `BrtCellReal` and `BrtFmlaNum`, or their short forms without a column.
fn xlsb_cells(
    part: impl Read,
    formats: &StyleFormats,
    range: &mut Range<Data>,
    raw: &mut Option<Raw>,
    room: usize,
) -> usize {
    let (mut row, mut column, mut held) = (0, None, 0);
    records(part, 8, |kind, body| {
        let (col, style) = match kind {
            0 => {
                (row, column) = (le32(body, 0).unwrap_or(0), None);
                return;
            }
            0x01..=0x0B => (le32(body, 0), le32(body, 4)),
            0x0C..=0x12 => (
                Some(column.map_or(0, |c: usize| c.saturating_add(1))),
                le32(body, 0),
            ),
            _ => return,
        };
        column = col;
        let (Some(col), Some(style)) = (col.filter(|&c| c < MAX_SHEET_COLS), style) else {
            return;
        };
        if matches!(kind, 0x02 | 0x05 | 0x09 | 0x0D | 0x10) && held <= room {
            if let Some(format) = formats.get(style & 0xFF_FFFF) {
                held += show_at(format, range, (row as u32, col as u32), raw);
            }
        }
    });
    held
}
