//! A header row can only be at the top; rows above a "header" are data.
//!
//! `detect_header_row` scanned the whole sheet for the first header-shaped
//! row, and every caller drops the rows above it. `poi_46535.xlsx` sheet
//! `Others` holds 331 rows of `#REF!` error cells with an all-string row at
//! 332: the engine emitted **2 chunks for 331 rows**, `skipped_sheets: []` —
//! the worst silent loss the format review found, and structurally invisible
//! to the golden snapshot (a shrunken sheet just hashes to a stable wrong
//! value). The first non-empty row now decides.

use chunks_rs::formats::xlsx;

#[test]
fn rows_above_a_deep_header_shaped_row_are_not_deleted() {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("test_files/excel/poi_46535.xlsx");
    assert!(p.is_file(), "required fixture missing: {}", p.display());
    let chunks = xlsx::chunk(
        p.to_str().unwrap(),
        "row",
        1,
        1,
        0,
        true,
        Vec::new(),
        false,
        1200,
    )
    .expect("must parse");
    let others = chunks
        .iter()
        .filter(|c| c.metadata["sheet_name"] == "Others")
        .count();
    assert!(
        others >= 300,
        "sheet `Others` has 331 rows; engine emitted {others}"
    );
    // The healthy sheets must be untouched by the heuristic change.
    let codelists = chunks
        .iter()
        .filter(|c| c.metadata["sheet_name"] == "CodeLists")
        .count();
    assert!(
        (2430..=2439).contains(&codelists),
        "CodeLists regressed: {codelists}"
    );
}

/// A minimal `.xlsx`: one `(sheet name, extra <sheet> attributes, sheet XML
/// body)` per sheet.
fn workbook(sheets: &[(&str, &str, String)]) -> Vec<u8> {
    use std::io::Write;
    const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut part = |name: &str, body: String| {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    };
    let (mut list, mut rels) = (String::new(), String::new());
    for (i, (name, attrs, body)) in sheets.iter().enumerate() {
        let n = i + 1;
        list += &format!(r#"<sheet name="{name}" sheetId="{n}" r:id="rId{n}" {attrs}/>"#);
        rels += &format!(
            r#"<Relationship Id="rId{n}" Type="{R}/worksheet" Target="worksheets/sheet{n}.xml"/>"#
        );
        part(
            &format!("xl/worksheets/sheet{n}.xml"),
            format!(r#"<worksheet xmlns="{NS}">{body}</worksheet>"#),
        );
    }
    part(
        "_rels/.rels",
        format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{R}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
        ),
    );
    part(
        "xl/workbook.xml",
        format!(r#"<workbook xmlns="{NS}" xmlns:r="{R}"><sheets>{list}</sheets></workbook>"#),
    );
    part(
        "xl/_rels/workbook.xml.rels",
        format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#
        ),
    );
    zip.finish().unwrap().into_inner()
}

/// `<row>` XML: numbers as numbers, everything else as inline strings.
fn row(n: usize, attrs: &str, cells: &[&str]) -> String {
    let cells: String = cells
        .iter()
        .enumerate()
        .map(|(c, v)| {
            let r = format!("{}{n}", (b'A' + c as u8) as char);
            if v.parse::<f64>().is_ok() {
                format!(r#"<c r="{r}"><v>{v}</v></c>"#)
            } else {
                format!(r#"<c r="{r}" t="inlineStr"><is><t>{v}</t></is></c>"#)
            }
        })
        .collect();
    format!(r#"<row r="{n}" {attrs}>{cells}</row>"#)
}

const MODES: [&str; 6] = [
    "row",
    "table",
    "sheet",
    "semantic",
    "page_aware",
    "sliding_window",
];

fn chunks_of(data: &[u8], mode: &str) -> Vec<chunks_rs::chunk::Chunk> {
    xlsx::chunk_from_bytes(data, "xlsx", mode, 1, 3, 1, true, Vec::new(), true, 2000).unwrap()
}

#[test]
fn a_title_above_the_table_is_not_its_header() {
    let body = [
        row(1, "", &["Pump test 2026"]),
        row(3, "", &["Pressure", "Flow"]),
        row(4, "", &["4.1", "12"]),
        row(5, "", &["4.3", "13"]),
    ]
    .concat();
    let data = workbook(&[("S", "", format!("<sheetData>{body}</sheetData>"))]);
    for mode in MODES {
        let chunks = chunks_of(&data, mode);
        let first = &chunks[0].content;
        assert!(
            first.starts_with("Pump test 2026\nPressure: 4.1 | Flow: 12"),
            "{mode}: {first:?}"
        );
        assert_eq!(chunks[0].metadata["header_row"][0], "Pressure", "{mode}");
        let titles = chunks.iter().filter(|c| c.content.contains("Pump")).count();
        assert_eq!(titles, 1, "{mode}");
    }
    let path = std::env::temp_dir().join(format!("title-{}.xlsx", std::process::id()));
    std::fs::write(&path, &data).unwrap();
    for mode in ["row", "sliding_window"] {
        let streamed: Vec<String> = xlsx::stream(
            path.to_str().unwrap(),
            mode,
            1,
            3,
            1,
            true,
            Vec::new(),
            true,
            2000,
        )
        .unwrap()
        .map(|c| c.unwrap().content)
        .collect();
        let batch: Vec<String> = chunks_of(&data, mode)
            .into_iter()
            .map(|c| c.content)
            .collect();
        assert_eq!(streamed, batch, "{mode}");
    }
    std::fs::remove_file(path).ok();
    let md = xlsx::to_markdown_from_bytes(&data, "xlsx").unwrap();
    assert!(
        md.starts_with("## S\n\nPump test 2026\n\n| Pressure | Flow |\n| --- | --- |"),
        "{md}"
    );
}

#[test]
fn a_one_column_sheet_keeps_its_first_row_as_the_header() {
    let body = [row(1, "", &["Name"]), row(2, "", &["Ada"])].concat();
    let data = workbook(&[("S", "", format!("<sheetData>{body}</sheetData>"))]);
    assert_eq!(chunks_of(&data, "row")[0].content, "Name: Ada");
}

#[test]
fn hidden_sheets_rows_and_columns_are_marked() {
    let body = [
        row(1, "", &["Item", "Cost", "Note"]),
        row(2, "", &["a", "1", "x"]),
        row(3, r#"hidden="1""#, &["b", "2", "hidden"]),
    ]
    .concat();
    let cols = r#"<cols><col min="2" max="2" hidden="1"/></cols>"#;
    let data = workbook(&[
        ("Shown", "", format!("{cols}<sheetData>{body}</sheetData>")),
        (
            "Secret",
            r#"state="veryHidden""#,
            format!("<sheetData>{}</sheetData>", row(1, "", &["k", "v"])),
        ),
    ]);
    let doc = xlsx::to_document_from_bytes(&data, "xlsx").unwrap();
    let sheets = &doc.annotations.sheets;
    assert_eq!(sheets[0].hidden, None);
    assert_eq!(sheets[0].hidden_rows, ["3"]);
    assert_eq!(sheets[0].hidden_columns, ["B"]);
    assert_eq!(sheets[1].hidden.as_deref(), Some("very_hidden"));
    for mode in MODES {
        let chunks = chunks_of(&data, mode);
        // Everything is still returned.
        assert!(
            chunks.iter().any(|c| c.content.contains("Cost: 2")),
            "{mode}"
        );
        for c in &chunks {
            let m = &c.metadata;
            if m["sheet_name"] == "Secret" {
                assert_eq!(m["sheet_hidden"], true, "{mode}");
                continue;
            }
            assert!(m.get("sheet_hidden").is_none(), "{mode}");
            assert_eq!(m["hidden_columns"], serde_json::json!(["B"]), "{mode}");
            let shows_row_3 = c.content.contains("Cost: 2");
            assert_eq!(m.get("hidden_rows").is_some(), shows_row_3, "{mode}");
        }
        let from_json = xlsx::chunk_document(&doc, mode, 1, 3, 1).unwrap();
        let from_file =
            xlsx::chunk_from_bytes(&data, "xlsx", mode, 1, 3, 1, true, Vec::new(), true, 2000)
                .unwrap();
        for (a, b) in from_json.iter().zip(&from_file) {
            assert_eq!(a.metadata, b.metadata, "{mode}");
        }
    }
    let path = std::env::temp_dir().join(format!("hidden-{}.xlsx", std::process::id()));
    std::fs::write(&path, &data).unwrap();
    for mode in ["row", "sliding_window"] {
        let streamed: Vec<String> = xlsx::stream(
            path.to_str().unwrap(),
            mode,
            1,
            3,
            1,
            true,
            Vec::new(),
            true,
            2000,
        )
        .unwrap()
        .map(|c| c.unwrap().metadata.to_string())
        .collect();
        let batch: Vec<String> = chunks_of(&data, mode)
            .into_iter()
            .map(|c| c.metadata.to_string())
            .collect();
        assert_eq!(streamed, batch, "{mode}");
    }
    std::fs::remove_file(path).ok();
}

#[test]
fn a_table_region_with_no_header_keeps_its_first_row() {
    let body = [row(1, "", &["1", "2"]), row(2, "", &["3", "4"])].concat();
    let data = workbook(&[("S", "", format!("<sheetData>{body}</sheetData>"))]);
    let text = chunks_of(&data, "table")[0].content.clone();
    assert_eq!(text, "Column 1: 1 | Column 2: 2\nColumn 1: 3 | Column 2: 4");
}

#[test]
fn an_ods_marks_its_hidden_sheet_rows_and_columns() {
    use std::io::Write;
    let cell = |v: &str| {
        format!(
            r#"<table:table-cell office:value-type="string"><text:p>{v}</text:p></table:table-cell>"#
        )
    };
    let row = |attrs: &str, a: &str, b: &str| {
        format!(
            "<table:table-row {attrs}>{}{}</table:table-row>",
            cell(a),
            cell(b)
        )
    };
    let content = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"><office:automatic-styles><style:style style:name="off" style:family="table"><style:table-properties table:display="false"/></style:style></office:automatic-styles><office:body><office:spreadsheet><table:table table:name="S" table:style-name="off"><table:table-column/><table:table-column table:visibility="collapse"/>{}{}{}</table:table></office:spreadsheet></office:body></office:document-content>"#,
        row("", "Item", "Cost"),
        row("", "a", "1"),
        row(r#"table:visibility="filter""#, "b", "2"),
    );
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in [
        ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
        ("content.xml", content.as_str()),
        (
            "META-INF/manifest.xml",
            r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#,
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    let data = zip.finish().unwrap().into_inner();
    let doc = xlsx::to_document_from_bytes(&data, "ods").unwrap();
    let sheet = &doc.annotations.sheets[0];
    assert_eq!(sheet.hidden.as_deref(), Some("hidden"));
    assert_eq!(sheet.hidden_rows, ["3"]);
    assert_eq!(sheet.hidden_columns, ["B"]);
}
