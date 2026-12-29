//! `table` mode: rows outside every declared table come out too, as ordinary
//! regions in sheet order, and nothing twice.

use std::io::Write;

use chunks_rs::formats::xlsx;

/// A sheet starting in column B: a line, a declared table at B3:C4 with a
/// note beside it, a gap and two more rows.
fn workbook() -> Vec<u8> {
    let cell =
        |at: &str, text: &str| format!(r#"<c r="{at}" t="inlineStr"><is><t>{text}</t></is></c>"#);
    let row = |n: u32, cells: &[(&str, &str)]| {
        let cells: String = cells
            .iter()
            .map(|(c, t)| cell(&format!("{c}{n}"), t))
            .collect();
        format!(r#"<row r="{n}">{cells}</row>"#)
    };
    let sheet = [
        row(1, &[("B", "Before one"), ("C", "Before two")]),
        row(3, &[("B", "Name"), ("C", "Qty")]),
        row(4, &[("B", "Apple"), ("C", "3"), ("E", "Beside")]),
        row(6, &[("B", "Total"), ("C", "After")]),
        row(7, &[("B", "Sum"), ("C", "Last")]),
    ]
    .concat();
    let parts = [
        ("[Content_Types].xml", r#"<Types/>"#.to_string()),
        ("_rels/.rels", r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.to_string()),
        ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#.to_string()),
        ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#.to_string()),
        ("xl/worksheets/sheet1.xml", format!("<worksheet><sheetData>{sheet}</sheetData></worksheet>")),
        ("xl/worksheets/_rels/sheet1.xml.rels", r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table1.xml"/></Relationships>"#.to_string()),
        ("xl/tables/table1.xml", r#"<table name="Fruit" ref="B3:C4"><tableColumns><tableColumn name="Name"/><tableColumn name="Qty"/></tableColumns></table>"#.to_string()),
    ];
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in parts {
        z.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

#[test]
fn rows_outside_a_declared_table_come_out_once_and_in_order() {
    let data = workbook();
    let chunks = xlsx::chunk_from_bytes(
        &data,
        "xlsx",
        "table",
        50,
        3,
        1,
        true,
        Vec::new(),
        true,
        2000,
    )
    .unwrap();
    let text: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
    // A one-line region is its own header, as anywhere else.
    assert_eq!(
        text,
        [
            "Before one: Before one | Before two: Before two",
            "Name: Apple | Qty: 3",
            "Beside: Beside",
            "Total: Sum | After: Last",
        ]
    );
    assert_eq!(chunks[1].metadata["table_name"], "Fruit");

    let doc = xlsx::to_document_from_bytes(&data, "xlsx").unwrap();
    let again = xlsx::chunk_document(&doc, "table", 50, 3, 1).unwrap();
    assert_eq!(
        text,
        again.iter().map(|c| c.content.as_str()).collect::<Vec<_>>()
    );
}
