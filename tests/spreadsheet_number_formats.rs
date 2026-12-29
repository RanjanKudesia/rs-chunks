//! Numbers come out as the sheet shows them, in every spreadsheet container,
//! mode and output, with the plain number kept in the JSON cell's `value`.

use std::io::{Cursor, Write};

use chunks_rs::formats::xlsx::{self, stream::stream_from_bytes};

const HEAD: [&str; 6] = ["Rate", "Price", "Code", "At", "Spent", "Count"];
/// The stored numbers, and what each sheet shows for them.
const STORED: [f64; 6] = [0.25, 1234.5, 501.0, 0.4375, 36.5 / 24.0, 7.0];
const SHOWN: [&str; 6] = ["25%", "$1,234.50", "00501", "10:30:00", "36:30:00", "7"];
/// Custom codes by id; ids 9, 21 and 46 are built in. The last cell is General.
const CODES: [(u16, &str); 2] = [(164, "\"$\"#,##0.00"), (165, "00000")];
const FORMATS: [u16; 6] = [9, 164, 165, 21, 46, 0];

fn zip(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in parts {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(body).unwrap();
    }
    z.finish().unwrap().into_inner()
}

fn rels(entries: &[(&str, &str, &str)]) -> Vec<u8> {
    let entries: String = entries
        .iter()
        .map(|(id, kind, target)| {
            format!(r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#)
        })
        .collect();
    format!("<Relationships>{entries}</Relationships>").into_bytes()
}

fn xlsx_file() -> Vec<u8> {
    let at = |c: usize, r: usize| format!("{}{r}", (b'A' + c as u8) as char);
    let head: String = HEAD
        .iter()
        .enumerate()
        .map(|(c, t)| {
            format!(
                r#"<c r="{}" t="inlineStr"><is><t>{t}</t></is></c>"#,
                at(c, 1)
            )
        })
        .collect();
    let row: String = STORED
        .iter()
        .enumerate()
        .map(|(c, v)| format!(r#"<c r="{}" s="{c}"><v>{v}</v></c>"#, at(c, 2)))
        .collect();
    let codes: String = CODES
        .iter()
        .map(|(id, code)| {
            let code = code.replace('"', "&quot;");
            format!(r#"<numFmt numFmtId="{id}" formatCode="{code}"/>"#)
        })
        .collect();
    let xfs: String = FORMATS
        .iter()
        .map(|id| format!(r#"<xf numFmtId="{id}"/>"#))
        .collect();
    zip(&[
        ("[Content_Types].xml", b"<Types/>".to_vec()),
        ("_rels/.rels", rels(&[("rId1", "officeDocument", "xl/workbook.xml")])),
        ("xl/workbook.xml", br#"<workbook xmlns:r="r"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#.to_vec()),
        ("xl/_rels/workbook.xml.rels", rels(&[("rId1", "worksheet", "worksheets/sheet1.xml"), ("rId2", "styles", "styles.xml")])),
        ("xl/styles.xml", format!("<styleSheet><numFmts>{codes}</numFmts><cellXfs>{xfs}</cellXfs></styleSheet>").into_bytes()),
        ("xl/worksheets/sheet1.xml", format!(r#"<worksheet><sheetData><row r="1">{head}</row><row r="2">{row}</row></sheetData></worksheet>"#).into_bytes()),
    ])
}

fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// A BIFF12 record: type and length, seven bits a byte.
fn record12(out: &mut Vec<u8>, kind: u16, body: &[u8]) {
    if kind >= 0x80 {
        out.extend([(kind as u8 & 0x7f) | 0x80, (kind >> 7) as u8]);
    } else {
        out.push(kind as u8);
    }
    let mut len = body.len();
    loop {
        out.push((len & 0x7f) as u8 | if len > 0x7f { 0x80 } else { 0 });
        len >>= 7;
        if len == 0 {
            break;
        }
    }
    out.extend(body);
}

/// An `XLWideString`.
fn string12(text: &str) -> Vec<u8> {
    let mut out = (text.encode_utf16().count() as u32).to_le_bytes().to_vec();
    out.extend(wide(text));
    out
}

/// With `short`, the cells are the records that leave their column out.
fn xlsb_file(short: bool) -> Vec<u8> {
    let mut book = Vec::new();
    let mut sheet = vec![0, 0, 0, 0, 1, 0, 0, 0];
    sheet.extend(string12("rId1"));
    sheet.extend(string12("S"));
    record12(&mut book, 0x009C, &sheet);
    record12(&mut book, 0x0090, &[]);
    record12(&mut book, 0x009D, &[]);

    let mut styles = Vec::new();
    record12(&mut styles, 0x0267, &2u32.to_le_bytes());
    for (id, code) in CODES {
        let mut body = id.to_le_bytes().to_vec();
        body.extend(string12(code));
        record12(&mut styles, 0x002C, &body);
    }
    record12(&mut styles, 0x0269, &6u32.to_le_bytes());
    for id in FORMATS {
        let mut body = vec![0, 0];
        body.extend(id.to_le_bytes());
        body.extend([0; 12]);
        record12(&mut styles, 0x002F, &body);
    }
    record12(&mut styles, 0x026A, &[]);

    let mut cells = Vec::new();
    record12(&mut cells, 0x0081, &[]);
    record12(&mut cells, 0x0094, &[0; 16]);
    record12(&mut cells, 0x0091, &[]);
    record12(&mut cells, 0x0000, &[0; 17]);
    let cell = |column: usize, style: usize| {
        let mut body = match short {
            true => Vec::new(),
            false => (column as u32).to_le_bytes().to_vec(),
        };
        body.extend((style as u32).to_le_bytes());
        body
    };
    let (string, number) = if short {
        (0x0011, 0x0010)
    } else {
        (0x0006, 0x0005)
    };
    for (c, text) in HEAD.iter().enumerate() {
        let mut body = cell(c, 5);
        body.extend(string12(text));
        record12(&mut cells, string, &body);
    }
    record12(
        &mut cells,
        0x0000,
        &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    );
    for (c, v) in STORED.iter().enumerate() {
        let mut body = cell(c, c);
        body.extend(v.to_le_bytes());
        record12(&mut cells, number, &body);
    }
    record12(&mut cells, 0x0092, &[]);

    zip(&[
        ("[Content_Types].xml", b"<Types/>".to_vec()),
        (
            "_rels/.rels",
            rels(&[("rId1", "officeDocument", "xl/workbook.bin")]),
        ),
        ("xl/workbook.bin", book),
        (
            "xl/_rels/workbook.bin.rels",
            rels(&[("rId1", "worksheet", "worksheets/sheet1.bin")]),
        ),
        ("xl/styles.bin", styles),
        ("xl/worksheets/sheet1.bin", cells),
    ])
}

fn record(out: &mut Vec<u8>, id: u16, body: &[u8]) {
    out.extend(id.to_le_bytes());
    out.extend((body.len() as u16).to_le_bytes());
    out.extend(body);
}

/// BIFF8, or with `old` BIFF5: one byte a letter and no width flag.
fn xls_file(old: bool) -> Vec<u8> {
    let version: u16 = if old { 0x0500 } else { 0x0600 };
    let bof = |kind: u16| {
        let mut body = version.to_le_bytes().to_vec();
        body.extend(kind.to_le_bytes());
        body.extend([0; 12]);
        body
    };
    let mut globals = Vec::new();
    record(&mut globals, 0x0809, &bof(5));
    for (id, code) in CODES {
        let mut body = id.to_le_bytes().to_vec();
        match old {
            true => body.push(code.len() as u8),
            false => {
                body.extend((code.len() as u16).to_le_bytes());
                body.push(0);
            }
        }
        body.extend(code.as_bytes());
        record(&mut globals, 0x041E, &body);
    }
    for id in FORMATS {
        let mut body = vec![0, 0];
        body.extend(id.to_le_bytes());
        body.extend([0; 16]);
        record(&mut globals, 0x00E0, &body);
    }
    // BoundSheet8, then EOF: 13 and 4 bytes, one less in BIFF5.
    let start = (globals.len() + 13 + 4 - usize::from(old)) as u32;
    let mut bound = start.to_le_bytes().to_vec();
    bound.extend(match old {
        true => vec![0, 0, 1, b'S'],
        false => vec![0, 0, 1, 0, b'S'],
    });
    record(&mut globals, 0x0085, &bound);
    record(&mut globals, 0x000A, &[]);
    assert_eq!(globals.len(), start as usize);

    let mut stream = globals;
    record(&mut stream, 0x0809, &bof(0x10));
    let cell = |row: u16, column: usize, xf: usize| {
        [row, column as u16, xf as u16]
            .iter()
            .flat_map(|n| n.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    for (c, text) in HEAD.iter().enumerate() {
        let mut body = cell(0, c, 5);
        body.extend((text.len() as u16).to_le_bytes());
        if !old {
            body.push(0);
        }
        body.extend(text.as_bytes());
        record(&mut stream, 0x0204, &body);
    }
    // MULRK for the first two, as whole hundredths, NUMBER for the rest.
    let mut body = [1u16, 0]
        .iter()
        .flat_map(|n| n.to_le_bytes())
        .collect::<Vec<u8>>();
    for (c, v) in STORED.iter().enumerate().take(2) {
        body.extend((c as u16).to_le_bytes());
        body.extend((((v * 100.0) as i32) << 2 | 3).to_le_bytes());
    }
    body.extend(1u16.to_le_bytes());
    record(&mut stream, 0x00BD, &body);
    for (c, v) in STORED.iter().enumerate().skip(2) {
        let mut body = cell(1, c, c);
        body.extend(v.to_le_bytes());
        record(&mut stream, 0x0203, &body);
    }
    record(&mut stream, 0x000A, &[]);

    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    file.create_stream(if old { "Book" } else { "Workbook" })
        .unwrap()
        .write_all(&stream)
        .unwrap();
    file.flush().unwrap();
    file.into_inner().into_inner()
}

/// The last data row of the `.ods` is repeated, as are two of its cells.
fn ods_file() -> Vec<u8> {
    let style = |name: &str, data: &str| {
        format!(
            r#"<style:style style:name="{name}" style:family="table-cell" style:data-style-name="{data}"/>"#
        )
    };
    let styles = [
        r#"<number:number-style style:name="N0"><number:number number:min-integer-digits="1"/></number:number-style>"#,
        r#"<number:percentage-style style:name="P"><number:number number:decimal-places="0"/><number:text>%</number:text></number:percentage-style>"#,
        r#"<number:currency-style style:name="M"><number:currency-symbol>$</number:currency-symbol><number:number number:decimal-places="2"/></number:currency-style>"#,
        r#"<number:number-style style:name="Z"><number:number number:min-integer-digits="5"/></number:number-style>"#,
        r#"<number:time-style style:name="T"><number:hours/><number:minutes/></number:time-style>"#,
        r#"<number:time-style style:name="E" number:truncate-on-overflow="false"><number:hours/></number:time-style>"#,
        &style("general", "N0"),
        &style("percent", "P"),
        &style("money", "M"),
        &style("zeros", "Z"),
        &style("time", "T"),
        &style("elapsed", "E"),
    ]
    .concat();
    let text = |t: &str| {
        format!(
            r#"<table:table-cell office:value-type="string"><text:p>{t}</text:p></table:table-cell>"#
        )
    };
    let number = |style: &str, kind: &str, value: &str, shown: &str, extra: &str| {
        format!(
            r#"<table:table-cell table:style-name="{style}" office:value-type="{kind}" {value}{extra}><office:annotation><text:p>note</text:p></office:annotation><text:p>{shown}</text:p></table:table-cell>"#
        )
    };
    let head: String = HEAD.iter().map(|t| text(t)).collect();
    let row = [
        number("percent", "percentage", r#"office:value="0.25""#, "25%", ""),
        number(
            "money",
            "currency",
            r#"office:value="1234.5""#,
            "$1,234.50",
            "",
        ),
        number("zeros", "float", r#"office:value="501""#, "00501", ""),
        number(
            "time",
            "time",
            r#"office:time-value="PT10H30M00S""#,
            "10:30",
            "",
        ),
        number(
            "elapsed",
            "time",
            r#"office:time-value="PT36H30M00S""#,
            "36:30",
            "",
        ),
        number("general", "float", r#"office:value="7""#, "7.0", ""),
    ]
    .concat();
    let content = format!(
        r#"<office:document-content xmlns:office="o" xmlns:table="t" xmlns:text="x" xmlns:style="s" xmlns:number="n"><office:automatic-styles>{styles}</office:automatic-styles><office:body><office:spreadsheet><table:table table:name="S"><table:table-row>{head}</table:table-row><table:table-row table:number-rows-repeated="2">{row}</table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#
    );
    zip(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet".to_vec(),
        ),
        (
            "META-INF/manifest.xml",
            br#"<manifest:manifest xmlns:manifest="m"/>"#.to_vec(),
        ),
        ("content.xml", content.into_bytes()),
    ])
}

fn files() -> [(&'static str, Vec<u8>); 6] {
    [
        ("xlsx", xlsx_file()),
        ("xlsb", xlsb_file(false)),
        ("xlsb", xlsb_file(true)),
        ("xls", xls_file(false)),
        ("xls", xls_file(true)),
        ("ods", ods_file()),
    ]
}

#[test]
fn every_mode_stream_and_markdown_show_the_formatted_numbers() {
    let modes = [
        "row",
        "table",
        "sheet",
        "sliding_window",
        "page_aware",
        "semantic",
    ];
    for (ext, data) in files() {
        let check = |what: &str, text: &str| {
            for shown in SHOWN {
                assert!(text.contains(shown), "{ext} {what}: no {shown} in {text}");
            }
            for plain in ["0.25", "0.4375", "1899", "PT"] {
                assert!(!text.contains(plain), "{ext} {what}: {plain} in {text}");
            }
        };
        for mode in modes {
            let batch =
                xlsx::chunk_from_bytes(&data, ext, mode, 50, 3, 1, true, Vec::new(), true, 2000)
                    .unwrap();
            let batch: Vec<&str> = batch.iter().map(|c| c.content.as_str()).collect();
            check(mode, &batch.join("\n"));
            let stream: Vec<String> =
                stream_from_bytes(&data, ext, mode, 50, 3, 1, true, Vec::new(), true, 2000)
                    .unwrap()
                    .map(|c| c.unwrap().content)
                    .collect();
            assert_eq!(stream, batch, "{ext} {mode}: stream");
        }
        check(
            "markdown",
            &xlsx::to_markdown_from_bytes(&data, ext).unwrap(),
        );
    }
}

#[test]
fn json_keeps_the_plain_number_and_reads_back_alike() {
    let plain = [
        Some("0.25"),
        Some("1234.5"),
        Some("501"),
        Some("0.4375"),
        Some("1.52083333333333"),
        None,
    ];
    for (ext, data) in files() {
        let name = format!("n.{ext}");
        let json = chunks_rs::get_json_from_bytes(&data, &name).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
        let cells = doc["blocks"][0]["rows"][1]["cells"].as_array().unwrap();
        for (i, cell) in cells.iter().enumerate() {
            assert_eq!(cell["text"], SHOWN[i], "{ext} {i}");
            assert_eq!(cell["type"], "number", "{ext} {i}");
            let value = match (ext, i) {
                ("ods", 3) => Some("PT10H30M00S"),
                ("ods", 4) => Some("PT36H30M00S"),
                _ => plain[i],
            };
            assert_eq!(cell["value"].as_str(), value, "{ext} {i}");
        }
        for mode in ["default", "semantic", "table"] {
            let direct = chunks_rs::get_chunks_from_bytes(&data, &name, mode, 3, 1, 3, 15).unwrap();
            let read = chunks_rs::chunk_document(&json, mode, 3, 1, 3, 15).unwrap();
            let text = |c: &[chunks_rs::Chunk]| -> Vec<String> {
                c.iter().map(|c| c.content.clone()).collect()
            };
            assert_eq!(text(&read), text(&direct), "{ext} {mode}");
        }
        assert_eq!(
            chunks_rs::render_markdown(&json).unwrap(),
            chunks_rs::get_markdown_from_bytes(&data, &name).unwrap(),
            "{ext}"
        );
    }
}

/// An edited document may hold any text in a number cell: none is lost.
#[test]
fn a_number_cell_whose_text_is_no_number_keeps_it() {
    let json = chunks_rs::get_json_from_bytes(&xlsx_file(), "n.xlsx").unwrap();
    for text in ["25%", "00501", "about ten", "1e999"] {
        let mut doc: serde_json::Value = serde_json::from_str(&json).unwrap();
        let cell = &mut doc["blocks"][0]["rows"][1]["cells"][5];
        cell["text"] = text.into();
        assert!(cell.get("value").is_none());
        let markdown = chunks_rs::render_markdown(&doc.to_string()).unwrap();
        assert!(markdown.contains(text), "{text}: {markdown}");
    }
}
