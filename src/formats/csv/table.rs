//! What every CSV/TSV mode and the markdown renderer read: the decoded
//! records, the delimiter, and the encoding label. Read once per call. The
//! seam of the JSON-first design: built from the bytes here, from a JSON
//! document by `lower()`.

use csv::{ReaderBuilder, Trim};

use super::common::{decode_to_utf8, detect_delimiter, first_data_line};

#[derive(Clone)]
pub(crate) struct Table {
    /// Every record as parsed: ragged rows stay ragged, empty rows stay.
    pub records: Vec<Vec<String>>,
    pub delimiter: u8,
    /// The encoding label the caller passed (`"auto"` from the dispatch),
    /// reported in chunk metadata as given.
    pub encoding: String,
    /// No delimiter was given and every line is blank: markdown renders
    /// nothing for such a file.
    pub no_data_line: bool,
}

impl Table {
    pub fn from_bytes(data: &[u8], delimiter: Option<u8>, encoding: &str) -> Result<Table, String> {
        let text = decode_to_utf8(data, encoding)?;
        // A file of nothing but `#` lines is data too (RFC 4180 has no
        // comments): `#ff0000,red` is a colour, and its chunks show it.
        let first = first_data_line(&text).or_else(|| text.lines().find(|l| !l.trim().is_empty()));
        let no_data_line = delimiter.is_none() && first.is_none();
        let mut table = Table {
            records: Vec::new(),
            delimiter: delimiter.unwrap_or(b','),
            encoding: encoding.to_string(),
            no_data_line,
        };
        // Blank input parses fine and holds nothing (TECH_DEBT T6); it must
        // not reach delimiter detection or become a header row.
        if text.trim().is_empty() {
            return Ok(table);
        }
        if delimiter.is_none() {
            table.delimiter = first.map(detect_delimiter).unwrap_or(b',');
        }
        // No `.comment(...)`: RFC 4180 defines no comment convention, so a
        // leading `#` is data (see chunker::parse_csv_to_rows).
        let mut reader = ReaderBuilder::new()
            .delimiter(table.delimiter)
            .trim(Trim::None)
            .flexible(true)
            .has_headers(false)
            .from_reader(text.as_bytes());
        for (i, record) in reader.records().enumerate() {
            let record = record.map_err(|err| {
                if i == 0 {
                    format!("Failed to read CSV header: {err}")
                } else {
                    format!("Failed to read CSV row: {err}")
                }
            })?;
            table
                .records
                .push(record.iter().map(str::to_string).collect());
        }
        Ok(table)
    }
}
