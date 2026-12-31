use super::grid::{check_ods, GridBudget, MAX_CELLS};
use super::package::{Package, SheetParts, Zip};
use crate::formats::csv::chunker::looks_numeric;
use crate::shared::Allowance;
use calamine::{Data, Reader, XlsOptions};
use quick_xml::events::Event;
use quick_xml::name::QName;
use quick_xml::Reader as XmlReader;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Seek};
use zip::ZipArchive;

pub const CT_ROW: &str = "row_document";
pub const CT_TABLE: &str = "table_region";
pub const CT_SHEET: &str = "sheet";
pub const CT_SLIDING_WINDOW: &str = "row_window";
pub const CT_PAGE_AWARE: &str = "sheet_region";
pub const CT_SEMANTIC: &str = "semantic_group";

/// Every spreadsheet extension routed through the calamine-backed xlsx chunkers.
/// Adding a new calamine-readable format is a one-line change here.
pub const SPREADSHEET_EXTS: &[&str] =
    &[".xlsx", ".xls", ".xlsm", ".xlsb", ".ods", ".xltx", ".xltm"];

thread_local! {
    /// Set while we are deliberately catching a calamine panic, so the custom
    /// panic hook stays quiet for it without silencing panics elsewhere.
    static SUPPRESS_PANIC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Install (once) a panic hook that suppresses stderr output only for panics
/// raised on a thread while [`SUPPRESS_PANIC`] is set — i.e. the calamine panics
/// we already catch and convert to clean errors. Panics anywhere else print as
/// normal, preserving debuggability for the rest of the crate.
fn install_quiet_panic_hook() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let suppress = SUPPRESS_PANIC.with(|c| c.get());
            if !suppress {
                default_hook(info);
            }
        }));
    });
}

/// Run `f` under `catch_unwind` with calamine's panic output suppressed.
fn catch_calamine_panic<T>(f: impl FnOnce() -> T) -> Result<T, ()> {
    install_quiet_panic_hook();
    SUPPRESS_PANIC.with(|c| c.set(true));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    SUPPRESS_PANIC.with(|c| c.set(false));
    result.map_err(|_| ())
}

/// True if `path` ends in any supported spreadsheet extension (case-insensitive).
pub fn is_supported_spreadsheet(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    SPREADSHEET_EXTS.iter().any(|ext| lower.ends_with(ext))
}

/// Human-readable list for error messages, e.g. ".xlsx, .xls, .xlsm, …".
pub fn supported_spreadsheet_exts_display() -> String {
    SPREADSHEET_EXTS.join(", ")
}

/// Open a spreadsheet with calamine.
///
/// `.xltx`/`.xltm` are OOXML templates that calamine's `open_workbook_auto` does
/// not recognise by extension (it would fall back to a probe that tries the Xls
/// reader first). They are byte-compatible with the Xlsx reader, so we route them
/// there explicitly — avoiding the wasted probe and making intent clear. Every
/// other extension goes through `open_workbook_auto`, which dispatches by extension
/// (xls/xlsx/xlsm/xlsb/ods) exactly as before.
/// The ODF spec makes the package `mimetype` entry OPTIONAL, but calamine's ODS
/// reader hard-rejects archives that lack it (`Ods error: 'mimetype' file not
/// found`). Some real, valid `.ods` files omit it (LibreOffice opens them fine).
/// When we detect a mimetype-less `.ods`, we repair a copy in memory — prepending
/// a stored `mimetype` entry as the spec recommends — write it to a temp `.ods`,
/// and let calamine open that instead. Returns `Some(temp_path)` when repaired.
///
/// On unix the temp file is unlinked immediately after calamine opens it; the
/// open file handle inside the returned workbook keeps the inode alive.
/// Rewrite an `.ods` zip (in memory) to prepend a `mimetype` entry when it is
/// missing, so calamine recognizes it. Returns `None` when no repair is needed.
fn repair_ods_bytes(mut archive: Zip) -> Option<Vec<u8>> {
    use std::io::Write;
    if archive.by_name("mimetype").is_ok() {
        return None; // Has mimetype — nothing to repair.
    }
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut out);
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("mimetype", stored).ok()?;
        writer
            .write_all(b"application/vnd.oasis.opendocument.spreadsheet")
            .ok()?;
        for i in 0..archive.len() {
            let file = archive.by_index_raw(i).ok()?;
            writer.raw_copy_file(file).ok()?;
        }
        writer.finish().ok()?;
    }
    Some(out.into_inner())
}

pub(super) type Workbook = calamine::Sheets<std::io::Cursor<Vec<u8>>>;

pub fn open_spreadsheet(file_path: &str) -> Result<Workbook, String> {
    let bytes = std::fs::read(file_path).map_err(|e| format!("Failed to read spreadsheet: {e}"))?;
    let ext = std::path::Path::new(file_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    open_spreadsheet_from_bytes(&bytes, &ext)
}

/// No-filesystem workbook open (wasm/browser). calamine auto-detects the format
/// from content; `.ods` files missing their `mimetype` entry are repaired
/// in-memory first. calamine can panic on some malformed inputs — caught here.
pub fn open_spreadsheet_from_bytes(data: &[u8], ext: &str) -> Result<Workbook, String> {
    open_package(&Package::new(data, ext)?)
}

/// The same for a package already opened and checked. A byte that is not
/// UTF-8 makes calamine refuse its part: then it is given U+FFFD in its place.
pub(super) fn open_package(package: &Package) -> Result<Workbook, String> {
    let workbook = open_as_is(package).or_else(|e| {
        let clean = is_bad_byte(&e).then(|| package.lossy()).flatten();
        clean.map_or(Err(e), |clean| open_as_is(&clean))
    })?;
    if super::repair::no_sheet_is_xml(package) {
        return Err("Failed to open workbook: every sheet part is broken".to_string());
    }
    Ok(workbook)
}

/// Whether calamine gave up on a byte its part's encoding cannot say.
fn is_bad_byte(error: &str) -> bool {
    error.contains("cannot decode")
}

fn open_as_is(package: &Package) -> Result<Workbook, String> {
    // calamine reads the parts itself, each no further than its listed size.
    let (ext, is_xls) = (package.ext.as_str(), package.is_xls);
    let result = catch_calamine_panic({
        let repaired = repaired_bytes(package);
        move || {
            // An encrypted .xlsx or .xlsb is such a container too: not for this reader.
            let changed = repaired.is_some();
            let owned = repaired.unwrap_or_else(|| package.data.to_vec());
            if is_xls {
                // Read whole at open, every sheet's grid included.
                let mut options = XlsOptions::default();
                options.max_cells = MAX_CELLS;
                return calamine::Xls::new_with_options(std::io::Cursor::new(owned), options)
                    .map(calamine::Sheets::Xls)
                    .map_err(|e| format!("Failed to open workbook: {}", calamine::Error::Xls(e)));
            }
            match changed {
                true => ZipArchive::new(std::io::Cursor::new(owned.as_slice()))
                    .map_or(Ok(()), check_ods)?,
                false => package.zip().map_or(Ok(()), check_ods)?,
            }
            calamine::open_workbook_auto_from_rs(std::io::Cursor::new(owned))
                .map_err(|e| format!("Failed to open workbook: {e}"))
        }
    });
    match result {
        Ok(Ok(wb)) => Ok(wb),
        // Recomputed rather than cloned up front: the repair is pure, and the
        // success path must not pay a full copy of the workbook for a fallback
        // that only ever runs when the open already failed.
        // Only when no reader was picked: reading again a file refused for its
        // size would take the memory after all.
        Ok(Err(generic)) if !generic.ends_with("Cannot detect file format") => Err(generic),
        Ok(Err(generic)) => {
            let bytes = repaired_bytes(package).unwrap_or_else(|| package.data.to_vec());
            Err(specific_open_error(&bytes, ext).unwrap_or(generic))
        }
        Err(_) => Err(
            "Failed to open workbook: malformed or unsupported spreadsheet (parser panic)"
                .to_string(),
        ),
    }
}

/// Apply the format-specific in-memory repairs calamine needs before it will
/// open the package; `None` when there is nothing to repair.
fn repaired_bytes(package: &Package) -> Option<Vec<u8>> {
    if package.ext == "ods" {
        repair_ods_bytes(package.zip()?)
    } else {
        // An XLM macro sheet or a <sheet> with an empty r:id makes calamine
        // reject the whole workbook at open time, before any sheet is read —
        // so the per-sheet isolation below never gets a chance. Drop those
        // entries from the sheet list and the ordinary worksheets load.
        super::repair::repaired(package)
    }
}

/// Recover the *reason* a workbook would not open, when content sniffing could
/// not even classify it.
///
/// An encrypted OOXML package is an OLE container with none of the parts
/// `open_workbook_auto_from_rs` looks for, so it reports the useless "Cannot
/// detect file format" instead of "Workbook is password protected". Opening
/// from a *path* never had this problem — calamine dispatched on the file
/// extension and the format's own reader produced the real message. We know the
/// extension here too, so ask that reader directly and keep the message.
///
/// Only ever called on the failure path, and only to improve the text: a format
/// that opens fine never reaches it.
fn specific_open_error(data: &[u8], ext: &str) -> Option<String> {
    use calamine::{Ods, Xls, Xlsb, Xlsx};
    let cursor = || std::io::Cursor::new(data.to_vec());
    // Wrap in calamine's own `Error` so the text matches what the path-based
    // `open_workbook_auto` produced ("Xlsx error: …", not bare "…").
    let err = match ext {
        "xlsx" | "xlsm" | "xltx" | "xltm" => Xlsx::new(cursor()).err().map(calamine::Error::Xlsx),
        "xlsb" => Xlsb::new(cursor()).err().map(calamine::Error::Xlsb),
        "ods" => Ods::new(cursor()).err().map(calamine::Error::Ods),
        "xls" => Xls::new(cursor()).err().map(calamine::Error::Xls),
        _ => None,
    }?;
    Some(format!("Failed to open workbook: {err}"))
}

/// Read a single worksheet range, converting both errors and calamine panics
/// into a clean `Err(String)`. See [`open_spreadsheet`] for why panics happen.
pub fn read_worksheet_range(
    workbook: &mut Workbook,
    sheet_name: &str,
    budget: &mut GridBudget<'_>,
) -> Result<calamine::Range<Data>, String> {
    let mut read = catch_calamine_panic(|| budget.range(workbook, sheet_name));
    // A sheet that fails may only hold a byte that is not UTF-8.
    if matches!(&read, Ok(Err(e)) if is_bad_byte(e)) {
        if let Some(clean) = budget.lossy() {
            *workbook = clean;
            read = catch_calamine_panic(|| budget.range(workbook, sheet_name));
        }
    }
    match read {
        Ok(Ok(range)) => Ok(range),
        Ok(Err(e)) => Err(format!("Failed to read sheet '{sheet_name}': {e}")),
        Err(_) => Err(format!(
            "Failed to read sheet '{sheet_name}': malformed or unsupported spreadsheet data (parser panic)"
        )),
    }
}

#[derive(Debug, Clone)]
pub struct XlsxChunkRecord {
    pub content: String,
    pub content_type: String,
    pub metadata: Value,
}

/// Split a flat list of serialised row strings into char-limited groups.
/// A single line that already exceeds the limit is kept as its own group rather than
/// being silently truncated.
pub fn split_content_lines(lines: Vec<String>, max_chunk_chars: usize) -> Vec<Vec<String>> {
    split_lines_below(lines, max_chunk_chars, 0)
}

/// [`split_content_lines`] with `reserved` characters of the first group
/// already taken, by a title.
pub(crate) fn split_lines_below(
    lines: Vec<String>,
    max_chunk_chars: usize,
    reserved: usize,
) -> Vec<Vec<String>> {
    if lines.is_empty() {
        return Vec::new();
    }
    let mut parts: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut current_len = reserved;

    for line in lines {
        let sep = if current.is_empty() { 0 } else { 1 };
        if !current.is_empty() && current_len + sep + line.len() > max_chunk_chars {
            parts.push(std::mem::take(&mut current));
            current_len = line.len();
            current.push(line);
        } else {
            current_len += sep + line.len();
            current.push(line);
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// `f` at the 15 significant digits Excel keeps.
pub(super) fn round15(f: f64) -> f64 {
    format!("{f:.14e}").parse().unwrap_or(f)
}

pub fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::String(s) => s.clone(),
        // Excel keeps 15 significant digits and no more; anything past that in
        // the file is IEEE-754 noise from whatever wrote it (`899.20000000000073`
        // is what is stored, `899.20` is what Excel shows). So: round to 15
        // significant digits, then print the shortest decimal that round-trips.
        //
        // `{:.4}` did that noise suppression by accident and charged three ways
        // for it. It picks decimal PLACES where the contract is significant
        // DIGITS, and places are magnitude-dependent:
        //   - `3.5E-4` came out `0.0003` — a 14% error
        //     (poi_NumberFormatTests.xlsx)
        //   - anything below 5e-5 collapsed to the literal string "0", so a
        //     satoshi, FX-rate or concentration column rendered as all zeros
        //   - `as i64` SATURATES in Rust, so any integral value past i64::MAX
        //     rendered as 9223372036854775807 — Avogadro's number became that
        // The last two are unexercised by this corpus, so only unit tests can
        // pin them; the snapshot never will.
        Data::Float(f) => {
            let f = *f;
            if !f.is_finite() {
                String::new()
            } else if f.fract() == 0.0 && (f as i64) as f64 == f {
                // A round-trip guard, not a magnitude guard: take the integer
                // form only when i64 represents this value exactly, which makes
                // the saturating cast unreachable.
                format!("{}", f as i64)
            } else {
                round15(f).to_string()
            }
        }
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        // Typed date/time cells (common in .ods and .xlsb, also present in .xlsx).
        // Without this they serialised to an empty string, silently dropping whole
        // date columns. `as_datetime()` (calamine `dates` feature) yields a chrono
        // NaiveDateTime whose Display is "YYYY-MM-DD HH:MM:SS".
        // calamine panics on a number too large to be any date, as a damaged
        // cell can hold.
        Data::DateTime(dt) => Some(dt)
            .filter(|dt| dt.as_f64().abs() < 1e9)
            .and_then(|dt| dt.as_datetime())
            .map(|d| d.to_string())
            .unwrap_or_else(|| dt.as_f64().to_string()),
        Data::DateTimeIso(s) => s.clone(),
        Data::DurationIso(s) => s.clone(),
        // A broken cell is not an empty cell. `#REF!` in a chunk is
        // information; a blank is a lie about what the sheet contains.
        // poi_46535.xlsx carries 331 of these.
        Data::Error(e) => format!("{e}"),
        // Data::Empty and any future calamine variant → empty cell.
        _ => String::new(),
    }
}

pub fn detect_header_row(rows: &[&[Data]]) -> Option<usize> {
    let header = header_shaped_row(rows)?;
    // What matters of a formatted number is that it is one, not its words.
    let text = |cell: &Data| match cell {
        Data::DurationIso(_) => "0".to_string(),
        cell => cell_to_string(cell),
    };
    let table = rows[header..].iter();
    let form = crate::formats::two_column::is_form(table.map(|r| r.iter().map(text)));
    (!form).then_some(header)
}

fn header_shaped_row(rows: &[&[Data]]) -> Option<usize> {
    // A header can only sit at the TOP of the data — above it there can be
    // nothing but blank rows. This used to keep scanning until it found
    // something header-shaped anywhere in the sheet, and every caller treats
    // rows above the header as non-data: on `poi_46535.xlsx` sheet `Others`,
    // rows 1-331 are `#REF!` error cells, the first all-string row is row 332,
    // and the sheet emitted **2 chunks for 331 rows** with `skipped_sheets`
    // empty — 99.4% of the sheet silently deleted, invisible to every oracle.
    // The first NON-EMPTY row now decides: header-shaped or there is no header.
    for (i, row) in rows.iter().enumerate() {
        let non_empty: Vec<_> = row.iter().filter(|c| !matches!(c, Data::Empty)).collect();
        if non_empty.is_empty() {
            // Leading blank rows are the one thing legitimately above a header.
            continue;
        }
        if non_empty.iter().all(|c| matches!(c, Data::String(_))) {
            return Some(i);
        }
        // Numeric index column (e.g. 0, 1, 2…) followed by all-string labels → header
        if non_empty.len() >= 2
            && match non_empty[0] {
                Data::Float(_) | Data::Int(_) => true,
                // The same number, shown as its format says (`001`).
                Data::DurationIso(s) => looks_numeric(s),
                _ => false,
            }
            && non_empty[1..].iter().all(|c| matches!(c, Data::String(_)))
        {
            return Some(i);
        }
        // First non-empty row is data: the sheet has no header row.
        return None;
    }
    None
}

/// How far down a sheet or a delimited file a title can push the table.
pub(crate) const TITLE_SEARCH_ROWS: usize = 20;

/// The title above a table: rows with exactly one filled cell, followed by a
/// row with at least two. The table starts at `skip`; a grid with no such row
/// near its top (a one-column list) has no title.
#[derive(Default)]
pub(crate) struct Title {
    pub skip: usize,
    pub text: String,
    /// The sheet rows the text came from.
    pub rows: Vec<usize>,
}

impl Title {
    /// `first_row` is the sheet row of `rows[0]`.
    pub fn of(rows: &[&[Data]], first_row: usize) -> Title {
        let mut title = Title::default();
        for (i, row) in rows.iter().take(TITLE_SEARCH_ROWS + 1).enumerate() {
            let mut filled = row.iter().filter(|c| !matches!(c, Data::Empty));
            match (filled.next(), filled.next()) {
                (None, _) => {}
                (Some(_), None) => title.rows.push(first_row + i),
                (Some(_), Some(_)) if title.rows.is_empty() => break,
                (Some(_), Some(_)) => {
                    title.skip = i;
                    let texts: Vec<String> = title
                        .rows
                        .iter()
                        .filter_map(|&r| {
                            rows[r - first_row]
                                .iter()
                                .find(|c| !matches!(c, Data::Empty))
                        })
                        .map(cell_to_string)
                        .collect();
                    title.text = texts.join("\n");
                    return title;
                }
            }
        }
        Title::default()
    }

    /// What the title takes of the first chunk, its newline included.
    pub fn reserved(&self) -> usize {
        match self.text.len() {
            0 => 0,
            n => n + 1,
        }
    }

    /// Put the title before the first chunk's rows, once. Returns the sheet
    /// rows that chunk now shows from it.
    pub fn prefix(&mut self, content: &mut String) -> Vec<usize> {
        let text = std::mem::take(&mut self.text);
        if text.is_empty() {
            return Vec::new();
        }
        *content = format!("{text}\n{content}");
        std::mem::take(&mut self.rows)
    }
}

/// [`detect_header_row`] for the table below any [`Title`].
pub(crate) fn header_below_title(rows: &[&[Data]], skip: usize) -> Option<usize> {
    detect_header_row(&rows[skip..]).map(|i| i + skip)
}

/// Excel's own grid limits. A `ref=` attribute or `_xlnm.Print_Area` string is
/// attacker-controlled, and both feed per-row allocations and row loops, so a
/// reference beyond the real grid is rejected rather than honoured:
/// `ref="A1:AAAAAAAAAA1"` otherwise yields a column count around 1.4e14.
pub const MAX_SHEET_COLS: usize = 16_384; // XFD
pub const MAX_SHEET_ROWS: usize = 1_048_576;

/// Convert a column label (`A`, `AB`, `XFD`) to a 0-based index.
///
/// Saturating and underflow-free on purpose: the old body was
/// `fold(...) - 1`, which underflowed to `usize::MAX` for an empty label and
/// overflowed `acc * 26` for a long run of letters — both reachable from a
/// crafted `ref=`.
pub fn col_letter_to_index(col: &str) -> usize {
    let mut acc = 0usize;
    for c in col.chars() {
        if !c.is_ascii_alphabetic() {
            break;
        }
        acc = acc
            .saturating_mul(26)
            .saturating_add(c.to_ascii_uppercase() as usize - 'A' as usize + 1);
        if acc > MAX_SHEET_COLS {
            // One past the last real column, so `parse_range_ref` rejects the
            // reference instead of silently accepting a clamped one. Saturating
            // to XFD would make `A1:AAAAAAAAAA1` look like a legal range.
            return MAX_SHEET_COLS;
        }
    }
    acc.saturating_sub(1)
}

pub fn parse_cell_ref(cell_ref: &str) -> Option<(usize, usize)> {
    let letters: String = cell_ref
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    let digits: String = cell_ref
        .chars()
        .skip_while(|c| c.is_ascii_alphabetic())
        .collect();
    if letters.is_empty() || digits.is_empty() {
        return None;
    }
    let col = col_letter_to_index(&letters);
    let row = digits.parse::<usize>().ok()?.saturating_sub(1);
    Some((row, col))
}

pub fn parse_range_ref(range_ref: &str) -> Option<(usize, usize, usize, usize)> {
    let parts: Vec<&str> = range_ref.split(':').collect();
    if parts.len() != 2 {
        return None;
    }
    let (r1, c1) = parse_cell_ref(parts[0])?;
    let (r2, c2) = parse_cell_ref(parts[1])?;
    // Outside the real grid this is not a range, it is an allocation request.
    if r1.max(r2) >= MAX_SHEET_ROWS || c1.max(c2) >= MAX_SHEET_COLS {
        return None;
    }
    Some((r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2)))
}

pub(super) fn read_zip_entry<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<Option<Vec<u8>>, String> {
    match archive.by_name(name) {
        Ok(mut entry) => {
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .map_err(|e| format!("Failed to read '{name}': {e}"))?;
            Ok(Some(buf))
        }
        Err(zip::result::ZipError::FileNotFound) => Ok(None),
        Err(e) => Err(format!("Failed to open '{name}' in xlsx archive: {e}")),
    }
}

fn local_name(name: QName<'_>) -> Vec<u8> {
    let bytes = name.as_ref();
    let idx = bytes
        .iter()
        .rposition(|b| *b == b':')
        .map(|i| i + 1)
        .unwrap_or(0);
    bytes[idx..].to_vec()
}

/// Attribute values are stored escaped (`R&amp;D`, `&quot;`), so every read
/// goes through the shared entity resolver — relationship `Target`s, table and
/// named-range names, and `xlink:href` alike.
fn attr_value(attr: &quick_xml::events::attributes::Attribute<'_>) -> String {
    crate::entities::decode_attr(attr)
}

pub(super) fn resolve_target(base_dir: &str, target: &str) -> String {
    if target.starts_with('/') {
        return target.trim_start_matches('/').to_string();
    }
    let mut parts: Vec<&str> = base_dir.split('/').collect();
    for segment in target.split('/') {
        match segment {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn parse_table_relationship_targets(rels_xml: &[u8]) -> Result<Vec<String>, String> {
    let mut reader = XmlReader::from_reader(rels_xml);
    let mut buf = Vec::new();
    let mut targets = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("Failed to parse worksheet relationships XML: {e}")),
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e))
                if local_name(e.name()).as_slice() == b"Relationship" =>
            {
                let mut rel_type = String::new();
                let mut target = String::new();
                for attr in e.attributes().flatten() {
                    let key = local_name(QName(attr.key.as_ref()));
                    if key.as_slice() == b"Type" {
                        rel_type = attr_value(&attr);
                    } else if key.as_slice() == b"Target" {
                        target = attr_value(&attr);
                    }
                }
                if rel_type.ends_with("/table") && !target.is_empty() {
                    targets.push(target);
                }
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(targets)
}

fn parse_table_name(table_xml: &[u8]) -> Result<Option<String>, String> {
    let mut reader = XmlReader::from_reader(table_xml);
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("Failed to parse table XML: {e}")),
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e))
                if local_name(e.name()).as_slice() == b"table" =>
            {
                let mut table_name: Option<String> = None;
                let mut display_name: Option<String> = None;
                for attr in e.attributes().flatten() {
                    let key = local_name(QName(attr.key.as_ref()));
                    let value = attr_value(&attr);
                    if key.as_slice() == b"name" {
                        table_name = Some(value);
                    } else if key.as_slice() == b"displayName" {
                        display_name = Some(value);
                    }
                }
                return Ok(table_name.or(display_name));
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(None)
}

/// Resolve a worksheet's part name from `xl/workbook.xml` + its rels.
///
/// The sheet's position in the workbook is **not** its part number. OOXML lists
/// `<sheet name="X" r:id="rIdN"/>` and the rels map `rIdN` to an arbitrary
/// target, so `sheet{ordinal}.xml` is a guess. Measured on
/// `poi_xlmmacro.xlsm`, where an XLM macro sheet occupies a slot and shifts
/// every worksheet after it: ordinal 2 resolves to `sheet1.xml`, ordinal 3 to
/// `sheet2.xml`. Named tables, images and drawings were therefore read from the
/// **wrong sheet** — silently, since the wrong sheet is still a valid sheet.
///
/// Returns the part path without the `xl/` prefix (e.g. `worksheets/sheet1.xml`),
/// or `None` when the workbook or its rels cannot be read — the caller then
/// keeps the historical ordinal guess, which is correct for 60 of the 62
/// zip-backed workbooks in the corpus.
pub fn resolve_sheet_part(
    archive: &mut ZipArchive<std::io::Cursor<Vec<u8>>>,
    sheet_name: &str,
) -> Option<String> {
    let wb = read_zip_entry(archive, "xl/workbook.xml").ok()??;
    let rels = read_zip_entry(archive, "xl/_rels/workbook.xml.rels").ok()??;
    SheetParts::of(&wb, &rels)
        .get(sheet_name)
        .map(str::to_string)
}

/// Each sheet's relationship id: that of the first entry of its name that has
/// one.
pub(super) fn sheet_rids(workbook_xml: &[u8]) -> HashMap<String, String> {
    let mut rids = HashMap::new();
    let mut reader = XmlReader::from_reader(workbook_xml);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(ref e)) | Ok(Event::Start(ref e)) => {
                let name = e.name();
                let local: &[u8] = name
                    .as_ref()
                    .rsplit(|b| *b == b':')
                    .next()
                    .unwrap_or(name.as_ref());
                if local == b"sheet" {
                    let mut this_name = String::new();
                    let mut rid = String::new();
                    for attr in e.attributes().flatten() {
                        let key = attr.key.as_ref();
                        let local_key: &[u8] = key.rsplit(|b| *b == b':').next().unwrap_or(key);
                        let val = crate::entities::decode_attr(&attr);
                        match local_key {
                            b"name" => this_name = val,
                            b"id" => rid = val,
                            _ => {}
                        }
                    }
                    if !rid.is_empty() {
                        rids.entry(this_name).or_insert(rid);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => return rids,
            _ => {}
        }
        buf.clear();
    }
}

/// Each relationship's target: that of the first one with its id that has one.
pub(super) fn rels_targets(rels_xml: &[u8]) -> HashMap<String, String> {
    let mut targets = HashMap::new();
    let mut reader = XmlReader::from_reader(rels_xml);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(ref e)) | Ok(Event::Start(ref e)) => {
                let name = e.name();
                let local: &[u8] = name
                    .as_ref()
                    .rsplit(|b| *b == b':')
                    .next()
                    .unwrap_or(name.as_ref());
                if local == b"Relationship" {
                    let mut id = String::new();
                    let mut target = String::new();
                    for attr in e.attributes().flatten() {
                        let key = String::from_utf8_lossy(attr.key.as_ref()).to_string();
                        let val = crate::entities::decode_attr(&attr);
                        match key.as_str() {
                            "Id" => id = val,
                            "Target" => target = val,
                            _ => {}
                        }
                    }
                    if !target.is_empty() {
                        targets.entry(id).or_insert(target);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => return targets,
            _ => {}
        }
        buf.clear();
    }
}

/// The `_rels` path for a worksheet part, e.g.
/// `worksheets/sheet1.xml` -> `xl/worksheets/_rels/sheet1.xml.rels`.
pub fn sheet_rels_path(part: &str) -> String {
    match part.rsplit_once('/') {
        Some((dir, file)) => format!("xl/{dir}/_rels/{file}.rels"),
        None => format!("xl/_rels/{part}.rels"),
    }
}

pub fn get_named_table_names_for_sheet(
    data: &[u8],
    ext: &str,
    sheet_index_1based: usize,
    sheet_name: &str,
) -> Result<Vec<String>, String> {
    let Ok(package) = Package::new(data, ext) else {
        return Ok(Vec::new());
    };
    let content = match package.zip() {
        Some(mut a) if ext == "ods" => read_zip_entry(&mut a, "content.xml"),
        _ => Ok(None),
    };
    table_names(&package, &content, sheet_index_1based, sheet_name)
}

/// [`get_named_table_names_for_sheet`] on a package already open; `content` is
/// an `.ods`'s `content.xml`.
pub(super) fn table_names(
    package: &Package,
    content: &Result<Option<Vec<u8>>, String>,
    sheet_index_1based: usize,
    sheet_name: &str,
) -> Result<Vec<String>, String> {
    // Not a ZIP archive (e.g. XLS): no named tables.
    let Some(mut archive) = package.zip() else {
        return Ok(Vec::new());
    };

    // ODF (.ods) stores named ranges as `table:named-range` in content.xml,
    // attributed to a sheet by the `table:cell-range-address` prefix
    // ("Sheet1.$A$1"). This is the ODS analogue of OOXML named tables.
    if package.ext == "ods" {
        return Ok(match content {
            Ok(Some(c)) => parse_ods_named_ranges_for_sheet(c, sheet_name),
            Ok(None) => Vec::new(),
            Err(e) => return Err(e.clone()),
        });
    }

    // .xlsx/.xlsm/.xltx/.xltm → sheetN.xml.rels; .xlsb → sheetN.bin.rels.
    // The referenced table parts (xl/tables/tableN.xml) are XML in both.
    // Prefer the workbook relationship over the ordinal guess — the sheet's
    // position is not its part number (see `resolve_sheet_part`).
    let resolved = package.sheet_part(sheet_name).map(sheet_rels_path);
    let xml_rels = resolved
        .clone()
        .unwrap_or_else(|| format!("xl/worksheets/_rels/sheet{}.xml.rels", sheet_index_1based));
    let bin_rels = resolved
        .unwrap_or_else(|| format!("xl/worksheets/_rels/sheet{}.bin.rels", sheet_index_1based));
    let rels_xml = match read_zip_entry(&mut archive, &xml_rels)? {
        Some(b) => b,
        None => match read_zip_entry(&mut archive, &bin_rels)? {
            Some(b) => b,
            None => return Ok(Vec::new()),
        },
    };

    let targets = parse_table_relationship_targets(&rels_xml)?;
    let mut names = Vec::new();
    for target in targets {
        let full_path = resolve_target("xl/worksheets", &target);
        let Some(table_xml) = read_zip_entry(&mut archive, &full_path)? else {
            continue;
        };
        if let Some(name) = parse_table_name(&table_xml)? {
            names.push(name);
        }
    }

    Ok(names)
}

/// Parse `table:named-range` elements from an ODS `content.xml`, returning the
/// names of those attributed to `sheet_name` (via the `table:cell-range-address`
/// or `table:base-cell-address` prefix, e.g. `"Sheet1.$A$1"`).
/// One ODS named range: its name and the cell region it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdsNamedRange {
    pub name: String,
    pub start_row: usize,
    pub end_row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

/// Parse an ODF cell reference — `Sheet1.$A$1`, `.$C$4`, `$Sheet1.A1` — into a
/// 0-based (row, col).
fn parse_ods_cell_ref(reference: &str) -> Option<(usize, usize)> {
    let cell = reference.rsplit('.').next()?;
    let cell = cell.trim_start_matches('$');
    let mut col = 0usize;
    let mut chars = cell.chars().peekable();
    let mut saw_letter = false;
    while let Some(c) = chars.peek() {
        if c.is_ascii_alphabetic() {
            col = col * 26 + (c.to_ascii_uppercase() as usize - 'A' as usize + 1);
            saw_letter = true;
            chars.next();
        } else {
            break;
        }
    }
    if !saw_letter {
        return None;
    }
    let rest: String = chars.collect();
    let row: usize = rest.trim_start_matches('$').parse().ok()?;
    (row > 0).then(|| (row - 1, col - 1))
}

/// Named ranges on `sheet_name`, with the region each one covers.
///
/// [`get_named_table_names_for_sheet`] returns only the names, which is all
/// `sheet` mode needs. `table` mode has to know *where* each range is to decide
/// whether a detected region is that named table.
pub fn get_ods_named_ranges_for_sheet(content: &[u8], sheet_name: &str) -> Vec<OdsNamedRange> {
    let mut reader = XmlReader::from_reader(content);
    let mut buf = Vec::new();
    let mut out = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) | Err(_) => break,
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e))
                if local_name(e.name()).as_slice() == b"named-range" =>
            {
                let mut name: Option<String> = None;
                let mut address: Option<String> = None;
                for attr in e.attributes().flatten() {
                    let key = local_name(QName(attr.key.as_ref()));
                    let value = attr_value(&attr);
                    match key.as_slice() {
                        b"name" => name = Some(value),
                        b"cell-range-address" => address = Some(value),
                        _ => {}
                    }
                }
                if let (Some(name), Some(address)) = (name, address) {
                    let on_sheet = address
                        .split('.')
                        .next()
                        .map(|s| s.trim_start_matches('$').trim_matches('\''))
                        .is_some_and(|s| s == sheet_name);
                    // A single-cell range has no ':' — `Sheet1.$A$1`. It is
                    // still a named range, and its region is that one cell.
                    let (from, to) = match address.split_once(':') {
                        Some((a, b)) => (a, b),
                        None => (address.as_str(), address.as_str()),
                    };
                    if let (true, Some(a), Some(b)) =
                        (on_sheet, parse_ods_cell_ref(from), parse_ods_cell_ref(to))
                    {
                        out.push(OdsNamedRange {
                            name,
                            start_row: a.0.min(b.0),
                            end_row: a.0.max(b.0),
                            start_col: a.1.min(b.1),
                            end_col: a.1.max(b.1),
                        });
                    }
                }
            }
            _ => {}
        }
        buf.clear();
    }
    out
}

fn parse_ods_named_ranges_for_sheet(content: &[u8], sheet_name: &str) -> Vec<String> {
    let mut reader = XmlReader::from_reader(content);
    let mut buf = Vec::new();
    let mut names = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) | Err(_) => break,
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e))
                if local_name(e.name()).as_slice() == b"named-range" =>
            {
                let mut name: Option<String> = None;
                let mut range_sheet: Option<String> = None;
                for attr in e.attributes().flatten() {
                    let key = local_name(QName(attr.key.as_ref()));
                    let value = attr_value(&attr);
                    match key.as_slice() {
                        b"name" => name = Some(value),
                        b"cell-range-address" | b"base-cell-address" if range_sheet.is_none() => {
                            // "Sheet1.$A$1" → sheet is the part before the first '.'
                            let raw = value.split('.').next().unwrap_or("");
                            range_sheet =
                                Some(raw.trim_start_matches('$').trim_matches('\'').to_string());
                        }
                        _ => {}
                    }
                }
                if let (Some(name), Some(rs)) = (name, range_sheet) {
                    if rs == sheet_name {
                        names.push(name);
                    }
                }
            }
            _ => {}
        }
        buf.clear();
    }
    names
}

#[derive(Debug, Clone)]
pub struct DataRegion {
    pub start_row: usize,
    pub end_row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

pub fn detect_contiguous_regions(rows: &[&[Data]], base_row: usize) -> Vec<DataRegion> {
    let mut regions = Vec::new();

    let mut current_start: Option<usize> = None;
    let mut current_min_col = usize::MAX;
    let mut current_max_col = 0usize;

    for (row_idx, row) in rows.iter().enumerate() {
        let mut first_non_empty: Option<usize> = None;
        let mut last_non_empty: Option<usize> = None;
        for (col_idx, cell) in row.iter().enumerate() {
            if !matches!(cell, Data::Empty) {
                if first_non_empty.is_none() {
                    first_non_empty = Some(col_idx);
                }
                last_non_empty = Some(col_idx);
            }
        }

        match (first_non_empty, last_non_empty) {
            (Some(first), Some(last)) => {
                if current_start.is_none() {
                    current_start = Some(row_idx);
                    current_min_col = first;
                    current_max_col = last;
                } else {
                    current_min_col = current_min_col.min(first);
                    current_max_col = current_max_col.max(last);
                }
            }
            _ => {
                if let Some(start) = current_start {
                    let end = row_idx.saturating_sub(1);
                    regions.push(DataRegion {
                        start_row: base_row + start,
                        end_row: base_row + end,
                        start_col: current_min_col,
                        end_col: current_max_col,
                    });
                    current_start = None;
                    current_min_col = usize::MAX;
                    current_max_col = 0;
                }
            }
        }
    }

    if let Some(start) = current_start {
        let end = rows.len().saturating_sub(1);
        regions.push(DataRegion {
            start_row: base_row + start,
            end_row: base_row + end,
            start_col: current_min_col,
            end_col: current_max_col,
        });
    }

    regions
}

pub fn serialize_row_kv(headers: &[String], cells: &[Data]) -> String {
    let mut allow = Allowance(usize::MAX, usize::MAX);
    row_line(headers, cells, true, headers.len(), &mut allow)
}

/// One data row as a chunk writes it: `label: value` entries, one per header,
/// or the `col_count` values alone.
pub(crate) fn row_line(
    headers: &[String],
    cells: &[Data],
    include_headers: bool,
    col_count: usize,
    allow: &mut Allowance,
) -> String {
    let columns = if include_headers {
        headers.len()
    } else {
        col_count
    };
    let values: Vec<String> = (0..columns)
        .map(|idx| cells.get(idx).map(cell_to_string).unwrap_or_default())
        .collect();
    let written = cells.iter().filter(|c| !matches!(c, Data::Empty)).count();
    allow.earn(values.iter().map(String::len).sum(), written);
    if !include_headers {
        return values.join(" | ");
    }
    headers
        .iter()
        .zip(values)
        .map(|(name, value)| format!("{}: {value}", allow.label(name)))
        .collect::<Vec<_>>()
        .join(" | ")
}

/// The columns a row fills, up to its last cell.
pub(crate) fn filled(row: &[Data]) -> usize {
    row.iter()
        .rposition(|c| !matches!(c, Data::Empty))
        .map_or(0, |i| i + 1)
}

/// The columns the widest of the sheet rows `shown` fills, counted from column
/// `from` of `rows`, whose first is sheet row `first_row`.
pub(crate) fn widest(rows: &[&[Data]], first_row: usize, shown: &[usize], from: usize) -> usize {
    shown
        .iter()
        .filter_map(|r| rows.get(r.checked_sub(first_row)?)?.get(from..))
        .map(filled)
        .max()
        .unwrap_or(0)
}

fn row_is_empty(row: &[Data]) -> bool {
    row.iter().all(|cell| matches!(cell, Data::Empty))
}

pub fn row_is_empty_public(row: &[Data]) -> bool {
    row_is_empty(row)
}

/// Index of the first data row, honouring the header fallback.
///
/// Header detection is a heuristic. When it decides that a sheet's *only*
/// rows are headers, starting after them yields nothing and the sheet is
/// dropped without a word — losing a single-cell sheet, a merged title, or a
/// template that carries just its column names. In that case fall back to the
/// header row itself so its content is emitted.
///
/// This lives here because it applies to **every** row-consuming mode. It used
/// to be written out per mode, and only `row` and `sheet` ever got it:
/// `semantic`, `page_aware`, `sliding_window` and `table` each silently dropped
/// content on ~14 fixtures in the corpus, and batch `sliding_window` disagreed
/// with its own streaming path as a result. One definition, one
/// behaviour.
///
/// Callers may pass raw or column-padded rows: padding adds `Data::Empty`,
/// which cannot change whether a row is empty.
pub fn data_start_with_header_fallback(
    rows: &[&[Data]],
    header_row_index: Option<usize>,
    skip_empty_rows: bool,
) -> usize {
    let data_start = header_row_index.map_or(0, |idx| idx + 1);
    let has_data_rows = rows
        .iter()
        .skip(data_start)
        .any(|row| !(skip_empty_rows && row_is_empty(row)));
    if has_data_rows {
        data_start
    } else {
        header_row_index.unwrap_or(data_start)
    }
}

/// The names of `col_count` columns: the header row's cell, or `Column N` by
/// the sheet's own numbering, `first_col` (from 0) being the first of them.
pub(super) fn build_headers(
    rows: &[&[Data]],
    header_row_index: Option<usize>,
    col_count: usize,
    first_col: usize,
) -> Vec<String> {
    (0..col_count)
        .map(|idx| {
            let header = header_row_index
                .and_then(|row_index| rows.get(row_index))
                .and_then(|row| row.get(idx))
                .map(cell_to_string)
                .unwrap_or_default();
            if header.trim().is_empty() {
                format!("Column {}", first_col + idx + 1)
            } else {
                header
            }
        })
        .collect()
}

fn serialize_row_values(cells: &[Data], col_count: usize) -> String {
    (0..col_count)
        .map(|idx| cells.get(idx).map(cell_to_string).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" | ")
}

pub fn serialize_row_values_public(cells: &[Data], col_count: usize) -> String {
    serialize_row_values(cells, col_count)
}

fn build_chunk_content(
    grouped_rows: &[(usize, &[Data])],
    headers: &[String],
    include_headers: bool,
    col_count: usize,
    allow: &mut Allowance,
) -> String {
    grouped_rows
        .iter()
        .map(|(_, row)| row_line(headers, row, include_headers, col_count, allow))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Record which sheets were skipped, on every chunk.
///
/// An earlier fix made an unreadable sheet skippable instead of fatal, which was right —
/// but it made the loss *silent*: a workbook whose chart sheet cannot be read
/// now returns the other sheets and says nothing. `skipped_sheets` is always
/// present (empty when nothing was dropped) so its absence never has to be
/// interpreted.
pub fn stamp_skipped_sheets(chunks: &mut [XlsxChunkRecord], skipped: &[String]) {
    for chunk in chunks.iter_mut() {
        if let Some(map) = chunk.metadata.as_object_mut() {
            map.insert("skipped_sheets".into(), json!(skipped));
        }
    }
}

/// Mark the chunk just pushed with what is hidden among the rows it shows and
/// its `col_count` columns from `first_col`.
pub(super) fn stamp_last(
    chunks: &mut [XlsxChunkRecord],
    sheet: &super::book::BookSheet,
    rows: Vec<usize>,
    first_col: usize,
    col_count: usize,
) {
    if let Some(chunk) = chunks.last_mut() {
        let columns = first_col..=first_col + col_count.saturating_sub(1);
        sheet.hidden.stamp(&mut chunk.metadata, rows, columns);
    }
}

/// `chunk_index` counts within a sheet: a further table of the same sheet goes
/// on from the chunks of the ones before it.
pub(super) fn continued_index(chunks: &[XlsxChunkRecord], sheet: &super::book::BookSheet) -> usize {
    chunks
        .iter()
        .rev()
        .take_while(|c| {
            c.metadata["sheet_index"] == sheet.index && c.metadata["blocks"][0] != sheet.table_id
        })
        .count()
}

pub(crate) fn build_row_chunks(
    book: &super::book::Book,
    rows_per_chunk: usize,
    include_headers: bool,
    sheet_names: Vec<String>,
    skip_empty_rows: bool,
) -> Result<Vec<XlsxChunkRecord>, String> {
    let mut chunks = Vec::new();
    let mut allow = Allowance::default();
    let mut first_sheet_error: Option<String> = None;
    let mut skipped_sheets: Vec<String> = Vec::new();
    for sheet in book.select(&sheet_names)? {
        let sheet_name = sheet.name.clone();
        let sheet_index = sheet.index;

        // A sheet calamine cannot read (chart sheets, XLM macro sheets) must not
        // take the whole workbook down with it — skip it and keep going.
        let range = match sheet.range() {
            Ok(range) => range,
            Err(e) => {
                first_sheet_error.get_or_insert(e);
                skipped_sheets.push(sheet_name.clone());
                continue;
            }
        };
        let base_row_index = range.start().map(|(row, _)| row as usize).unwrap_or(0);

        let rows: Vec<&[Data]> = range.rows().collect();
        if rows.is_empty() {
            continue;
        }

        let mut title = Title::of(&rows, base_row_index);
        let base_col = range.start().map_or(0, |(_, col)| col as usize);
        let base_row_index = base_row_index + title.skip;
        let rows = &rows[title.skip..];
        let header_row_index = detect_header_row(rows);
        let col_count = rows.iter().map(|row| row.len()).max().unwrap_or(0);
        if col_count == 0 {
            continue;
        }
        let start_row_index =
            data_start_with_header_fallback(rows, header_row_index, skip_empty_rows);
        let headers = build_headers(rows, header_row_index, col_count, base_col);

        let mut pending_rows: Vec<(usize, &[Data])> = Vec::new();
        let mut chunk_index = continued_index(&chunks, sheet);

        for (row_index, row) in rows.iter().enumerate().skip(start_row_index) {
            if skip_empty_rows && row_is_empty(row) {
                continue;
            }

            pending_rows.push((base_row_index + row_index, row));
            if pending_rows.len() == rows_per_chunk {
                let content = build_chunk_content(
                    &pending_rows,
                    &headers,
                    include_headers,
                    col_count,
                    &mut allow,
                );
                let first_row_index = pending_rows[0].0;
                let actual_row_count = pending_rows.len();
                let mut content = content;
                let mut shown = title.prefix(&mut content);
                shown.extend(pending_rows.iter().map(|r| r.0));
                chunks.push(XlsxChunkRecord {
                    content,
                    content_type: CT_ROW.to_string(),
                    metadata: json!({
                        "sheet_name": allow.label(&sheet_name),
                        "sheet_index": sheet_index,
                        "blocks": [sheet.table_id],
                        "row_index": first_row_index,
                        "header_row": allow.header_row(&headers, pending_rows.iter().map(|r| filled(r.1)).max().unwrap_or(0)),
                        "col_count": col_count,
                        "rows_per_chunk": rows_per_chunk,
                        "actual_row_count": actual_row_count,
                        "chunk_index": chunk_index,
                    }),
                });
                stamp_last(&mut chunks, sheet, shown, base_col, col_count);
                pending_rows.clear();
                chunk_index += 1;
            }
        }

        if !pending_rows.is_empty() {
            let content = build_chunk_content(
                &pending_rows,
                &headers,
                include_headers,
                col_count,
                &mut allow,
            );
            let first_row_index = pending_rows[0].0;
            let actual_row_count = pending_rows.len();
            let mut content = content;
            let mut shown = title.prefix(&mut content);
            shown.extend(pending_rows.iter().map(|r| r.0));
            chunks.push(XlsxChunkRecord {
                content,
                content_type: CT_ROW.to_string(),
                metadata: json!({
                    "sheet_name": allow.label(&sheet_name),
                    "sheet_index": sheet_index,
                    "blocks": [sheet.table_id],
                    "row_index": first_row_index,
                    "header_row": allow.header_row(&headers, pending_rows.iter().map(|r| filled(r.1)).max().unwrap_or(0)),
                    "col_count": col_count,
                    "rows_per_chunk": rows_per_chunk,
                    "actual_row_count": actual_row_count,
                    "chunk_index": chunk_index,
                }),
            });
            stamp_last(&mut chunks, sheet, shown, base_col, col_count);
        }
    }
    // Nothing came out and a sheet failed to read: not an empty workbook,
    // it is an unreadable one — surface the first failure rather than
    // returning success with no chunks.
    if chunks.is_empty() {
        if let Some(e) = first_sheet_error {
            return Err(e);
        }
    }

    stamp_skipped_sheets(&mut chunks, &skipped_sheets);
    Ok(chunks)
}

#[cfg(test)]
mod cell_rendering_tests {
    use super::cell_to_string;
    use calamine::Data;

    /// `{:.4}` truncated to four decimal PLACES where the contract is fifteen
    /// significant DIGITS. Places are magnitude-dependent, so small values lost
    /// everything: `3.5E-4` came out `0.0003`, a 14% error, and anything below
    /// 5e-5 collapsed to the literal string "0".
    #[test]
    fn a_number_counts_as_one_however_it_is_shown() {
        use super::detect_header_row;
        let (text, shown) = (
            |s: &str| Data::String(s.into()),
            |s: &str| Data::DurationIso(s.into()),
        );
        let index = [shown("001"), text("Name"), text("City")];
        assert_eq!(detect_header_row(&[&index]), Some(0));
        let time = [shown("10:30:00"), text("Call"), text("Ann")];
        assert_eq!(detect_header_row(&[&time]), None);
        // `Years: 40` and `$5.00` are one kind of value: a table, not a form.
        let rows = [
            [text("Name"), text("Age")],
            [text("Ann"), shown("Years: 40")],
            [text("Bob"), shown("$5.00")],
        ];
        assert_eq!(detect_header_row(&[&rows[0], &rows[1], &rows[2]]), Some(0));
    }

    #[test]
    fn small_magnitudes_keep_their_value() {
        assert_eq!(cell_to_string(&Data::Float(3.5e-4)), "0.00035");
        assert_eq!(cell_to_string(&Data::Float(1e-8)), "0.00000001");
        assert_ne!(cell_to_string(&Data::Float(1e-8)), "0");
    }

    /// Rust's float->int `as` cast SATURATES. Any integral value past i64::MAX
    /// rendered as 9223372036854775807 — Avogadro's number became that literal.
    #[test]
    fn huge_integral_values_do_not_saturate() {
        let out = cell_to_string(&Data::Float(6.02214076e23));
        assert_ne!(out, "9223372036854775807", "the cast still saturates");
        assert!(out.starts_with("602214076"), "unexpected rendering: {out}");
        assert_ne!(
            cell_to_string(&Data::Float(1e19)),
            "9223372036854775807",
            "the cast still saturates"
        );
    }

    /// The half that must not regress: IEEE-754 noise is still suppressed, and
    /// ordinary values still render cleanly.
    #[test]
    fn ieee_noise_is_still_suppressed() {
        assert_eq!(cell_to_string(&Data::Float(0.18999999999999995)), "0.19");
        assert_eq!(cell_to_string(&Data::Float(2500.0)), "2500");
        assert_eq!(cell_to_string(&Data::Float(-0.5)), "-0.5");
        assert_eq!(cell_to_string(&Data::Float(0.0)), "0");
    }

    /// A non-finite value has no honest decimal form; an empty cell is closer
    /// to the truth than "NaN" or "inf" appearing as data.
    #[test]
    fn non_finite_values_render_empty() {
        assert_eq!(cell_to_string(&Data::Float(f64::NAN)), "");
        assert_eq!(cell_to_string(&Data::Float(f64::INFINITY)), "");
    }

    /// A broken cell is not an empty cell.
    #[test]
    fn error_cells_say_what_they_are() {
        use calamine::CellErrorType;
        assert_eq!(cell_to_string(&Data::Error(CellErrorType::Div0)), "#DIV/0!");
        assert_eq!(cell_to_string(&Data::Error(CellErrorType::Ref)), "#REF!");
        assert_ne!(cell_to_string(&Data::Error(CellErrorType::NA)), "");
    }
}

#[cfg(test)]
mod date_tests {
    use calamine::{Data, ExcelDateTime, ExcelDateTimeType};

    #[test]
    fn a_number_too_large_to_be_a_date_is_written_as_a_number() {
        let date = ExcelDateTime::new(1e300, ExcelDateTimeType::DateTime, false);
        assert_eq!(
            super::cell_to_string(&Data::DateTime(date)),
            1e300.to_string()
        );
    }
}
