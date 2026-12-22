//! A CSV/TSV structured document -> the [`Table`] every mode reads: the
//! records are the table's rows, the delimiter `metadata.custom.delimiter`.

use crate::document::{Block, Document};

use super::table::Table;

pub(super) fn table(doc: &Document) -> Table {
    let records: Vec<Vec<String>> = doc
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Table { rows, .. } => Some(
                rows.iter()
                    .map(|r| r.cells.iter().map(|c| c.text.clone()).collect()),
            ),
            _ => None,
        })
        .flatten()
        .collect();
    let tsv = doc.format == "tsv";
    let delimiter = doc
        .metadata
        .custom
        .get("delimiter")
        .and_then(|d| d.as_str())
        .and_then(|d| d.bytes().next())
        .unwrap_or(if tsv { b'\t' } else { b',' });
    // ponytail: "no data line" is recomputed from the records (every one blank
    // or starting with `#`); a quoted first field that starts with `#` reads
    // as a comment here though it was data in the file.
    let no_data_line = !tsv
        && records.iter().all(|r| {
            r.iter().all(|f| f.trim().is_empty())
                || r.first().is_some_and(|f| f.trim_start().starts_with('#'))
        });
    Table {
        records,
        delimiter,
        encoding: "auto".into(),
        no_data_line,
    }
}
