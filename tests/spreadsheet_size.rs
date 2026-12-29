//! A few cells far apart must not cost the memory of the grid between them.

use std::io::{Cursor, Read, Write};
use std::time::Instant;

use zip::write::SimpleFileOptions;

fn zipped(parts: &[(&str, String)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in parts {
        z.start_file(*name, SimpleFileOptions::default()).unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

fn xlsx(sheets: &[String], strings: &str) -> Vec<u8> {
    let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let pkg = "http://schemas.openxmlformats.org/package/2006";
    let numbered = |f: &dyn Fn(usize) -> String| (1..=sheets.len()).map(f).collect::<String>();
    let mut parts = vec![
        (
            "[Content_Types].xml",
            format!(
                r#"<Types xmlns="{pkg}/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#
            ),
        ),
        (
            "_rels/.rels",
            format!(
                r#"<Relationships xmlns="{pkg}/relationships"><Relationship Id="r" Type="{rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/workbook.xml",
            format!(
                r#"<workbook xmlns="{main}" xmlns:r="{rel}"><sheets>{}</sheets></workbook>"#,
                numbered(&|i| format!(r#"<sheet name="S{i}" sheetId="{i}" r:id="r{i}"/>"#))
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            format!(
                r#"<Relationships xmlns="{pkg}/relationships">{}<Relationship Id="s" Type="{rel}/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#,
                numbered(&|i| format!(
                    r#"<Relationship Id="r{i}" Type="{rel}/worksheet" Target="worksheets/sheet{i}.xml"/>"#
                ))
            ),
        ),
        (
            "xl/sharedStrings.xml",
            format!(r#"<sst xmlns="{main}"><si><t>{strings}</t></si></sst>"#),
        ),
    ];
    let names: Vec<String> = (1..=sheets.len())
        .map(|i| format!("xl/worksheets/sheet{i}.xml"))
        .collect();
    for (name, rows) in names.iter().zip(sheets) {
        parts.push((
            name,
            format!(r#"<worksheet xmlns="{main}"><sheetData>{rows}</sheetData></worksheet>"#),
        ));
    }
    zipped(&parts)
}

/// `A1` and one far cell.
fn corners(col: &str, row: usize) -> String {
    format!(
        r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="{row}"><c r="{col}{row}"><v>2</v></c></row>"#
    )
}

fn ods(tables: &str) -> Vec<u8> {
    let ns = "urn:oasis:names:tc:opendocument:xmlns";
    zipped(&[
        (
            "mimetype",
            "application/vnd.oasis.opendocument.spreadsheet".into(),
        ),
        (
            "META-INF/manifest.xml",
            format!(r#"<manifest:manifest xmlns:manifest="{ns}:manifest:1.0"/>"#),
        ),
        (
            "content.xml",
            format!(
                r#"<office:document-content xmlns:office="{ns}:office:1.0" xmlns:table="{ns}:table:1.0" xmlns:text="{ns}:text:1.0"><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"#
            ),
        ),
    ])
}

const ODS_CELL: &str =
    r#"<table:table-cell office:value-type="string"><text:p>x</text:p></table:table-cell>"#;

fn ods_table(name: usize, empty_rows: usize, empty_cols: usize) -> String {
    format!(
        r#"<table:table table:name="S{name}"><table:table-row>{ODS_CELL}</table:table-row><table:table-row table:number-rows-repeated="{empty_rows}"><table:table-cell/></table:table-row><table:table-row><table:table-cell table:number-columns-repeated="{empty_cols}"/>{ODS_CELL}</table:table-row></table:table>"#
    )
}

/// An `.xls` whose every sheet fills its first and last cell.
fn xls(sheets: usize) -> Vec<u8> {
    let record = |typ: u16, data: &[u8]| {
        let mut r = typ.to_le_bytes().to_vec();
        r.extend((data.len() as u16).to_le_bytes());
        r.extend(data);
        r
    };
    let bof = |kind: u8| record(0x0809, &[0, 6, kind, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let number = |row: u16, col: u16| {
        let mut d = [row.to_le_bytes(), col.to_le_bytes(), [0, 0]].concat();
        d.extend(1.0f64.to_le_bytes());
        record(0x0203, &d)
    };
    let sheet = [
        bof(0x10),
        number(0, 0),
        number(u16::MAX, 255),
        record(0x0A, &[]),
    ]
    .concat();
    let entry = |at: usize, i: usize| {
        let mut d = (at as u32).to_le_bytes().to_vec();
        d.extend([0, 0, 2, 0, b'S', b'1' + i as u8]);
        record(0x85, &d)
    };
    let globals = bof(5).len() + sheets * entry(0, 0).len() + 4;
    let mut stream = bof(5);
    for i in 0..sheets {
        stream.extend(entry(globals + i * sheet.len(), i));
    }
    stream.extend(record(0x0A, &[]));
    stream.extend(sheet.repeat(sheets));
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    file.create_stream("/Workbook")
        .unwrap()
        .write_all(&stream)
        .unwrap();
    file.into_inner().into_inner()
}

fn chunks(data: &[u8], ext: &str) -> chunks_rs::error::Result<Vec<chunks_rs::chunk::Chunk>> {
    chunks_rs::dispatch::get_chunks_from_bytes(data, &format!("f.{ext}"), "default", 3, 1, 3, 5)
}

/// The error, which must come at once: filling the grids takes many seconds.
fn refused(data: &[u8], ext: &str) -> String {
    let start = Instant::now();
    let err = chunks(data, ext)
        .expect_err("too large to read")
        .to_string();
    assert!(
        start.elapsed().as_secs() < 20,
        "{ext} took {:?}",
        start.elapsed()
    );
    err
}

#[test]
fn far_apart_cells_are_refused() {
    let far = xlsx(&[corners("XFD", 1_048_576)], "");
    assert!(refused(&far, "xlsx").contains("too large"));
    assert!(refused(&ods(&ods_table(1, 1_048_000, 16_300)), "ods").contains("too large"));
    assert!(refused(&xls(4), "xls").contains("limit exceeded"));
}

#[test]
fn the_limit_is_for_all_the_sheets_together() {
    // Each is 40 million cells: one is allowed.
    let one = corners("AN", 1_000_000);
    let read = chunks(&xlsx(&[one.clone(), one], ""), "xlsx").unwrap();
    assert_eq!(read[0].metadata["sheet_name"], "S1");
    assert_eq!(
        read[0].metadata["skipped_sheets"],
        serde_json::json!(["S2"])
    );
    let two = [ods_table(1, 1_000_000, 39), ods_table(2, 1_000_000, 39)].concat();
    assert!(refused(&ods(&two), "ods").contains("too large"));
}

#[test]
fn a_long_string_in_many_cells_counts_every_time() {
    let text = "x".repeat(1_000_000);
    let row = (1..=5_000)
        .map(|r| format!(r#"<row r="{r}"><c r="A{r}" t="s"><v>0</v></c></row>"#))
        .collect::<String>();
    assert!(refused(&xlsx(&[row], &text), "xlsx").contains("the cells' text"));
    let cell = format!(
        r#"<table:table table:name="S"><table:table-row table:number-rows-repeated="5000"><table:table-cell office:value-type="string"><text:p>{text}</text:p></table:table-cell></table:table-row></table:table>"#
    );
    assert!(refused(&ods(&cell), "ods").contains("the cells' text"));
}

#[test]
fn ordinary_gaps_are_read() {
    let ok = |data: &[u8], ext: &str| chunks(data, ext).unwrap();
    assert!(!ok(&xlsx(&[corners("H", 200_000)], ""), "xlsx").is_empty());
    assert!(!ok(&ods(&ods_table(1, 200_000, 7)), "ods").is_empty());
    // Formatting down to the last row and column is not content.
    let styled = format!(
        r#"<table:table table:name="S"><table:table-row>{ODS_CELL}<table:table-cell table:number-columns-repeated="16383"/></table:table-row><table:table-row table:number-rows-repeated="1048575"><table:table-cell table:number-columns-repeated="16384"/></table:table-row></table:table>"#
    );
    assert!(!ok(&ods(&styled), "ods").is_empty());
}

/// One damaged byte made a sheet of four rows 131,000 columns wide. calamine
/// refuses such a cell in an `.xlsx`, not in an `.xlsb`.
#[test]
fn a_cell_past_the_edge_of_a_sheet_is_refused() {
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../test_files/xlsb/calamine_any_sheets.xlsb"
    );
    let mut zip = zip::ZipArchive::new(Cursor::new(std::fs::read(file).unwrap())).unwrap();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..zip.len() {
        let mut part = zip.by_index(i).unwrap();
        let name = part.name().unwrap().into_owned();
        let mut body = Vec::new();
        part.read_to_end(&mut body).unwrap();
        if name.ends_with("worksheets/sheet1.bin") {
            // BrtCellRk: type 2, 12 bytes, of which the first four are the column.
            let cell = body.windows(2).rposition(|w| w == [2, 12]).unwrap();
            body[cell + 4] = 2;
        }
        out.start_file(name, SimpleFileOptions::default()).unwrap();
        out.write_all(&body).unwrap();
    }
    let file = out.finish().unwrap().into_inner();
    let error = refused(&file, "xlsb");
    assert!(error.contains("a sheet ends at"), "{error}");
    // The other sheets are empty, and an empty string would hide the loss.
    assert!(chunks_rs::dispatch::get_markdown_from_bytes(&file, "f.xlsb").is_err());
}

#[test]
fn a_long_column_name_is_repeated_only_so_far() {
    let name = "n".repeat(1 << 20);
    let rows: String = std::iter::once(
        r#"<row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="inlineStr"><is><t>h</t></is></c></row>"#
            .to_string(),
    )
    .chain((2..500).map(|r| {
        format!(r#"<row r="{r}"><c r="A{r}"><v>1</v></c><c r="B{r}"><v>7</v></c></row>"#)
    }))
    .collect();
    let path = std::env::temp_dir().join(format!("long_name_{}.xlsx", std::process::id()));
    std::fs::write(&path, xlsx(&[rows], &name)).unwrap();
    let path = path.to_str().unwrap();
    for mode in [
        "row",
        "sliding_window",
        "sheet",
        "table",
        "semantic",
        "page_aware",
    ] {
        let batch =
            chunks_rs::formats::xlsx::chunk(path, mode, 3, 3, 1, true, vec![], true, 2000).unwrap();
        let streamed: Vec<_> =
            chunks_rs::formats::xlsx::stream(path, mode, 3, 3, 1, true, vec![], true, 2000)
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
        assert_eq!(batch.len(), streamed.len(), "{mode}");
        assert!(batch
            .iter()
            .zip(&streamed)
            .all(|(a, b)| a.content == b.content && a.metadata == b.metadata));
        let bytes: usize = batch
            .iter()
            .map(|c| c.content.len() + c.metadata.to_string().len())
            .sum();
        assert!(bytes < 40 << 20, "{mode}: {bytes}");
        let kept: usize = batch
            .iter()
            .map(|c| c.content.matches("h: 7").count())
            .sum();
        assert!(kept >= 498, "{mode}: {kept}");
    }
    std::fs::remove_file(path).unwrap();
}

/// Shared strings are counted in bytes, as they are held: 32,000 Chinese
/// characters are 96,000 of them.
#[test]
fn an_xls_shared_string_counts_its_bytes() {
    let record = |typ: u16, data: &[u8]| {
        let mut r = typ.to_le_bytes().to_vec();
        r.extend((data.len() as u16).to_le_bytes());
        r.extend(data);
        r
    };
    let bof = |kind: u8| record(0x0809, &[0, 6, kind, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    // One string, in the SST record and the CONTINUE records after it.
    let letters = "中".encode_utf16().next().unwrap().to_le_bytes();
    let mut first = [1u32.to_le_bytes(), 1u32.to_le_bytes()].concat();
    first.extend(32_000u16.to_le_bytes());
    first.push(1);
    first.extend(letters.repeat(4_000));
    let mut shared = record(0x00FC, &first);
    for _ in 0..7 {
        shared.extend(record(0x003C, &[vec![1], letters.repeat(4_000)].concat()));
    }
    let mut sheet = bof(0x10);
    for row in 0..3_000u16 {
        let body = [row.to_le_bytes(), [0, 0], [0, 0], [0, 0], [0, 0]].concat();
        sheet.extend(record(0x00FD, &body));
    }
    sheet.extend(record(0x0A, &[]));
    let entry = |at: usize| {
        let mut d = (at as u32).to_le_bytes().to_vec();
        d.extend([0, 0, 1, 0, b'S']);
        record(0x85, &d)
    };
    let globals = bof(5).len() + entry(0).len() + shared.len() + 4;
    let stream = [bof(5), entry(globals), shared, record(0x0A, &[]), sheet].concat();
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    file.create_stream("/Workbook")
        .unwrap()
        .write_all(&stream)
        .unwrap();
    let data = file.into_inner().into_inner();
    assert!(refused(&data, "xls").contains("the cells' text comes to 288 MB"));
}

#[test]
fn a_csv_has_the_same_text_limit_as_a_workbook() {
    // 300 cells of a million characters.
    let data = format!("{}\n", "x".repeat(1_000_000)).repeat(300);
    let err = refused(data.as_bytes(), "csv");
    assert!(
        err.contains("Refused: the cells' text comes to 300 MB"),
        "{err}"
    );
}

/// A "column name" of 32,000 letters over rows as long: the rows earn room for
/// it each time, so what long names may take has a limit of its own.
#[test]
fn a_very_long_column_name_is_not_written_on_every_row() {
    let text = "x".repeat(32_000);
    let rows = (1..=1_000)
        .map(|r| format!(r#"<row r="{r}"><c r="A{r}" t="s"><v>0</v></c></row>"#))
        .collect::<String>();
    let read = chunks(&xlsx(&[rows], &text), "xlsx").unwrap();
    let written: usize = read.iter().map(|c| c.content.len()).sum();
    // The cells are 32 MB; the name takes 16 more at most, then is cut.
    assert!((32_000_000..50_000_000).contains(&written), "{written}");
}

/// The parts of a cut chunk keep 4 KB of column names, and say when that is
/// not all of them; no other chunk carries the key.
#[test]
fn a_part_with_shortened_column_names_says_so() {
    let row = |name: &str| format!("{name}\n{}\n", "v".repeat(20_000));
    let cut = chunks(row(&"n".repeat(5_000)).as_bytes(), "csv").unwrap();
    assert!(cut.len() > 1);
    assert!(cut.iter().all(|c| c.metadata["metadata_truncated"] == true));
    let whole = chunks(row("name").as_bytes(), "csv").unwrap();
    assert!(whole.len() > 1);
    let uncut = chunks(format!("{}\nv\n", "n".repeat(5_000)).as_bytes(), "csv").unwrap();
    assert!(whole
        .iter()
        .chain(&uncut)
        .all(|c| c.metadata.get("metadata_truncated").is_none()));
}

/// One long formula shared by 65,536 cells would be written out for each.
#[test]
fn a_long_shared_formula_in_many_cells_is_refused() {
    let record = |typ: u16, data: &[u8]| {
        let mut r = typ.to_le_bytes().to_vec();
        r.extend((data.len() as u16).to_le_bytes());
        r.extend(data);
        r
    };
    let bof = |kind: u8| record(0x0809, &[0, 6, kind, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    // The cell above, plus itself 1,300 times.
    let mut tokens = vec![0x2C, 0, 0, 0, 0xC0];
    for _ in 0..1300 {
        tokens.extend([0x2C, 0, 0, 0, 0xC0, 0x03]);
    }
    let mut sheet = bof(0x10);
    for row in 0..=u16::MAX {
        let mut cell = [row.to_le_bytes(), [0, 0], [0, 0]].concat();
        cell.extend(7.0f64.to_le_bytes());
        cell.extend([8, 0, 0, 0, 0, 0, 5, 0, 1, 0, 0, 0, 0]);
        sheet.extend(record(0x0006, &cell));
        if row == 0 {
            let mut shared = vec![0, 0, 0xFF, 0xFF, 0, 0, 0, 255];
            shared.extend((tokens.len() as u16).to_le_bytes());
            shared.extend(&tokens);
            sheet.extend(record(0x04BC, &shared));
        }
    }
    sheet.extend(record(0x0A, &[]));
    let entry = |at: usize| {
        let mut d = (at as u32).to_le_bytes().to_vec();
        d.extend([0, 0, 1, 0, b'S']);
        record(0x85, &d)
    };
    let globals = bof(5).len() + entry(0).len() + 4;
    let stream = [bof(5), entry(globals), record(0x0A, &[]), sheet].concat();
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    file.create_stream("/Workbook")
        .unwrap()
        .write_all(&stream)
        .unwrap();
    let data = file.into_inner().into_inner();
    assert!(refused(&data, "xls").contains("shared formulas"));
}
