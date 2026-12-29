//! ODF table cells are positions, and a nested table belongs in its parent.
//!
//! Two defects at one site:
//!
//! * An empty cell is written `<table:table-cell/>` — an `Empty` event, not
//!   `Start`+`End` — so it never reached the cell handling and no cell was
//!   pushed. Every later cell in the row shifted left into the wrong column.
//!   Measured on `odftoolkit_Presentation2.odp`: a declared 3-column table
//!   rendered as one column.
//! * A nested `table:table` **overwrote** the outer one, so the outer table's
//!   completed rows were dropped, the inner table was emitted outside its
//!   parent cell, and every remaining outer cell leaked into body text.

use std::path::{Path, PathBuf};

fn fixture(rel: &str) -> PathBuf {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("CARGO_MANIFEST_DIR has a parent")
        .join("test_files")
        .join(rel);
    assert!(p.is_file(), "required fixture missing: {}", p.display());
    p
}

/// The declared column count must survive an empty leading cell.
#[test]
fn an_empty_cell_holds_its_column() {
    let p = fixture("odp/odftoolkit_Presentation2.odp");
    let md = chunks_rs::formats::odf::to_markdown(p.to_str().unwrap()).expect("must parse");

    let table_rows: Vec<&str> = md
        .lines()
        .filter(|l| l.trim_start().starts_with('|'))
        .collect();
    assert!(!table_rows.is_empty(), "no table rendered at all: {md:?}");

    for row in &table_rows {
        let cols = row.split('|').count();
        assert_eq!(
            cols, 5,
            "row has {} fields, expected 5 (3 columns plus the outer pipes): {row:?}",
            cols
        );
    }
    assert!(
        table_rows.iter().any(|r| r.starts_with("|  | ddd")),
        "the second row's value is not in column 2: {table_rows:?}"
    );
}

/// A nested table is flattened into the parent cell; the outer table survives.
#[test]
fn a_nested_table_does_not_replace_its_parent() {
    let content = r#"<?xml version="1.0"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
 <office:body><office:text>
  <table:table>
   <table:table-row>
    <table:table-cell><text:p>outer-a</text:p>
      <table:table>
       <table:table-row><table:table-cell><text:p>inner-1</text:p></table:table-cell>
        <table:table-cell><text:p>inner-2</text:p></table:table-cell></table:table-row>
      </table:table>
    </table:table-cell>
    <table:table-cell><text:p>outer-b</text:p></table:table-cell>
   </table:table-row>
   <table:table-row>
    <table:table-cell><text:p>outer-c</text:p></table:table-cell>
    <table:table-cell><text:p>outer-d</text:p></table:table-cell>
   </table:table-row>
  </table:table>
 </office:text></office:body>
</office:document-content>"#;

    let odt = build_odt(content);
    let md = chunks_rs::formats::odf::to_markdown_from_bytes(&odt, "nested.odt")
        .expect("nested table must parse");

    for needle in [
        "outer-a", "outer-b", "outer-c", "outer-d", "inner-1", "inner-2",
    ] {
        assert!(md.contains(needle), "lost {needle}: {md:?}");
    }
    // The inner table must be inside the parent cell, not a block of its own.
    assert!(
        md.lines().filter(|l| l.contains("---")).count() == 1,
        "the nested table was emitted as its own table: {md:?}"
    );
}

/// Minimal ODT zip carrying just the mimetype and content.xml.
fn build_odt(content_xml: &str) -> Vec<u8> {
    use std::io::Write;
    let mut buf = Vec::new();
    {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/vnd.oasis.opendocument.text")
            .unwrap();
        zip.start_file("content.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(content_xml.as_bytes()).unwrap();
        zip.finish().unwrap();
    }
    buf
}

#[test]
fn a_note_is_marked_in_the_text_and_defined_at_the_end() {
    let note = |class: &str, text: &str| {
        format!(
            "<text:note text:note-class=\"{class}\"><text:note-citation>9</text:note-citation>\
             <text:note-body><text:p>{text}</text:p></text:note-body></text:note>"
        )
    };
    let data = build_odt(&format!(
        "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\"><office:body><office:text>\
         <text:p>Body word{} and{} more.</text:p></office:text></office:body></office:document-content>",
        note("footnote", "Foot one."),
        note("endnote", "End one."),
    ));
    assert_eq!(
        chunks_rs::get_markdown_from_bytes(&data, "a.odt").unwrap(),
        "Body word[^1] and[^e1] more.\n\n[^1]: Foot one.\n\n[^e1]: End one."
    );
}

/// Deleted text, its author and date are in `annotations.revisions` only.
#[test]
fn tracked_changes_are_annotations_only() {
    let odt = build_odt(
        r#"<office:document-content xmlns:office="o" xmlns:text="t" xmlns:dc="d"><office:body><office:text>
<text:tracked-changes>
<text:changed-region text:id="ct1"><text:deletion><office:change-info><dc:creator>Q</dc:creator><dc:date>2026-01-01T00:00:00</dc:date></office:change-info><text:p>DELETEDWORDS were removed.</text:p></text:deletion></text:changed-region>
<text:changed-region text:id="ct2"><text:insertion><office:change-info><dc:creator>R</dc:creator></office:change-info></text:insertion></text:changed-region>
</text:tracked-changes>
<text:p>First <text:change text:change-id="ct1"/>paragraph.</text:p>
<text:p>Second <text:change-start text:change-id="ct2"/>added &amp; kept<text:change-end text:change-id="ct2"/>.</text:p>
</office:text></office:body></office:document-content>"#,
    );
    let md = chunks_rs::get_markdown_from_bytes(&odt, "a.odt").unwrap();
    assert_eq!(md, "First paragraph.\n\nSecond added & kept.");
    let json = chunks_rs::get_json_from_bytes(&odt, "a.odt").unwrap();
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), md);
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let ids: Vec<_> = doc["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["id"].clone())
        .collect();
    assert_eq!(
        doc["annotations"]["revisions"],
        serde_json::json!([
            {"kind": "deleted", "author": "Q", "date": "2026-01-01T00:00:00", "text": "DELETEDWORDS were removed.", "block": ids[0]},
            {"kind": "inserted", "author": "R", "text": "added & kept", "block": ids[1]},
        ])
    );
}

/// A repeated cell is copied only so far.
#[test]
fn repeated_columns_are_bounded() {
    let row = format!(
        "<table:table-row><table:table-cell table:number-columns-repeated=\"16384\"><text:p>{}</text:p></table:table-cell></table:table-row>",
        "word ".repeat(2_000)
    );
    let empties = "<table:table-row><table:table-cell table:number-columns-repeated=\"16000\"/><table:table-cell><text:p>x</text:p></table:table-cell></table:table-row>";
    let odt = build_odt(&format!(
        r#"<office:document-content xmlns:office="o" xmlns:text="t" xmlns:table="a"><office:body><office:text><table:table>{}{}</table:table></office:text></office:body></office:document-content>"#,
        row.repeat(4),
        empties.repeat(20_000)
    ));
    let md = chunks_rs::get_markdown_from_bytes(&odt, "a.odt").unwrap();
    assert!(md.len() < 40 << 20, "{}", md.len());
}

/// An image's alt text is what its author wrote, never the frame's name.
#[test]
fn a_frame_name_is_not_alt_text() {
    let frame = |inside: &str| {
        format!(
            r#"<text:p><draw:frame draw:name="Image1"><draw:image xlink:href="Pictures/a.png"><text:p/></draw:image>{inside}</draw:frame></text:p>"#
        )
    };
    let odt = build_odt(&format!(
        r#"<office:document-content xmlns:office="o" xmlns:text="t" xmlns:draw="d" xmlns:xlink="x" xmlns:svg="s"><office:body><office:text>{}{}</office:text></office:body></office:document-content>"#,
        frame(""),
        frame("<svg:desc>A red door</svg:desc>"),
    ));
    let md = chunks_rs::get_markdown_from_bytes(&odt, "a.odt").unwrap();
    assert_eq!(md, "![](a.png)\n\n![A red door](a.png)");
}

/// Repeated rows are written out, merged cells repeated where they reach, and
/// the JSON says what is merged.
#[test]
fn repeated_rows_and_merged_cells() {
    let cell = |t: &str| format!("<table:table-cell><text:p>{t}</text:p></table:table-cell>");
    let spanned = |t: &str, at: &str| {
        format!("<table:table-cell {at}><text:p>{t}</text:p></table:table-cell>")
    };
    let covered = "<table:covered-table-cell/>";
    let row = |c: String| format!("<table:table-row>{c}</table:table-row>");
    let empty = "<table:table-row table:number-rows-repeated=\"5\"><table:table-cell table:number-columns-repeated=\"3\"/></table:table-row>";
    let odt = build_odt(&format!(
        "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" xmlns:table=\"a\"><office:body><office:text><table:table>{}{}<table:table-row table:number-rows-repeated=\"2\">{}{covered}{}</table:table-row>{empty}</table:table></office:text></office:body></office:document-content>",
        row(spanned("Head", "table:number-columns-spanned=\"2\"") + covered + &cell("C")),
        row(spanned("Down", "table:number-rows-spanned=\"3\"") + &cell("b") + &cell("c")),
        covered,
        cell("z"),
    ));
    let md = chunks_rs::get_markdown_from_bytes(&odt, "a.odt").unwrap();
    assert_eq!(
        md,
        "| Head | Head | C |\n| --- | --- | --- |\n| Down | b | c |\n| Down |  | z |\n\
         | Down |  | z |\n|  |  |  |"
    );
    let json = chunks_rs::get_json_from_bytes(&odt, "a.odt").unwrap();
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), md);
    let mut doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let rows = &doc["blocks"][0]["rows"];
    assert_eq!(rows[0]["cells"][0]["colspan"], 2);
    assert_eq!(rows[0]["cells"].as_array().unwrap().len(), 2);
    assert_eq!(rows[1]["cells"][0]["rowspan"], 3);
    assert_eq!(rows[2]["cells"].as_array().unwrap().len(), 2);
    // Rendered from its fields, the table reads the same.
    doc["blocks"][0].as_object_mut().unwrap().remove("source");
    assert_eq!(
        chunks_rs::render_markdown(&doc.to_string())
            .unwrap()
            .trim_end(),
        md
    );
}
