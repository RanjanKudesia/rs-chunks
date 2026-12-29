//! `Column N` and column indexes in metadata are the sheet's own columns, also
//! when the used range starts right of column A.

use std::io::Write;

use chunks_rs::get_chunks;
use zip::write::SimpleFileOptions;

/// A workbook of one sheet with `rows` as its `<sheetData>`.
fn xlsx(name: &str, rows: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("columns-{}-{name}.xlsx", std::process::id()));
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let mut put = |part: &str, xml: String| {
        zip.start_file(part, SimpleFileOptions::default()).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    };
    let rels = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    put(
        "_rels/.rels",
        format!(
            r#"<Relationships><Relationship Id="rId1" Type="{rels}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
        ),
    );
    put(
        "xl/workbook.xml",
        format!(
            r#"<workbook xmlns:r="{rels}"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#
        ),
    );
    put(
        "xl/_rels/workbook.xml.rels",
        format!(
            r#"<Relationships><Relationship Id="rId1" Type="{rels}/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
        ),
    );
    put(
        "xl/worksheets/sheet1.xml",
        format!("<worksheet><sheetData>{rows}</sheetData></worksheet>"),
    );
    zip.finish().unwrap();
    path
}

fn text(cell: &str, value: &str) -> String {
    format!(r#"<c r="{cell}" t="inlineStr"><is><t>{value}</t></is></c>"#)
}

#[test]
fn unnamed_columns_are_named_by_the_sheet() {
    // C is `team`, D has no header.
    let mut rows = format!("<row>{}{}</row>", text("C1", "team"), text("E1", "qty"));
    for r in 2..8 {
        rows += &format!(
            r#"<row>{}<c r="D{r}"><v>{r}</v></c><c r="E{r}"><v>1</v></c></row>"#,
            text(&format!("C{r}"), if r % 2 == 0 { "a" } else { "b" })
        );
    }
    let path = xlsx("offset", &rows);
    let path = path.to_str().unwrap();
    for mode in [
        "default",
        "table",
        "sheet",
        "semantic",
        "page_aware",
        "sliding_window",
    ] {
        let chunks = get_chunks(path, mode, 3, 1, 3, 15).unwrap();
        assert!(chunks[0].content.contains("Column 4: "), "{mode}");
        if mode == "semantic" {
            assert_eq!(chunks[0].metadata["category_column"], 2);
        }
    }
}

/// Markdown escapes what a reader would not show, and chunks are as written.
#[test]
fn markdown_keeps_a_tag_in_a_cell() {
    let data = b"name,note\n<b>x</b>,a < b \\| c <ann@example.com>\n";
    let md = chunks_rs::dispatch::get_markdown_from_bytes(data, "f.csv").unwrap();
    assert!(
        md.contains(r"| \<b>x\</b> | a < b \\\| c <ann@example.com> |"),
        "{md}"
    );
    let read = chunks_rs::dispatch::get_chunks_from_bytes(data, "f.csv", "default", 3, 1, 3, 5);
    assert!(read.unwrap()[0].content.contains("name: <b>x</b>"));
}

/// A workbook with `rows` and `area` as the sheet's print area.
fn with_print_area(name: &str, rows: &str, area: &str) -> std::path::PathBuf {
    let path = xlsx(name, rows);
    let mut old = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let new = path.with_extension("area.xlsx");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&new).unwrap());
    for i in 0..old.len() {
        let mut part = old.by_index(i).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut part, &mut xml).unwrap();
        let names = format!(
            r#"<definedNames><definedName name="_xlnm.Print_Area" localSheetId="0">{area}</definedName></definedNames></workbook>"#
        );
        let part = part.name().unwrap().into_owned();
        zip.start_file(part, SimpleFileOptions::default()).unwrap();
        zip.write_all(xml.replace("</workbook>", &names).as_bytes())
            .unwrap();
    }
    zip.finish().unwrap();
    new
}

/// What `page_aware` shows of C3:E6 under `area`, as (sheet row, content),
/// the same from the file, the stream and the structured document.
fn page(name: &str, area: &str) -> (Vec<serde_json::Value>, String) {
    let mut rows = String::new();
    for r in 3..7 {
        rows += &format!(r#"<row r="{r}">"#);
        for c in ["C", "D", "E"] {
            rows += &text(&format!("{c}{r}"), &format!("{c}{r}"));
        }
        rows += "</row>";
    }
    let path = with_print_area(name, &rows, area);
    let path = path.to_str().unwrap();
    let chunks = get_chunks(path, "page_aware", 3, 1, 3, 15).unwrap();
    let streamed: Vec<_> =
        chunks_rs::formats::xlsx::stream(path, "page_aware", 3, 3, 1, true, vec![], true, 2000)
            .unwrap()
            .map(|c| c.unwrap().content)
            .collect();
    let json = chunks_rs::get_json(path).unwrap();
    let from_json = chunks_rs::chunk_document(&json, "page_aware", 3, 1, 3, 15).unwrap();
    let contents: Vec<_> = chunks.iter().map(|c| c.content.clone()).collect();
    assert_eq!(streamed, contents, "{area}");
    assert_eq!(from_json.len(), chunks.len(), "{area}");
    for (a, b) in from_json.iter().zip(&chunks) {
        assert_eq!(
            (&a.content, &a.metadata),
            (&b.content, &b.metadata),
            "{area}"
        );
    }
    let metadata = chunks.iter().map(|c| c.metadata.clone()).collect();
    (metadata, contents.join("\n"))
}

#[test]
fn a_print_area_past_the_data_gives_the_data_inside_it() {
    let at = |m: &serde_json::Value| {
        ["start_row", "start_col", "end_row", "end_col"].map(|k| m[k].as_u64().unwrap())
    };
    for (name, area, shown) in [
        ("bottom", "S!$C$3:$E$100", [2, 2, 5, 4]),
        ("above", "S!$C$1:$E$6", [2, 2, 5, 4]),
        ("around", "S!$A$1:$Z$100", [2, 2, 5, 4]),
        ("columns", "S!$C:$E", [2, 2, 5, 4]),
        ("rows", "S!$1:$6", [2, 2, 5, 4]),
        ("far", "S!$A$3:$XFD$6", [2, 2, 5, 4]),
    ] {
        let (metadata, content) = page(name, area);
        assert_eq!(metadata.len(), 1, "{area}");
        assert_eq!(metadata[0]["has_print_area"], true, "{area}");
        assert_eq!(at(&metadata[0]), shown, "{area}");
        // Row 3 is the header, so rows 4 to 6 are the data, named by it.
        assert!(content.starts_with("C3: C4 | D3: D4 | E3: E4"), "{content}");
        assert!(content.ends_with("C3: C6 | D3: D6 | E3: E6"), "{content}");
    }
    // Two areas, one holding nothing: the other is still the print area.
    let (metadata, content) = page("two", "S!$H$1:$J$9,S!$C$3:$D$100");
    assert_eq!(metadata.len(), 1);
    assert_eq!(at(&metadata[0]), [2, 2, 5, 3]);
    assert!(!content.contains("E4"), "{content}");
}

#[test]
fn a_print_area_with_no_data_leaves_the_sheet_whole() {
    for (name, area) in [("beside", "S!$H$1:$J$9"), ("below", "S!$C$50:$E$60")] {
        let (metadata, content) = page(name, area);
        assert_eq!(metadata[0]["has_print_area"], false, "{area}");
        assert!(content.contains("C6"), "{area}: {content}");
    }
}

#[test]
fn one_print_area_repeated_many_times_is_not_written_out_each_time() {
    let many = |n: usize| vec!["S!$C$3:$E$6"; n].join(",");
    assert_eq!(page("eight", &many(8)).0.len(), 8);
    let (metadata, content) = page("thousands", &many(3000));
    assert_eq!(metadata.len(), 1);
    assert_eq!(metadata[0]["has_print_area"], false);
    assert!(content.contains("E6"), "{content}");
}
