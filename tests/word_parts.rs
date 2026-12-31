//! Text kept in parts beside the body: SmartArt, chart titles, headers.

use std::io::Write;

const NS: &str = concat!(
    r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
    r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
    r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
    r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" "#,
    r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" "#,
    r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" "#,
    r#"xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" "#,
    r#"xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram""#
);
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn zip_of(parts: &[(&str, String)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in parts {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

/// `(id, type, target)`.
fn rels(items: &[(&str, &str, &str)]) -> String {
    let all: String = items
        .iter()
        .map(|(i, t, g)| format!(r#"<Relationship Id="{i}" Type="{REL}/{t}" Target="{g}"/>"#))
        .collect();
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{all}</Relationships>"#
    )
}

fn p(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

fn drawing(data: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:inline><wp:docPr id="1" name="o"/><a:graphic><a:graphicData>{data}</a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
    )
}

fn docx(body: &str, doc_rels: &[(&str, &str, &str)], extra: &[(&str, String)]) -> Vec<u8> {
    let mut parts = vec![
        (
            "_rels/.rels",
            rels(&[("rId1", "officeDocument", "word/document.xml")]),
        ),
        (
            "word/document.xml",
            format!("<w:document {NS}><w:body>{body}</w:body></w:document>"),
        ),
        ("word/_rels/document.xml.rels", rels(doc_rels)),
    ];
    parts.extend(extra.iter().cloned());
    zip_of(&parts)
}

fn count(hay: &str, needle: &str) -> usize {
    hay.matches(needle).count()
}

#[test]
fn a_text_box_in_a_header_or_note_is_read_once() {
    let boxed = |t: &str| {
        let body = format!("<w:txbxContent>{}</w:txbxContent>", p(t));
        format!(
            "<w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"wps\">{body}</mc:Choice><mc:Fallback>{body}</mc:Fallback></mc:AlternateContent></w:r></w:p>"
        )
    };
    // Nested: a box in a box, each with its own copy.
    let inner =
        boxed("inner words").replacen("<w:p>", "<w:p><w:r><w:t>outer words </w:t></w:r>", 1);
    let nested = format!(
        "<mc:AlternateContent><mc:Choice Requires=\"wps\"><w:txbxContent>{inner}</w:txbxContent></mc:Choice><mc:Fallback><w:txbxContent>{inner}</w:txbxContent></mc:Fallback></mc:AlternateContent>"
    );
    let body = format!(
        "<w:p><w:r><w:t>body</w:t></w:r><w:r><w:footnoteReference w:id=\"1\"/></w:r></w:p><w:sectPr><w:headerReference w:type=\"default\" r:id=\"h\"/></w:sectPr>"
    );
    let data = docx(
        &body,
        &[("h", "header", "header1.xml")],
        &[
            (
                "word/header1.xml",
                format!("<w:hdr {NS}>{}{nested}</w:hdr>", boxed("head words")),
            ),
            (
                "word/footnotes.xml",
                format!(
                    "<w:footnotes {NS}><w:footnote w:id=\"1\">{}</w:footnote></w:footnotes>",
                    boxed("note words")
                ),
            ),
        ],
    );
    let json = chunks_rs::get_json_from_bytes(&data, "x.docx").unwrap();
    for w in ["head words", "outer words", "inner words", "note words"] {
        assert_eq!(count(&json, w), 1, "{w}\n{json}");
    }
}

#[test]
fn many_alternates_in_a_header_read_in_linear_time() {
    let unit = "<mc:AlternateContent><mc:Choice><w:p><w:r><w:t>x</w:t></w:r></w:p></mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent>";
    for header in [
        unit.repeat(20_000),
        "<mc:AlternateContent><mc:Choice>".repeat(200_000),
        "<mc:Fallback".repeat(200_000),
        "<mc:Choice x".repeat(200_000) + ">",
    ] {
        let data = docx(
            &format!(
                "{}<w:sectPr><w:headerReference w:type=\"default\" r:id=\"h\"/></w:sectPr>",
                p("body")
            ),
            &[("h", "header", "header1.xml")],
            &[("word/header1.xml", format!("<w:hdr {NS}>{header}</w:hdr>"))],
        );
        let started = std::time::Instant::now();
        chunks_rs::get_json_from_bytes(&data, "x.docx").unwrap();
        assert!(started.elapsed().as_secs() < 10);
    }
}
