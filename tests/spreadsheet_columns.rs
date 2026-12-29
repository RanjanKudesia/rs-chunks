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
