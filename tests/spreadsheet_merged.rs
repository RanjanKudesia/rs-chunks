//! A merged cell's value reads in every row and header column it covers, in
//! every mode, the stream, Markdown and the structured document.

use std::io::Write;

use chunks_rs::formats::xlsx;

const MODES: [&str; 6] = [
    "row",
    "table",
    "sheet",
    "semantic",
    "page_aware",
    "sliding_window",
];

fn zipped(parts: &[(&str, String)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in parts {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

/// One sheet `S` with these rows of `(cell, text)` and these merges.
fn xlsx_of(rows: &[(u32, &[(&str, &str)])], merges: &[&str]) -> Vec<u8> {
    let sheet: String = rows
        .iter()
        .map(|(n, cells)| {
            let cells: String = cells
                .iter()
                // `#5` is the number 5.
                .map(|(c, t)| match t.strip_prefix('#') {
                    Some(v) => format!(r#"<c r="{c}{n}"><v>{v}</v></c>"#),
                    None => format!(r#"<c r="{c}{n}" t="inlineStr"><is><t>{t}</t></is></c>"#),
                })
                .collect();
            format!(r#"<row r="{n}">{cells}</row>"#)
        })
        .collect();
    let merges: String = merges
        .iter()
        .map(|r| format!(r#"<mergeCell ref="{r}"/>"#))
        .collect();
    zipped(&[
        ("[Content_Types].xml", "<Types/>".into()),
        ("_rels/.rels", r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.into()),
        ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#.into()),
        ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#.into()),
        ("xl/worksheets/sheet1.xml", format!("<worksheet><sheetData>{sheet}</sheetData><mergeCells>{merges}</mergeCells></worksheet>")),
    ])
}

fn chunks(data: &[u8], ext: &str, mode: &str) -> Vec<String> {
    xlsx::chunk_from_bytes(data, ext, mode, 1, 3, 1, true, Vec::new(), true, 2000)
        .unwrap()
        .into_iter()
        .map(|c| c.content)
        .collect()
}

/// Every mode reads the same from the file, the stream and the document.
fn agrees_everywhere(data: &[u8], ext: &str) {
    let doc = xlsx::to_document_from_bytes(data, ext).unwrap();
    for mode in MODES {
        let file = chunks(data, ext, mode);
        let stream: Vec<String> =
            xlsx::stream_from_bytes(data, ext, mode, 1, 3, 1, true, Vec::new(), true, 2000)
                .unwrap()
                .map(|c| c.unwrap().content)
                .collect();
        assert_eq!(file, stream, "{mode} stream");
        let json: Vec<String> = xlsx::chunk_document(&doc, mode, 1, 3, 1)
            .unwrap()
            .into_iter()
            .map(|c| c.content)
            .collect();
        assert_eq!(file, json, "{mode} json");
    }
    assert_eq!(
        xlsx::to_markdown_from_bytes(data, ext).unwrap(),
        xlsx::markdown_from_document(&doc).unwrap()
    );
}

#[test]
fn merged_values_reach_their_rows_and_header_columns() {
    let data = xlsx_of(
        &[
            (1, &[("A", "Report")]),
            (2, &[("A", "Region"), ("B", "Q1"), ("D", "Note")]),
            (3, &[("A", "North"), ("B", "one"), ("C", "two")]),
            (4, &[("B", "three"), ("C", "four")]),
            (6, &[("B", "five")]),
            (8, &[("A", "Signed")]),
        ],
        &["A1:D1", "B2:C2", "A3:A6", "A8:D9"],
    );
    assert_eq!(
        chunks(&data, "xlsx", "row"),
        [
            "Report\nRegion: North | Q1: one | Q1: two | Note: ",
            "Region: North | Q1: three | Q1: four | Note: ",
            "Region: North | Q1: five | Q1:  | Note: ",
            "Region: Signed | Q1:  | Q1:  | Note: ",
        ]
    );
    let sheet = chunks(&data, "xlsx", "table").join("\n");
    assert!(
        sheet.contains("Region: North | Q1: three | Q1: four"),
        "{sheet}"
    );
    let markdown = xlsx::to_markdown_from_bytes(&data, "xlsx").unwrap();
    assert!(
        markdown.contains("Report\n\n| Region | Q1 | Q1 | Note |"),
        "{markdown}"
    );
    assert!(markdown.contains("| North | three | four |  |"));
    // Nothing else in the row: it stays empty.
    assert!(markdown.contains("|  |  |  |  |"));
    agrees_everywhere(&data, "xlsx");

    // The document holds the grid as the file does, and lists the merges.
    let doc = xlsx::to_document_from_bytes(&data, "xlsx").unwrap();
    assert_eq!(
        doc.annotations.sheets[0].merged_cells,
        ["A1:D1", "B2:C2", "A3:A6", "A8:D9"]
    );
    let json = serde_json::to_value(&doc.blocks[0]).unwrap();
    assert_eq!(json["rows"][1]["cells"][2]["text"], "");
    assert_eq!(json["rows"][3]["cells"][0]["text"], "");
}

#[test]
fn merges_beyond_the_grid_or_the_sheet_are_bounded() {
    let data = xlsx_of(
        &[(1, &[("A", "k"), ("B", "v")]), (2, &[("B", "w")])],
        // A million rows and every column; a reference past the sheet.
        &["A1:XFD1048576", "A1:ZZZZZZ99999999999"],
    );
    assert_eq!(chunks(&data, "xlsx", "row"), ["k: k | v: w"]);
    let doc = xlsx::to_document_from_bytes(&data, "xlsx").unwrap();
    assert_eq!(doc.annotations.sheets[0].merged_cells, ["A1:XFD1048576"]);
    agrees_everywhere(&data, "xlsx");
}

#[test]
fn a_second_table_fills_its_own_merged_header() {
    let data = xlsx_of(
        &[
            (1, &[("A", "a"), ("B", "b"), ("C", "c")]),
            (2, &[("A", "#1"), ("B", "#2"), ("C", "#3")]),
            (4, &[("A", "Name"), ("B", "Q1")]),
            (5, &[("A", "x"), ("B", "#7"), ("C", "#8")]),
        ],
        &["B4:C4"],
    );
    let all = chunks(&data, "xlsx", "table");
    assert_eq!(all[1..], ["Name: x | Q1: 7 | Q1: 8"], "{all:?}");
    agrees_everywhere(&data, "xlsx");
}

#[test]
fn ods_spans_are_merges() {
    let ns = "urn:oasis:names:tc:opendocument:xmlns";
    let cell = |t: &str, more: &str| {
        format!(
            r#"<table:table-cell office:value-type="string"{more}><text:p>{t}</text:p></table:table-cell>"#
        )
    };
    let covered = "<table:covered-table-cell/>";
    let row = |cells: String| format!("<table:table-row>{cells}</table:table-row>");
    let rows = [
        row(cell("Team", "") + &cell("Score", r#" table:number-columns-spanned="2""#) + covered),
        row(cell("Red", r#" table:number-rows-spanned="2""#) + &cell("1", "") + &cell("2", "")),
        // An empty repeated cell before the merge of the next columns.
        row(format!("{covered}{}{}", cell("3", ""), cell("4", ""))),
        // Two rows written once, each with its own merge.
        format!(
            r#"<table:table-row table:number-rows-repeated="2">{}{}{covered}</table:table-row>"#,
            cell("Blue", ""),
            cell("5", r#" table:number-columns-spanned="2""#)
        ),
    ]
    .concat();
    let data = zipped(&[
        (
            "mimetype",
            "application/vnd.oasis.opendocument.spreadsheet".into(),
        ),
        ("META-INF/manifest.xml", "<manifest:manifest/>".into()),
        (
            "content.xml",
            format!(
                r#"<office:document-content xmlns:office="{ns}:office:1.0" xmlns:table="{ns}:table:1.0" xmlns:text="{ns}:text:1.0"><office:body><office:spreadsheet><table:table table:name="S">{rows}</table:table></office:spreadsheet></office:body></office:document-content>"#
            ),
        ),
    ]);
    assert_eq!(
        chunks(&data, "ods", "row"),
        [
            "Team: Red | Score: 1 | Score: 2",
            "Team: Red | Score: 3 | Score: 4",
            "Team: Blue | Score: 5 | Score: ",
            "Team: Blue | Score: 5 | Score: "
        ]
    );
    let doc = xlsx::to_document_from_bytes(&data, "ods").unwrap();
    assert_eq!(
        doc.annotations.sheets[0].merged_cells,
        ["B1:C1", "A2:A3", "B4:C4", "B5:C5"]
    );
    agrees_everywhere(&data, "ods");
}

/// An `.xls` corpus workbook whose first column is merged down its groups.
#[test]
fn xls_merges_are_read() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../test_files/excel/poi_29982.xls"
    );
    let Ok(data) = std::fs::read(path) else {
        return;
    };
    let doc = xlsx::to_document_from_bytes(&data, "xls").unwrap();
    let merges: usize = doc
        .annotations
        .sheets
        .iter()
        .map(|s| s.merged_cells.len())
        .sum();
    assert_eq!(merges, 55);
    let markdown = xlsx::to_markdown_from_bytes(&data, "xls").unwrap();
    assert!(markdown.contains("| 2005 | R$ 12,6 M |  | Serviços |"));
}
