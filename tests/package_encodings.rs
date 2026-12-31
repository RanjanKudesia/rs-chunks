//! Packaged formats whose XML parts are not clean UTF-8: every word kept, a bad
//! byte shown as U+FFFD, an unreadable part said so.

use std::io::Write;

use chunks_rs::{chunk_document, get_chunks_from_bytes, get_json_from_bytes};
use chunks_rs::{get_markdown_from_bytes, render_markdown};

const MODES: [&str; 7] = [
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];
const SHEET_MODES: [&str; 6] = [
    "default",
    "row",
    "table",
    "sheet",
    "semantic",
    "sliding_window",
];

type Parts = Vec<(&'static str, String)>;

fn zip_of(parts: &[(&'static str, Vec<u8>)]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in parts {
        out.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(data).unwrap();
    }
    out.finish().unwrap().into_inner()
}

const RNS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn xml(body: &str) -> String {
    format!(r#"<?xml version="1.0" encoding="UTF-8"?>{body}"#)
}

fn rels(of: &[(&str, &str, &str)]) -> String {
    let list: String = of
        .iter()
        .map(|(id, kind, target)| {
            format!(r#"<Relationship Id="{id}" Type="{RNS}/{kind}" Target="{target}"/>"#)
        })
        .collect();
    xml(&format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{list}</Relationships>"#
    ))
}

fn pptx() -> Parts {
    let slide = |t: &str| {
        xml(&format!(
            r#"<p:sld xmlns:p="p" xmlns:a="a" xmlns:r="{RNS}"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{t}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
        ))
    };
    vec![
        (
            "ppt/presentation.xml",
            xml(&format!(
                r#"<p:presentation xmlns:p="p" xmlns:r="{RNS}"><p:sldIdLst><p:sldId id="256" r:id="rId1"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst></p:presentation>"#
            )),
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            rels(&[
                ("rId1", "slide", "slides/slide1.xml"),
                ("rId2", "slide", "slides/slide2.xml"),
            ]),
        ),
        ("ppt/slides/slide1.xml", slide("alpha MARK omega")),
        ("ppt/slides/slide2.xml", slide("second slide")),
    ]
}

fn xlsx() -> Parts {
    let sheet = |rows: &str| {
        xml(&format!(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{rows}</sheetData></worksheet>"#
        ))
    };
    let inline = |r: u32, t: &str| {
        format!(r#"<row r="{r}"><c r="A{r}" t="inlineStr"><is><t>{t}</t></is></c></row>"#)
    };
    vec![
        (
            "_rels/.rels",
            rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
        ),
        (
            "xl/workbook.xml",
            xml(&format!(
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="{RNS}"><sheets><sheet name="One" sheetId="1" r:id="rId1"/><sheet name="Two" sheetId="2" r:id="rId2"/></sheets></workbook>"#
            )),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            rels(&[
                ("rId1", "worksheet", "worksheets/sheet1.xml"),
                ("rId2", "worksheet", "worksheets/sheet2.xml"),
                ("rId3", "sharedStrings", "sharedStrings.xml"),
                ("rId4", "styles", "styles.xml"),
            ]),
        ),
        (
            "xl/styles.xml",
            xml(
                r#"<styleSheet><fonts><font><name val="MARK"/></font></fonts><cellXfs><xf numFmtId="0"/></cellXfs></styleSheet>"#,
            ),
        ),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            rels(&[("rId1", "comments", "../comments1.xml")]),
        ),
        (
            "xl/comments1.xml",
            xml(
                r#"<comments><authors><author>Ann</author></authors><commentList><comment ref="A1" authorId="0"><text><t>noted MARK here</t></text></comment></commentList></comments>"#,
            ),
        ),
        (
            "xl/sharedStrings.xml",
            xml(
                r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>head</t></si><si><t>shared MARK end</t></si></sst>"#,
            ),
        ),
        (
            "xl/worksheets/sheet1.xml",
            sheet(&format!(
                r#"<row r="1"><c r="A1" t="s"><v>0</v></c></row>{}<row r="3"><c r="A3" t="s"><v>1</v></c></row>"#,
                inline(2, "alpha SPOT omega")
            )),
        ),
        (
            "xl/worksheets/sheet2.xml",
            sheet(&(inline(1, "other") + &inline(2, "second sheet"))),
        ),
    ]
}

const ODF_NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0""#;

fn odf(mime: &str, body: String) -> Parts {
    vec![
        (
            "mimetype",
            format!("application/vnd.oasis.opendocument.{mime}"),
        ),
        (
            "META-INF/manifest.xml",
            xml(
                r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#,
            ),
        ),
        (
            "content.xml",
            xml(&format!(
                r#"<office:document-content {ODF_NS}><office:body>{body}</office:body></office:document-content>"#
            )),
        ),
    ]
}

fn odt() -> Parts {
    odf(
        "text",
        "<office:text><text:p>alpha MARK omega</text:p><text:p>second</text:p></office:text>"
            .into(),
    )
}

fn odp() -> Parts {
    let page = |t: &str| {
        format!("<draw:page><draw:frame><draw:text-box><text:p>{t}</text:p></draw:text-box></draw:frame></draw:page>")
    };
    odf(
        "presentation",
        format!(
            "<office:presentation>{}{}</office:presentation>",
            page("alpha MARK omega"),
            page("second")
        ),
    )
}

fn ods() -> Parts {
    let row = |t: &str| {
        format!(
            r#"<table:table-row><table:table-cell office:value-type="string"><text:p>{t}</text:p></table:table-cell></table:table-row>"#
        )
    };
    odf(
        "spreadsheet",
        format!(
            r#"<office:spreadsheet><table:table table:name="One">{}{}{}</table:table></office:spreadsheet>"#,
            row("head"),
            row("alpha MARK omega"),
            row("second")
        ),
    )
}

fn epub() -> Parts {
    let page = |t: &str| {
        xml(&format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>{t}</p></body></html>"#
        ))
    };
    vec![
        ("mimetype", "application/epub+zip".into()),
        (
            "META-INF/container.xml",
            xml(
                r#"<container><rootfiles><rootfile full-path="c.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
        ),
        (
            "c.opf",
            xml(
                r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Book</dc:title></metadata><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/><item id="b" href="b.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/><itemref idref="b"/></spine></package>"#,
            ),
        ),
        ("a.xhtml", page("alpha MARK omega")),
        ("b.xhtml", page("second")),
    ]
}

fn utf16(s: &str) -> Vec<u8> {
    let s = s.replace("encoding=\"UTF-8\"", "encoding=\"UTF-16\"");
    std::iter::once(0xfeffu16)
        .chain(s.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// `MARK` or `SPOT` in the named part becomes one byte that is not UTF-8.
fn bad_byte(s: &str) -> Vec<u8> {
    let mark = if s.contains("SPOT") { "SPOT" } else { "MARK" };
    let (a, b) = s.split_once(mark).expect("a mark in the part");
    [a.as_bytes(), b"\xff", b.as_bytes()].concat()
}

fn build(parts: &Parts, change: &str, how: fn(&str) -> Vec<u8>) -> Vec<u8> {
    let parts: Vec<_> = parts
        .iter()
        .map(|(n, x)| match *n == change {
            true => (*n, how(x)),
            false => (*n, x.clone().into_bytes()),
        })
        .collect();
    zip_of(&parts)
}

fn plain(parts: &Parts) -> Vec<u8> {
    build(parts, "", utf16)
}

/// Markdown and every mode's chunks, the same from the file and from its JSON;
/// a sheet streamed, the same as batch.
fn agree(bytes: &[u8], name: &str) -> String {
    let md = get_markdown_from_bytes(bytes, name).unwrap();
    let json = get_json_from_bytes(bytes, name).unwrap();
    assert_eq!(render_markdown(&json).unwrap(), md, "markdown from JSON");
    let text = |c: &[chunks_rs::Chunk]| {
        c.iter()
            .map(|c| (c.content.clone(), c.metadata.to_string()))
            .collect::<Vec<_>>()
    };
    let sheet = name.ends_with("xlsx") || name.ends_with("ods");
    let modes: &[&str] = if sheet { &SHEET_MODES } else { &MODES };
    for mode in modes {
        let of_file = get_chunks_from_bytes(bytes, name, mode, 3, 1, 3, 15).unwrap();
        let of_json = chunk_document(&json, mode, 3, 1, 3, 15).unwrap();
        assert_eq!(text(&of_json), text(&of_file), "{mode}");
        if sheet {
            let stream = chunks_rs::formats::xlsx::stream_from_bytes(
                bytes,
                name.rsplit('.').next().unwrap(),
                mode,
                3,
                3,
                1,
                true,
                Vec::new(),
                true,
                1000,
            )
            .unwrap();
            let streamed: Vec<_> = stream.map(Result::unwrap).collect();
            let batch = chunks_rs::formats::xlsx::chunk_from_bytes(
                bytes,
                name.rsplit('.').next().unwrap(),
                mode,
                3,
                3,
                1,
                true,
                Vec::new(),
                true,
                1000,
            )
            .unwrap();
            assert_eq!(text(&streamed), text(&batch), "{mode} streamed");
        }
    }
    md
}

/// One part changed: the same words as before, the bad byte as U+FFFD.
fn kept(parts: Parts, name: &str, part: &str) {
    let clean = agree(&plain(&parts), name);
    assert!(clean.contains("second"), "{clean}");
    assert_eq!(
        agree(&build(&parts, part, utf16), name),
        clean,
        "{part} as UTF-16"
    );
    let has_mark = parts.iter().any(|(n, x)| *n == part && x.contains("MARK"));
    if has_mark {
        let mark = match parts.iter().any(|(n, x)| *n == part && x.contains("SPOT")) {
            true => "SPOT",
            false => "MARK",
        };
        assert_eq!(
            agree(&build(&parts, part, bad_byte), name),
            clean.replacen(mark, "\u{fffd}", 1),
            "{part} with a bad byte"
        );
    }
}

macro_rules! kept {
    ($($test:ident: $parts:expr, $name:literal, $part:literal;)*) => {$(
        #[test]
        fn $test() {
            kept($parts, $name, $part);
        }
    )*};
}

kept! {
    pptx_slide: pptx(), "a.pptx", "ppt/slides/slide1.xml";
    pptx_list: pptx(), "a.pptx", "ppt/presentation.xml";
    pptx_rels: pptx(), "a.pptx", "ppt/_rels/presentation.xml.rels";
    xlsx_sheet: xlsx(), "a.xlsx", "xl/worksheets/sheet1.xml";
    xlsx_shared: xlsx(), "a.xlsx", "xl/sharedStrings.xml";
    xlsx_workbook: xlsx(), "a.xlsx", "xl/workbook.xml";
    xlsx_rels: xlsx(), "a.xlsx", "xl/_rels/workbook.xml.rels";
    odt_content: odt(), "a.odt", "content.xml";
    odp_content: odp(), "a.odp", "content.xml";
    ods_content: ods(), "a.ods", "content.xml";
    epub_page: epub(), "a.epub", "a.xhtml";
    epub_opf: epub(), "a.epub", "c.opf";
    epub_container: epub(), "a.epub", "META-INF/container.xml";
}

#[test]
fn xlsx_styles_and_comments() {
    let json = |parts: &Parts, part: &str, how| {
        get_json_from_bytes(&build(parts, part, how), "a.xlsx").unwrap()
    };
    let clean = get_json_from_bytes(&plain(&xlsx()), "a.xlsx").unwrap();
    assert!(clean.contains("noted MARK here"), "{clean}");
    for part in ["xl/styles.xml", "xl/comments1.xml"] {
        assert_eq!(json(&xlsx(), part, utf16), clean, "{part} as UTF-16");
    }
    assert_eq!(json(&xlsx(), "xl/styles.xml", bad_byte), clean);
    assert_eq!(
        json(&xlsx(), "xl/comments1.xml", bad_byte),
        clean.replace("noted MARK here", "noted \u{fffd} here")
    );
}

/// A bad byte in an attribute, not only in text.
#[test]
fn xlsx_sheet_name() {
    let named: fn(&str) -> Vec<u8> = |x| bad_byte(&x.replace("\"One\"", "\"MARK\""));
    let md = agree(&build(&xlsx(), "xl/workbook.xml", named), "a.xlsx");
    assert!(md.contains("## \u{fffd}") && md.contains("alpha"), "{md}");
}

/// A part that says windows-1252 and is: read once, not twice over.
#[test]
fn a_declared_single_byte_encoding_is_read_once() {
    let latin: fn(&str) -> Vec<u8> = |x| {
        let x = x.replace("encoding=\"UTF-8\"", "encoding=\"windows-1252\"");
        let (a, b) = x.split_once("MARK").expect("a mark in the part");
        [a.as_bytes(), b"caf\xe9", b.as_bytes()].concat()
    };
    for (parts, name, part) in [
        (pptx(), "a.pptx", "ppt/slides/slide1.xml"),
        (xlsx(), "a.xlsx", "xl/sharedStrings.xml"),
        (odt(), "a.odt", "content.xml"),
        (ods(), "a.ods", "content.xml"),
        (epub(), "a.epub", "a.xhtml"),
    ] {
        let md = agree(&build(&parts, part, latin), name);
        assert!(md.contains("café"), "{name}: {md}");
    }
    let w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let body = format!(
        r#"<w:document xmlns:w="{w}"><w:body><w:p><w:r><w:t>a MARK b</w:t></w:r></w:p></w:body></w:document>"#
    );
    let parts = vec![("word/document.xml", xml(&body))];
    let md = agree(&build(&parts, "word/document.xml", latin), "a.docx");
    assert!(md.contains("café"), "{md}");
}

/// A label that names no readable encoding does not cost the whole part.
#[test]
fn a_label_that_replaces_everything_is_not_used() {
    let labelled: fn(&str) -> Vec<u8> = |x| {
        x.replace("encoding=\"UTF-8\"", "encoding=\"iso-2022-kr\"")
            .into_bytes()
    };
    let md = agree(&build(&odt(), "content.xml", labelled), "a.odt");
    assert!(md.contains("alpha MARK omega"), "{md}");
}

/// Every sheet or slide unreadable is an error; a really empty one is not.
#[test]
fn nothing_readable_is_said_and_one_broken_part_fails_nothing() {
    let cut = |x: &str| x.as_bytes()[..x.find("<a:t>").or(x.find("<row")).unwrap()].to_vec();
    let garbage: fn(&str) -> Vec<u8> = |_| b"\x00\x01 not xml".to_vec();
    let empty: fn(&str) -> Vec<u8> = |_| Vec::new();
    let all = |parts: &Parts, how: fn(&str) -> Vec<u8>, of: &str| {
        let parts: Vec<_> = parts
            .iter()
            .map(|(n, x)| match n.starts_with(of) {
                true => (*n, how(x)),
                false => (*n, x.clone().into_bytes()),
            })
            .collect();
        zip_of(&parts)
    };
    for how in [garbage, empty, cut] {
        let deck = all(&pptx(), how, "ppt/slides/");
        let error = get_markdown_from_bytes(&deck, "a.pptx").unwrap_err();
        assert!(error.to_string().contains("broken"), "{error}");
        assert!(get_json_from_bytes(&deck, "a.pptx").is_err());
    }
    // A sheet cut short is an error calamine already gives: JSON notes it
    // against each sheet, Markdown of a book of only such sheets fails.
    for (how, whole) in [(garbage, true), (empty, true), (cut as _, false)] {
        let book = all(&xlsx(), how, "xl/worksheets/sheet");
        for name in ["a.xlsx", "a.xlsm"] {
            assert!(get_markdown_from_bytes(&book, name).is_err(), "{name}");
            assert_eq!(get_json_from_bytes(&book, name).is_err(), whole, "{name}");
        }
    }
    let empty_slide: fn(&str) -> Vec<u8> = |_| xml("<p:sld xmlns:p=\"p\"/>").into_bytes();
    let deck = all(&pptx(), empty_slide, "ppt/slides/");
    agree(&deck, "a.pptx");
    let empty_sheet: fn(&str) -> Vec<u8> =
        |_| xml("<worksheet><sheetData/></worksheet>").into_bytes();
    let book = all(&xlsx(), empty_sheet, "xl/worksheets/sheet");
    assert!(!agree(&book, "a.xlsx").contains('|'));
}
