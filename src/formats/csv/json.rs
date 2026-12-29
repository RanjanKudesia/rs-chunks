//! CSV/TSV -> the structured document (`crate::document`): one `table`
//! block of the records exactly as parsed (ragged rows ragged, empty rows
//! kept), the first row marked `header` when the header sniff says it is one,
//! and the detected delimiter in `metadata.custom.delimiter`.

use crate::document::{Block, Cell, Common, Document, Row, SCHEMA};

use super::table::Table;

pub(crate) fn document_from_bytes(data: &[u8], delimiter: Option<u8>) -> Result<Document, String> {
    let table = Table::from_bytes(data, delimiter, "auto")?;
    // The dispatch chunks with `skip_empty_rows = true`; the sniff sees what it sees.
    let has_header = super::chunker::parse_csv_to_rows(table.clone(), true).3;
    let header_at = super::chunker::split_title(&table.records).1;
    let mut blocks = Vec::new();
    if !table.records.is_empty() {
        let rows = table
            .records
            .iter()
            .enumerate()
            .map(|(i, r)| Row {
                before: 0,
                cells: r
                    .iter()
                    .map(|t| Cell {
                        hidden: false,
                        text: t.clone(),
                        kind: None,
                        colspan: 1,
                        rowspan: 1,
                        value: None,
                        blocks: Vec::new(),
                    })
                    .collect(),
                header: i == header_at && has_header,
            })
            .collect();
        blocks.push(Block::Table {
            common: Common::default(),
            rows,
        });
    }
    let mut doc = Document {
        schema: SCHEMA.into(),
        format: "csv".into(),
        metadata: Default::default(),
        pagination: None,
        blocks,
        annotations: Default::default(),
    };
    doc.metadata.custom.insert(
        "delimiter".into(),
        (table.delimiter as char).to_string().into(),
    );
    Ok(doc)
}
