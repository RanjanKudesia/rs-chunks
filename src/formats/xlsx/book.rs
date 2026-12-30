//! What every spreadsheet mode and the markdown renderer read: each sheet of
//! the workbook with its typed grid, plus the facts the modes used to re-read
//! from the package — named tables (`table`), table names (`sheet`), ODS named
//! ranges (`table`) and print areas (`page_aware`). Read once per call.
//!
//! The seam of the JSON-first design, as `pptx::source` is for PowerPoint:
//! built from the file here, from a JSON document by `lower()`.
//!
//! Each extra is a `Result` kept per sheet and consumed where its mode used to
//! read it, so a part that fails to parse fails exactly the mode that reads
//! it, at the same point, with the same message.

use calamine::{Data, Range, Reader};

use super::cell_formats::Raw;
use super::common::{
    get_ods_named_ranges_for_sheet, open_package, read_worksheet_range, table_names, OdsNamedRange,
};
use super::hidden::Hidden;
use super::package::Package;
use super::page_aware::PrintAreasBySheet;
use super::table_region::TableInfo;

/// Which extras the caller needs: each costs a pass over package parts.
#[derive(Clone, Copy, Default)]
pub(crate) struct Needs {
    /// `table`: OOXML table parts, or ODS named ranges.
    pub tables: bool,
    /// `sheet`: the table names per sheet.
    pub table_names: bool,
    /// `page_aware`: `_xlnm.Print_Area`.
    pub print_areas: bool,
    /// The JSON document: the plain numbers behind formatted ones.
    pub numbers: bool,
    /// The structured document and Markdown: cell comments.
    pub comments: bool,
}

/// One grid the modes read: a sheet, or, for a JSON document that holds
/// several tables of a sheet, one of those tables.
#[derive(Clone)]
pub(crate) struct BookSheet {
    /// The sheet's position in the workbook.
    pub index: usize,
    pub name: String,
    /// The structured document's id of this sheet's table block: the sheet's
    /// index from a file, the block's own from a JSON document.
    pub table_id: usize,
    pub range: Result<Range<Data>, String>,
    /// OOXML table definitions (empty for `.ods` / `.xls`, or when not needed).
    pub tables: Result<Vec<TableInfo>, String>,
    /// ODS named ranges on this sheet (`.ods` only).
    pub ods_ranges: Result<Vec<OdsNamedRange>, String>,
    pub table_names: Result<Vec<String>, String>,
    /// `_xlnm.Print_Area`, when the sheet has one.
    pub print_areas: Option<Vec<(usize, usize, usize, usize)>>,
    pub hidden: Hidden,
    /// The plain text of each number `range` shows formatted.
    pub numbers: Raw,
    /// Cells of `range` that repeat a merged cell's value, sorted.
    pub repeated: Vec<(u32, u32)>,
}

pub(crate) struct Book {
    pub ext: String,
    pub sheets: Vec<BookSheet>,
}

impl Book {
    pub fn read(package: &Package, needs: Needs) -> Result<Book, String> {
        let ext = package.ext.as_str();
        // `page_aware` parsed print areas before opening the workbook.
        let mut print_areas: PrintAreasBySheet = if needs.print_areas {
            super::page_aware::parse_print_areas_for_workbook(package)?
        } else {
            Default::default()
        };
        let mut workbook = open_package(package)?;
        let mut budget = super::grid::GridBudget::new(package, &workbook);
        let names = workbook.sheet_names().to_vec();
        let mut limits = needs.comments.then(super::comments::Limits::default);
        let mut hidden =
            super::hidden::read(package, workbook.sheets_metadata(), limits.as_mut()).into_iter();
        let mut archive = package.zip();
        // An `.ods` keeps its named ranges in the one part every sheet is in.
        let wants_content = (needs.tables || needs.table_names) && ext == "ods";
        let content = match (&mut archive, wants_content) {
            (Some(a), true) => super::table_region::read_zip_entry(a, "content.xml"),
            _ => Ok(None),
        };
        let sheets = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                budget.raw = needs.numbers.then(Raw::new);
                let range = read_worksheet_range(&mut workbook, name, &mut budget);
                let mut sheet = BookSheet {
                    index: i,
                    name: name.clone(),
                    table_id: i,
                    range,
                    numbers: budget.raw.take().unwrap_or_default(),
                    tables: match (&mut archive, needs.tables && ext != "ods") {
                        (Some(a), true) => super::table_region::read_named_tables_for_sheet(
                            a,
                            package.sheet_part(name),
                            i + 1,
                        ),
                        _ => Ok(Vec::new()),
                    },
                    ods_ranges: match &content {
                        Ok(Some(c)) if needs.tables => Ok(get_ods_named_ranges_for_sheet(c, name)),
                        Err(e) if needs.tables => Err(e.clone()),
                        _ => Ok(Vec::new()),
                    },
                    table_names: if needs.table_names {
                        table_names(package, &content, i + 1, name)
                    } else {
                        Ok(Vec::new())
                    },
                    print_areas: print_areas.remove(&i),
                    hidden: hidden.next().unwrap_or_default(),
                    repeated: Vec::new(),
                };
                sheet.repeat_merged(&mut budget);
                sheet
            })
            .collect();
        Ok(Book {
            ext: ext.to_string(),
            sheets,
        })
    }

    pub fn sheet_names(&self) -> Vec<String> {
        self.sheets.iter().map(|s| s.name.clone()).collect()
    }

    /// The named sheets in the order given, or every sheet.
    pub fn select(&self, names: &[String]) -> Result<Vec<&BookSheet>, String> {
        if names.is_empty() {
            return Ok(self.sheets.iter().collect());
        }
        let mut selected = Vec::new();
        for name in names {
            let before = selected.len();
            selected.extend(self.sheets.iter().filter(|s| &s.name == name));
            if selected.len() == before {
                return Err(format!("Sheet '{name}' not found"));
            }
        }
        Ok(selected)
    }
}

impl BookSheet {
    /// Put each merged cell's value where it reads (`merged`).
    pub fn repeat_merged(&mut self, budget: &mut super::grid::GridBudget) {
        if let Ok(range) = &mut self.range {
            self.repeated = super::merged::fill(range, &self.hidden.merged, budget);
        }
    }

    pub fn range(&self) -> Result<&Range<Data>, String> {
        self.range.as_ref().map_err(Clone::clone)
    }
}
