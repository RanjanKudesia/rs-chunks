//! The first row of a two-column form is data in every mode, not a header.

use chunks_rs::formats::{csv, xlsx};

const FORM: &str = "Name,Ann\nBorn,1990-01-01\nPaid,25\n";
const TABLE: &str = "Field,Value\nBorn,1990-01-01\nPaid,25\n";
const MODES: [&str; 7] = [
    "default",
    "row",
    "semantic",
    "sliding_window",
    "page_aware",
    "sheet",
    "table",
];

/// A one-sheet workbook of inline strings from the lines of `csv`.
fn workbook(csv: &str) -> Vec<u8> {
    let rows: String = csv
        .lines()
        .map(|line| {
            let cells: String = line
                .split(',')
                .map(|v| format!("<c t=\"inlineStr\"><is><t>{v}</t></is></c>"))
                .collect();
            format!("<row>{cells}</row>")
        })
        .collect();
    let parts = [
        (
            "xl/workbook.xml",
            "<workbook xmlns:r=\"r\"><sheets><sheet name=\"S\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>".to_string(),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            "<Relationships><Relationship Id=\"rId1\" Type=\"worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>".to_string(),
        ),
        (
            "xl/worksheets/sheet1.xml",
            format!("<worksheet><sheetData>{rows}</sheetData></worksheet>"),
        ),
    ];
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in parts {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut zip, body.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Every chunk's text in `mode`, then the Markdown.
fn outputs(data: &[u8], ext: &str, mode: &str) -> [String; 2] {
    let (chunks, markdown) = if ext == "csv" {
        (
            csv::chunk_from_bytes(data, mode, 5, 3, 1, true, None, "utf-8", true),
            csv::to_markdown_from_bytes(data, None, "utf-8"),
        )
    } else {
        (
            xlsx::chunk_from_bytes(data, "f.xlsx", mode, 5, 1, 0, true, Vec::new(), false, 1200),
            xlsx::to_markdown_from_bytes(data, "xlsx"),
        )
    };
    let text: Vec<String> = chunks.unwrap().into_iter().map(|c| c.content).collect();
    [text.join("\n"), markdown.unwrap()]
}

#[test]
fn a_form_keeps_its_first_row_as_data() {
    for (data, ext) in [(FORM.into(), "csv"), (workbook(FORM), "xlsx")] {
        let modes: &[&str] = if ext == "csv" {
            &["row", "default", "sliding_window", "page_aware"]
        } else {
            &MODES
        };
        for mode in modes {
            let [text, markdown] = outputs(&data, ext, mode);
            assert!(text.contains("Ann"), "{ext} {mode}: {text}");
            assert!(!text.contains("Name: Born"), "{ext} {mode}: {text}");
            assert!(!text.contains("Ann: "), "{ext} {mode}: {text}");
            assert!(markdown.contains("| Name | Ann |"), "{ext}: {markdown}");
        }
    }
}

#[test]
fn a_named_heading_row_stays_the_header() {
    for (data, ext) in [(TABLE.into(), "csv"), (workbook(TABLE), "xlsx")] {
        let [text, _] = outputs(&data, ext, "default");
        assert!(text.contains("Value: 25"), "{ext}: {text}");
    }
}
