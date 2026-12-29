//! What every CSV/TSV mode and the markdown renderer read: the decoded
//! records, the delimiter, and the encoding label. Read once per call. The
//! seam of the JSON-first design: built from the bytes here, from a JSON
//! document by `lower()`.

use csv::{ReaderBuilder, Trim};

use super::common::{cell_records, decode_to_utf8, sniff_delimiter};
use super::tsv_quotes::StrayQuotes;
use crate::formats::xlsx::{check_text, text_budget};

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
        let sniffed = sniff_delimiter(text.lines().map(Ok::<_, String>))?;
        let no_data_line = delimiter.is_none() && sniffed.is_none();
        let mut table = Table {
            records: Vec::new(),
            delimiter: delimiter.or(sniffed).unwrap_or(b','),
            encoding: encoding.to_string(),
            no_data_line,
        };
        // Blank input parses fine and holds nothing (TECH_DEBT T6); it must
        // not reach delimiter detection or become a header row.
        if text.trim().is_empty() {
            return Ok(table);
        }
        // No `.comment(...)`: RFC 4180 defines no comment convention, so a
        // leading `#` is data (see chunker::parse_csv_to_rows).
        let input = StrayQuotes::new(text.as_bytes(), table.delimiter);
        let reader = ReaderBuilder::new()
            .delimiter(table.delimiter)
            .trim(Trim::None)
            .flexible(true)
            .has_headers(false)
            .from_reader(input);
        // The same limit as a workbook's cells, for every copy made of them.
        let (mut text_bytes, mut filled) = (0usize, 0usize);
        // The filled cells there were when the text went over.
        let mut over = None;
        for (i, record) in cell_records(reader).enumerate() {
            let record = record.map_err(|err| {
                if i == 0 {
                    format!("Failed to read CSV header: {err}")
                } else {
                    format!("Failed to read CSV row: {err}")
                }
            })?;
            text_bytes += record.iter().map(String::len).sum::<usize>();
            filled += record.iter().filter(|c| !c.is_empty()).count();
            // Once over, the rest is only counted, for the message.
            if over.is_some() || text_bytes > text_budget(filled) {
                over.get_or_insert(filled);
                table.records = Vec::new();
            } else {
                table.records.push(record);
            }
        }
        if let Some(filled) = over {
            check_text(text_bytes, filled)?;
        }
        Ok(table)
    }
}
