//! How large a workbook's grids may get.
//!
//! calamine hands a sheet over as a dense grid from its first filled cell to
//! its last, so two cells, `A1` and `XFD1048576`, make 17 billion: a 1 KB file
//! that asks for 550 GB. Shared strings multiply the same way, each cell that
//! names one getting its own copy. One budget covers a whole workbook, because
//! every sheet of it is held at once.

use std::io::{BufReader, Cursor};

use calamine::{Cell, Data, DataRef, Range, Reader, Sheets, XlsxError};
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::QName;

use super::common::{Workbook, MAX_SHEET_COLS, MAX_SHEET_ROWS};

pub(super) const CFB_MAGIC: &[u8] = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1";

/// Cells the grids of a workbook may cover however few are filled: three
/// sheets of the `.xls` format's full 65,536 x 256, 1.6 GB of them.
pub(super) const MAX_CELLS: usize = 50_331_648;
/// Further cells allowed for each filled one, for a large workbook.
const CELLS_PER_LISTED: usize = 8;
/// Text is charged as the cells whose room it takes.
const CELL_BYTES: usize = std::mem::size_of::<Data>();

/// Cells the grids over `listed` filled ones may cover.
pub(super) fn grid_budget(listed: usize) -> usize {
    MAX_CELLS.saturating_add(listed.saturating_mul(CELLS_PER_LISTED))
}

/// What the sheets read so far have used.
#[derive(Default)]
pub struct GridBudget {
    listed: usize,
    used: usize,
}

impl GridBudget {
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
        match workbook {
            Sheets::Xlsx(w) => match w.worksheet_cells_reader(sheet) {
                Ok(mut cells) => self.grid_of(|| cells.next_cell()),
                Err(XlsxError::NotAWorksheet(_)) => Ok(Range::default()),
                Err(e) => Err(calamine::Error::Xlsx(e).to_string()),
            },
            Sheets::Xlsb(w) => match w.worksheet_cells_reader(sheet) {
                Ok(mut cells) => self.grid_of(|| cells.next_cell()),
                Err(e) => Err(calamine::Error::Xlsb(e).to_string()),
            },
            // Read whole at open, where the limit was applied.
            other => other
                .worksheet_range(sheet)
                .map(without_blank_strings)
                .map_err(|e| e.to_string()),
        }
    }

    fn grid_of<'a, E: Into<calamine::Error>>(
        &mut self,
        mut next_cell: impl FnMut() -> Result<Option<Cell<DataRef<'a>>>, E>,
    ) -> Result<Range<Data>, String> {
        let mut cells = Vec::new();
        let (mut first, mut last) = ((u32::MAX, u32::MAX), (0, 0));
        let (used, mut text) = (self.used, 0usize);
        while let Some(cell) = next_cell().map_err(|e| e.into().to_string())? {
            text += match cell.get_value() {
                DataRef::Empty | DataRef::SharedString("") => continue,
                DataRef::String(s) if s.is_empty() => continue,
                DataRef::SharedString(s) => s.len(),
                DataRef::String(s) => s.len(),
                _ => 0,
            };
            let (r, c) = cell.get_position();
            first = (first.0.min(r), first.1.min(c));
            last = (last.0.max(r), last.1.max(c));
            self.listed += 1;
            self.check(text / CELL_BYTES)?;
            cells.push(Cell::new((r, c), Data::from(cell.get_value().clone())));
        }
        if cells.is_empty() {
            return Ok(Range::empty());
        }
        let size = (last.0 - first.0 + 1) as usize * (last.1 - first.1 + 1) as usize;
        self.check(size.saturating_add(text / CELL_BYTES))?;
        self.used = used + size + text / CELL_BYTES;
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

/// Refuse an `.ods` whose sheets are too large, before calamine reads them all
/// at open. Anything that is not an `.ods`, or not readable, is left to it.
pub(super) fn check_ods(data: &[u8]) -> Result<(), String> {
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(data)) else {
        return Ok(());
    };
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
                }
                b"table:table" => {
                    budget.used += sheet.size();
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
        self.rows
            .saturating_mul(self.max_width)
            .max(self.written)
            .saturating_add(self.total_text / CELL_BYTES)
    }
}
