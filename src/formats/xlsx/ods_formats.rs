//! An `.ods` cell carries the text the sheet shows. It is read here for the
//! percentages, currencies, numbers and times that calamine gives by value
//! only; a number whose style is General keeps its value's own text.

use std::collections::HashMap;
use std::io::{BufReader, Cursor, Read};

use calamine::{Data, Range};
use quick_xml::events::{BytesStart, Event};

use super::cell_formats::{replace, time_text, Raw};
use super::common::{cell_to_string, MAX_SHEET_COLS, MAX_SHEET_ROWS};
use super::numfmt::TimeKind;

/// Longer than any format writes; such a cell keeps its value.
const MAX_SHOWN: usize = 256;
/// Styles kept of each kind.
const MAX_STYLES: usize = 100_000;

/// A cell and its repeats.
struct Cells {
    row: usize,
    rows: usize,
    col: usize,
    cols: usize,
    shown: String,
}

/// The cells of each sheet that show otherwise than their value.
pub(super) struct OdsFormats(HashMap<String, Vec<Cells>>);

#[derive(Clone, Copy)]
struct DataStyle {
    general: bool,
    elapsed: bool,
}

#[derive(Default)]
struct Styles {
    data: HashMap<String, DataStyle>,
    /// A cell style's data style and parent.
    cells: HashMap<String, (Option<String>, Option<String>)>,
    /// The data style being read.
    open: Option<(String, DataStyle)>,
}

fn attr(e: &BytesStart, name: &[u8]) -> Option<String> {
    let a = e.attributes().flatten().find(|a| a.key.0 == name)?;
    Some(crate::entities::decode_attr(&a))
}

fn number(e: &BytesStart, name: &[u8], max: usize) -> usize {
    attr(e, name)
        .and_then(|v| v.parse().ok())
        .unwrap_or(1)
        .clamp(1, max)
}

fn is_data_style(name: &[u8]) -> bool {
    matches!(
        name,
        b"number:number-style"
            | b"number:currency-style"
            | b"number:percentage-style"
            | b"number:time-style"
    )
}

impl Styles {
    fn start(&mut self, e: &BytesStart) {
        let name = e.name().0;
        if is_data_style(name) {
            if let Some(n) = attr(e, b"style:name") {
                let style = DataStyle {
                    general: name == b"number:number-style",
                    elapsed: attr(e, b"number:truncate-on-overflow").as_deref() == Some("false"),
                };
                self.open = Some((n, style));
            }
        } else if let Some((_, style)) = &mut self.open {
            // General is a lone number with no places, groups or words.
            style.general &= name == b"number:number"
                && attr(e, b"number:decimal-places").is_none()
                && attr(e, b"number:grouping").as_deref() != Some("true")
                && matches!(
                    attr(e, b"number:min-integer-digits").as_deref(),
                    None | Some("0" | "1")
                );
        } else if name == b"style:style"
            && attr(e, b"style:family").as_deref() == Some("table-cell")
            && self.cells.len() < MAX_STYLES
        {
            if let Some(n) = attr(e, b"style:name") {
                let style = (
                    attr(e, b"style:data-style-name"),
                    attr(e, b"style:parent-style-name"),
                );
                self.cells.insert(n, style);
            }
        }
    }

    fn end(&mut self, name: &[u8]) {
        if is_data_style(name) {
            if let Some((n, style)) = self.open.take() {
                if self.data.len() < MAX_STYLES {
                    self.data.insert(n, style);
                }
            }
        }
    }

    /// The data style a cell style comes to, through its parents.
    fn of<'a>(&'a self, mut cell: &'a str) -> Option<DataStyle> {
        for _ in 0..16 {
            let (data, parent) = self.cells.get(cell)?;
            if let Some(data) = data {
                return self.data.get(data).copied();
            }
            cell = parent.as_deref()?;
        }
        None
    }
}

/// The cell being read.
struct Cell {
    repeat: usize,
    kind: &'static str,
    style: Option<String>,
    time: Option<String>,
    text: String,
    paragraphs: usize,
}

impl Cell {
    /// One pass over the attributes: a sheet has many cells.
    fn of(e: &BytesStart) -> Cell {
        let (mut kind, mut repeat, mut style, mut time) = ("", 1, None, None);
        for a in e.attributes().with_checks(false).flatten() {
            match a.key.0 {
                b"office:value-type" => {
                    kind = match &*a.value {
                        b"percentage" => "percentage",
                        b"currency" => "currency",
                        b"float" => "float",
                        b"time" => "time",
                        _ => "",
                    }
                }
                b"table:number-columns-repeated" => {
                    repeat = crate::entities::decode_attr(&a)
                        .parse()
                        .unwrap_or(1)
                        .clamp(1, MAX_SHEET_COLS)
                }
                b"table:style-name" => style = Some(a),
                b"office:time-value" => time = Some(a),
                _ => {}
            }
        }
        // Only a typed cell can show otherwise than its value.
        let decode = |a: Option<_>| a.filter(|_| !kind.is_empty());
        Cell {
            repeat,
            kind,
            style: decode(style).map(|a| crate::entities::decode_attr(&a)),
            time: decode(time).map(|a| crate::entities::decode_attr(&a)),
            text: String::new(),
            paragraphs: 0,
        }
    }

    /// A time shows by its value alone.
    fn reads_text(&self) -> bool {
        !matches!(self.kind, "" | "time")
    }
}

#[derive(Default)]
struct Content {
    styles: Styles,
    sheets: HashMap<String, Vec<Cells>>,
    sheet: String,
    tables: usize,
    row: usize,
    row_repeat: usize,
    row_style: Option<String>,
    col: usize,
    /// Columns with a default style: first, one past the last, its name.
    columns: Vec<(usize, usize, String)>,
    column: usize,
    cell: Option<Cell>,
    /// Inside a comment or a drawing, whose text is not the cell's.
    skip: usize,
}

fn aside(name: &[u8]) -> bool {
    name == b"office:annotation" || name.starts_with(b"draw:")
}

impl Content {
    fn start(&mut self, e: &BytesStart) {
        let name = e.name().0;
        if let Some(cell) = &mut self.cell {
            if aside(name) {
                self.skip += 1;
            } else if self.skip == 0 && cell.reads_text() && cell.text.len() <= MAX_SHOWN {
                match name {
                    b"text:p" => {
                        if cell.paragraphs > 0 {
                            cell.text.push('\n');
                        }
                        cell.paragraphs += 1;
                    }
                    b"text:s" => {
                        let n = number(e, b"text:c", MAX_SHOWN);
                        cell.text.extend(std::iter::repeat_n(' ', n));
                    }
                    b"text:tab" => cell.text.push('\t'),
                    b"text:line-break" => cell.text.push('\n'),
                    _ => {}
                }
            }
            return;
        }
        match name {
            b"table:table" => {
                self.tables += 1;
                if self.tables == 1 {
                    self.sheet = attr(e, b"table:name").unwrap_or_default();
                    (self.row, self.column) = (0, 0);
                    self.columns.clear();
                }
            }
            b"table:table-column" if self.tables == 1 => {
                let repeat = number(e, b"table:number-columns-repeated", MAX_SHEET_COLS);
                let end = (self.column + repeat).min(MAX_SHEET_COLS);
                if let Some(style) = attr(e, b"table:default-cell-style-name") {
                    if self.columns.len() < MAX_SHEET_COLS {
                        self.columns.push((self.column, end, style));
                    }
                }
                self.column = end;
            }
            b"table:table-row" if self.tables == 1 => {
                self.row_repeat = number(e, b"table:number-rows-repeated", MAX_SHEET_ROWS);
                self.row_style = attr(e, b"table:default-cell-style-name");
                self.col = 0;
            }
            b"table:table-cell" | b"table:covered-table-cell" if self.tables == 1 => {
                self.cell = Some(Cell::of(e));
            }
            _ => self.styles.start(e),
        }
    }

    fn text(&mut self, text: &str) {
        // `paragraphs` counts only where the text is read.
        if let Some(cell) = self.cell.as_mut().filter(|c| c.paragraphs > 0) {
            if self.skip == 0 && cell.text.len() <= MAX_SHOWN {
                cell.text.push_str(text);
            }
        }
    }

    fn end(&mut self, name: &[u8]) {
        match name {
            _ if aside(name) && self.cell.is_some() => self.skip = self.skip.saturating_sub(1),
            b"table:table-cell" | b"table:covered-table-cell" => self.end_cell(),
            b"table:table-row" if self.tables == 1 && self.cell.is_none() => {
                self.row = (self.row + self.row_repeat).min(MAX_SHEET_ROWS);
            }
            b"table:table" if self.cell.is_none() => {
                self.tables = self.tables.saturating_sub(1);
            }
            _ => self.styles.end(name),
        }
    }

    fn end_cell(&mut self) {
        let Some(cell) = self.cell.take() else { return };
        let col = self.col;
        self.col = (col + cell.repeat).min(MAX_SHEET_COLS);
        if cell.kind.is_empty() || col >= MAX_SHEET_COLS || self.row >= MAX_SHEET_ROWS {
            return;
        }
        let style = cell
            .style
            .as_ref()
            .or(self.row_style.as_ref())
            .or_else(|| {
                let at = self.columns.partition_point(|c| c.1 <= col);
                let column = self.columns.get(at).filter(|c| c.0 <= col)?;
                Some(&column.2)
            })
            .and_then(|s| self.styles.of(s));
        let shown = if cell.kind == "time" {
            let Some(time) = cell.time.as_deref().and_then(days) else {
                return;
            };
            let kind = if style.map_or(time >= 1.0, |s| s.elapsed) {
                TimeKind::Elapsed
            } else {
                TimeKind::Clock
            };
            time_text(time, kind)
        } else {
            let text = cell.text.trim();
            (style.is_some_and(|s| !s.general) && !text.is_empty() && text.len() <= MAX_SHOWN)
                .then(|| text.to_string())
        };
        if let Some(shown) = shown {
            self.sheets
                .entry(self.sheet.clone())
                .or_default()
                .push(Cells {
                    row: self.row,
                    rows: self.row_repeat,
                    col,
                    cols: cell.repeat,
                    shown,
                });
        }
    }
}

/// The days in an ODF duration such as `PT36H30M00S`.
fn days(duration: &str) -> Option<f64> {
    let mut seconds = 0.0;
    let mut digits = String::new();
    for c in duration.strip_prefix('P')?.chars() {
        let unit = match c {
            'T' => continue,
            'D' => 86_400.0,
            'H' => 3600.0,
            'M' => 60.0,
            'S' => 1.0,
            _ => {
                digits.push(c);
                continue;
            }
        };
        seconds += digits.parse::<f64>().ok()? * unit;
        digits.clear();
    }
    Some(seconds / 86_400.0)
}

/// Read a part a tag at a time.
fn walk(part: impl Read, content: &mut Content) {
    let mut xml = quick_xml::Reader::from_reader(BufReader::new(part));
    xml.config_mut().expand_empty_elements = true;
    xml.config_mut().check_end_names = false;
    let mut buf = Vec::new();
    loop {
        match xml.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => content.start(&e),
            Ok(Event::End(e)) => content.end(e.name().0),
            Ok(Event::Text(t)) => content.text(&String::from_utf8_lossy(&t)),
            Ok(Event::CData(t)) => content.text(&String::from_utf8_lossy(&t)),
            Ok(Event::GeneralRef(e)) => content.text(&crate::entities::resolve_entity_bytes(&e)),
            Ok(Event::Eof) | Err(_) => return,
            _ => {}
        }
        buf.clear();
    }
}

impl OdsFormats {
    pub(super) fn read(data: &[u8]) -> Option<OdsFormats> {
        let mut zip = crate::formats::zip_limits::open_workbook(Cursor::new(data), "").ok()?;
        let mut content = Content::default();
        // The named styles first: the cells' own come before the cells.
        for name in ["styles.xml", "content.xml"] {
            if let Ok(part) = zip.by_name(name) {
                walk(part, &mut content);
            }
        }
        (!content.sheets.is_empty()).then_some(OdsFormats(content.sheets))
    }

    pub(super) fn apply(
        &mut self,
        sheet: &str,
        range: &mut Range<Data>,
        raw: &mut Option<Raw>,
        room: usize,
    ) -> usize {
        let (Some(cells), Some(start), Some(end)) = (self.0.get(sheet), range.start(), range.end())
        else {
            return 0;
        };
        let mut held = 0;
        for c in cells {
            let rows = c.row.max(start.0 as usize)..(c.row + c.rows).min(end.0 as usize + 1);
            for row in rows {
                let cols = c.col.max(start.1 as usize)..(c.col + c.cols).min(end.1 as usize + 1);
                for col in cols {
                    if held > room {
                        return held;
                    }
                    let at = (row as u32, col as u32);
                    let Some(value @ (Data::Float(_) | Data::DurationIso(_))) = range.get_value(at)
                    else {
                        continue;
                    };
                    let mut value = value.clone();
                    let plain = cell_to_string(&value);
                    if c.shown != plain {
                        held += replace(&mut value, c.shown.clone(), plain, at, raw);
                        range.set_value(at, value);
                    }
                }
            }
        }
        held
    }
}
