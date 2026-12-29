//! A zip-based file that would unpack to far too much is refused, with the
//! same words from every entry point, and one part used over and over is not
//! copied over and over.

use std::io::{Cursor, Write};

use chunks_rs::dispatch as engine;
use chunks_rs::formats;

fn zip_of(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in parts {
        out.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(body).unwrap();
    }
    out.finish().unwrap().into_inner()
}

/// Change the unpacked size the central directory lists for `name`.
fn list_as(data: &mut [u8], name: &str, size: u32) {
    let entry = (0..data.len() - 46)
        .find(|&i| {
            data[i..].starts_with(b"PK\x01\x02") && data[i + 46..].starts_with(name.as_bytes())
        })
        .unwrap();
    data[entry + 24..entry + 28].copy_from_slice(&size.to_le_bytes());
}

/// Every entry point's answer to `data` under the name `file`.
fn answers(data: &[u8], file: &str) -> Vec<Result<(), String>> {
    let path = std::env::temp_dir().join(format!(
        "zip_limits_{}_{:?}_{file}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::write(&path, data).unwrap();
    let at = path.to_str().unwrap();
    fn done<T>(r: chunks_rs::error::Result<T>) -> Result<(), String> {
        r.map(drop).map_err(|e| e.to_string())
    }
    let mut all = vec![
        done(engine::get_chunks_from_bytes(
            data, file, "default", 3, 1, 5, 3,
        )),
        done(engine::get_chunks(at, "semantic", 3, 1, 5, 3)),
        done(engine::get_chunks_with_images_from_bytes(
            data, file, "default", 3, 1, 5, 3,
        )),
        done(engine::get_markdown_from_bytes(data, file)),
        done(engine::get_markdown(at)),
        done(engine::get_markdown_with_images_from_bytes(data, file)),
        done(engine::get_json_from_bytes(data, file)),
        done(engine::get_json(at)),
    ];
    let ext = file.rsplit('.').next().unwrap();
    let streamed = match ext {
        "docx" => formats::docx::stream(at, "default", 3, 1, 5, 3)
            .and_then(|mut s| s.try_for_each(|c| c.map(drop))),
        "pptx" => formats::pptx::stream(at, "default", 3, 1, 5, 3)
            .and_then(|mut s| s.try_for_each(|c| c.map(drop))),
        "xlsx" => formats::xlsx::stream(at, "default", 5, 3, 1, true, Vec::new(), true, 2000)
            .and_then(|mut s| s.try_for_each(|c| c.map(drop))),
        _ => Ok::<(), _>(()),
    };
    if ["docx", "pptx", "xlsx"].contains(&ext) {
        all.push(done(streamed));
    }
    std::fs::remove_file(&path).unwrap();
    all
}

#[test]
fn a_file_listing_gigabytes_is_refused_the_same_way_everywhere() {
    for (file, part) in [
        ("a.docx", "word/document.xml"),
        ("a.pptx", "ppt/slides/slide1.xml"),
        ("a.xlsx", "xl/worksheets/sheet1.xml"),
        ("a.xlsb", "xl/workbook.bin"),
        ("a.ods", "content.xml"),
        ("a.odt", "content.xml"),
        ("a.odp", "content.xml"),
        ("a.epub", "OEBPS/a.xhtml"),
    ] {
        let mut data = zip_of(&[(part, b"<a/>")]);
        list_as(&mut data, part, 4_000_000_000);
        for (i, answer) in answers(&data, file).into_iter().enumerate() {
            assert_eq!(
                answer.unwrap_err(),
                "parse error: Refused: the file unpacks to 4 GB; the limit is 1 GB",
                "{file}, entry point {i}"
            );
        }
    }
}

#[test]
fn a_document_with_too_much_xml_is_refused() {
    let mut data = zip_of(&[("word/document.xml", b"<a/>")]);
    list_as(&mut data, "word/document.xml", 200_000_000);
    for answer in answers(&data, "a.docx") {
        assert_eq!(
            answer.unwrap_err(),
            "parse error: Refused: the file's XML unpacks to 200 MB; the limit is 128 MB"
        );
    }
}

/// calamine reads a workbook's parts itself.
#[test]
fn a_sheet_longer_than_listed_is_an_error() {
    let rows: String = (1..=2000)
        .map(|r| format!(r#"<row r="{r}"><c r="A{r}"><v>{r}</v></c></row>"#))
        .collect();
    let sheet = format!("<worksheet><sheetData>{rows}</sheetData></worksheet>");
    let mut data = zip_of(&[
        (
            "xl/workbook.xml",
            br#"<workbook xmlns:r="r"><sheets><sheet name="S" sheetId="1" r:id="r1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<Relationships><Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ]);
    let chunks = engine::get_chunks_from_bytes(&data, "a.xlsx", "default", 3, 1, 5, 3).unwrap();
    assert!(!chunks.is_empty());
    list_as(&mut data, "xl/worksheets/sheet1.xml", 500);
    let error = engine::get_chunks_from_bytes(&data, "a.xlsx", "default", 3, 1, 5, 3).unwrap_err();
    assert!(
        error.to_string().contains("declared uncompressed size"),
        "{error}"
    );
}

#[test]
fn a_chapter_named_over_and_over_is_refused() {
    let chapter = format!(
        "<html><body><p>{}</p></body></html>",
        "word ".repeat(200_000)
    );
    let opf = format!(
        r#"<package><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine>{}</spine></package>"#,
        r#"<itemref idref="a"/>"#.repeat(200)
    );
    let data = zip_of(&[
        (
            "META-INF/container.xml",
            br#"<container><rootfiles><rootfile full-path="c.opf"/></rootfiles></container>"#,
        ),
        ("c.opf", opf.as_bytes()),
        ("a.xhtml", chapter.as_bytes()),
    ]);
    let error = engine::get_markdown_from_bytes(&data, "a.epub").unwrap_err();
    assert_eq!(
        error.to_string(),
        "parse error: Refused: the book's chapters add up to more than 128 MB"
    );
}

#[test]
fn a_header_or_note_used_over_and_over_is_not_copied_without_end() {
    let long = "word ".repeat(200_000);
    let section = r#"<w:p><w:pPr><w:sectPr><w:headerReference w:type="default" r:id="h"/></w:sectPr></w:pPr></w:p>"#;
    let noted = r#"<w:p><w:r><w:t>x</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#;
    let document = format!(
        r#"<w:document xmlns:w="w" xmlns:r="r"><w:body>{}{}</w:body></w:document>"#,
        section.repeat(100),
        noted.repeat(100)
    );
    let header = format!("<w:hdr><w:p><w:r><w:t>{long}</w:t></w:r></w:p></w:hdr>");
    let notes = format!(
        r#"<w:footnotes><w:footnote w:id="1"><w:p><w:r><w:t>{long}</w:t></w:r></w:p></w:footnote></w:footnotes>"#
    );
    let data = zip_of(&[
        ("word/document.xml", document.as_bytes()),
        (
            "word/_rels/document.xml.rels",
            br#"<Relationships><Relationship Id="h" Target="header1.xml"/></Relationships>"#,
        ),
        ("word/header1.xml", header.as_bytes()),
        ("word/footnotes.xml", notes.as_bytes()),
    ]);
    // 100 MB of each, uncopied; 16 MB of each allowed.
    let json = engine::get_json_from_bytes(&data, "a.docx").unwrap();
    assert!(json.len() < 25_000_000, "{} bytes of JSON", json.len());
    let chunks = engine::get_chunks_from_bytes(&data, "a.docx", "structural", 3, 1, 5, 3).unwrap();
    let held: usize = chunks.iter().map(|c| c.metadata.to_string().len()).sum();
    assert!(held < 25_000_000, "{held} bytes of metadata");
}

#[test]
fn a_picture_placed_over_and_over_is_unpacked_once() {
    let picture = r#"<w:p><w:r><w:drawing><a:blip r:embed="p"/></w:drawing></w:r></w:p>"#;
    let document = format!(
        r#"<w:document xmlns:w="w" xmlns:r="r" xmlns:a="a"><w:body>{}</w:body></w:document>"#,
        picture.repeat(5_000)
    );
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(2_000_000, 7);
    let data = zip_of(&[
        ("word/document.xml", document.as_bytes()),
        (
            "word/_rels/document.xml.rels",
            br#"<Relationships><Relationship Id="p" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/a.png"/></Relationships>"#,
        ),
        ("word/media/a.png", &png),
    ]);
    // Unpacked 5,000 times this is 10 GB a mode, far past a test run.
    for mode in ["default", "structural", "semantic", "section", "sentence"] {
        let started = std::time::Instant::now();
        let (_, images) =
            engine::get_chunks_with_images_from_bytes(&data, "a.docx", mode, 3, 1, 5, 3).unwrap();
        assert_eq!(images.len(), 1, "{mode}");
        assert!(started.elapsed().as_secs() < 5, "{mode}");
    }
}

/// A one-sheet workbook holding these rows and shared strings.
fn workbook(rows: &str, strings: &str) -> Vec<u8> {
    let rel = |id: &str, kind: &str, target: &str| {
        format!(
            r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#
        )
    };
    let rels = format!(
        "<Relationships>{}{}</Relationships>",
        rel("r1", "worksheet", "worksheets/sheet1.xml"),
        rel("r2", "sharedStrings", "sharedStrings.xml")
    );
    let book = r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S" sheetId="1" r:id="r1"/></sheets></workbook>"#;
    let sheet = format!("<worksheet><sheetData>{rows}</sheetData></worksheet>");
    let shared = format!("<sst>{strings}</sst>");
    zip_of(&[
        ("xl/workbook.xml", book.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
        ("xl/sharedStrings.xml", shared.as_bytes()),
    ])
}

#[test]
fn a_sparse_sheet_is_written_as_its_whole_grid() {
    let data = workbook(
        r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="3"><c r="C3"><v>2</v></c></row>"#,
        "",
    );
    assert_eq!(
        engine::get_markdown_from_bytes(&data, "a.xlsx").unwrap(),
        "## S\n\n| 1 |  |  |\n| --- | --- | --- |\n|  |  |  |\n|  |  | 2 |"
    );
}

/// Each cell gets its own copy of a shared string: 400 of a 1 MB one.
#[test]
fn text_shared_by_many_cells_has_its_own_limit() {
    let cells = r#"<c t="s"><v>0</v></c>"#.repeat(400);
    let text = "a".repeat(1_000_000);
    let data = workbook(
        &format!("<row>{cells}</row>"),
        &format!("<si><t>{text}</t></si>"),
    );
    assert_eq!(
        engine::get_markdown_from_bytes(&data, "a.xlsx")
            .unwrap_err()
            .to_string(),
        "parse error: Failed to read sheet 'S': Refused: the cells' text comes to 400 MB; the limit is 268.5 MB"
    );
}

/// Each part of a cut row carries the column names: here, a 60,000 letter one.
#[test]
fn a_huge_column_name_is_not_copied_into_every_part() {
    let name = "a".repeat(60_000);
    let data = workbook(
        &format!(
            r#"<row r="1"><c t="inlineStr"><is><t>{name}</t></is></c></row><row r="2"><c r="A2"><v>1</v></c></row>"#
        ),
        "",
    );
    let chunks = engine::get_chunks_from_bytes(&data, "a.xlsx", "default", 3, 1, 5, 3).unwrap();
    assert!(chunks.len() > 1);
    for chunk in chunks {
        assert_eq!(
            chunk.metadata["header_row"][0].as_str().unwrap().len(),
            4 << 10
        );
    }
}

/// A picture's name keeps a part out of the XML total, so XML is not read
/// from one.
#[test]
fn xml_named_like_a_picture_is_refused() {
    let data = zip_of(&[
        (
            "_rels/.rels",
            br#"<Relationships><Relationship Id="r" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/x.png"/></Relationships>"#,
        ),
        ("word/x.png", b"<w:document><w:body/></w:document>"),
    ]);
    for error in answers(&data, "a.docx") {
        assert!(error.unwrap_err().contains("named like a binary file"));
    }
}

/// A book may list a cover picture as a page: the rest of it is still read.
#[test]
fn a_picture_in_the_reading_order_does_not_lose_the_book() {
    let data = zip_of(&[
        (
            "META-INF/container.xml",
            br#"<container><rootfiles><rootfile full-path="c.opf"/></rootfiles></container>"#,
        ),
        (
            "c.opf",
            br#"<package><manifest><item id="p" href="cover.jpg" media-type="image/jpeg"/><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="p"/><itemref idref="a"/></spine></package>"#,
        ),
        ("cover.jpg", b"\xFF\xD8\xFF\xE0 not text"),
        ("a.xhtml", b"<html><body><p>The first chapter.</p></body></html>"),
    ]);
    let md = engine::get_markdown_from_bytes(&data, "a.epub").unwrap();
    assert!(md.contains("The first chapter."));
    assert!(!md.contains("not text"));
}
