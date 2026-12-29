//! Hidden text is kept and marked, the same from the file and from its JSON.

use std::io::{Cursor, Write};

use chunks_rs::formats::docx;

fn package(body: &str) -> Vec<u8> {
    let w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let styles = format!(
        "<w:styles xmlns:w=\"{w}\"><w:style w:type=\"paragraph\" w:styleId=\"Secret\">\
         <w:name w:val=\"Secret\"/><w:rPr><w:vanish/></w:rPr></w:style></w:styles>"
    );
    let document = format!("<w:document xmlns:w=\"{w}\"><w:body>{body}</w:body></w:document>");
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [("word/document.xml", document), ("word/styles.xml", styles)] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn run(props: &str, text: &str) -> String {
    format!("<w:r><w:rPr>{props}</w:rPr><w:t>{text}</w:t></w:r>")
}

#[test]
fn hidden_text_is_kept_and_marked() {
    let plain = |t: &str| run("", t);
    let cases = [
        (format!("<w:p>{}</w:p>", run("<w:vanish/>", "Hush.")), true),
        (
            format!(
                "<w:p><w:pPr><w:pStyle w:val=\"Secret\"/></w:pPr>{}</w:p>",
                plain("Hush.")
            ),
            true,
        ),
        (
            format!(
                "<w:tbl><w:tr><w:tc><w:p>{}</w:p></w:tc></w:tr></w:tbl>",
                run("<w:vanish/>", "Hush.")
            ),
            true,
        ),
        (
            format!(
                "<w:p><w:pPr><w:pStyle w:val=\"Secret\"/></w:pPr>{}</w:p>",
                run("<w:vanish w:val=\"0\"/>", "Hush.")
            ),
            false,
        ),
        (
            format!("<w:p>{}</w:p>", run("<w:webHidden/>", "Hush.")),
            false,
        ),
    ];
    let modes = [
        "default",
        "section",
        "semantic",
        "sentence",
        "page_aware",
        "sliding_window",
    ];
    for (body, hidden) in cases {
        let file = package(&body);
        let doc = docx::to_document_from_bytes(&file).unwrap();
        assert_eq!(doc.to_json().contains("\"hidden\":true"), hidden, "{body}");
        for mode in modes {
            let chunks = docx::chunk_from_bytes(&file, mode, 3, 0, 3, 10).unwrap();
            assert!(chunks[0].content.contains("Hush."), "{mode} {body}");
            assert_eq!(
                chunks[0].metadata["has_hidden_text"].as_bool(),
                hidden.then_some(true),
                "{mode} {body}"
            );
            let again = docx::chunk_document(&doc, mode, 3, 0, 3, 10).unwrap();
            assert_eq!(chunks, again, "{mode} {body}");
            let (with, _) = docx::chunk_with_images_from_bytes(&file, mode, 3, 0, 3, 10).unwrap();
            assert_eq!(chunks, with, "{mode} {body}");
        }
    }
}

/// Hidden text is marked in headers, notes and comments, and when a table
/// style hides it. Parts are found by relationship, whatever their names.
#[test]
fn hidden_text_is_marked_outside_the_body_too() {
    let gone = "<w:r><w:rPr><w:vanish/></w:rPr><w:t>gone</w:t></w:r>";
    let part = |tag: &str, inner: &str| format!("<w:{tag} xmlns:w=\"w\">{inner}</w:{tag}>");
    let rel = |id: &str, kind: &str, target: &str| {
        format!("<Relationship Id=\"{id}\" Type=\"x/{kind}\" Target=\"{target}\"/>")
    };
    let body = "<w:tbl><w:tblPr><w:tblStyle w:val=\"Quiet\"/></w:tblPr><w:tr><w:tc><w:p>\
                <w:r><w:t>Cell words</w:t></w:r><w:r><w:footnoteReference w:id=\"1\"/></w:r>\
                </w:p></w:tc></w:tr></w:tbl>\
                <w:sectPr><w:headerReference w:type=\"default\" r:id=\"h\"/></w:sectPr>";
    let files = [
        (
            "word/document.xml",
            format!("<w:document xmlns:w=\"w\" xmlns:r=\"r\"><w:body>{body}</w:body></w:document>"),
        ),
        (
            "word/_rels/document.xml.rels",
            format!(
                "<Relationships>{}{}{}{}</Relationships>",
                rel("h", "header", "h1.xml"),
                rel("f", "footnotes", "notes.xml"),
                rel("c", "comments", "remarks.xml"),
                rel("s", "styles", "looks.xml"),
            ),
        ),
        (
            "word/looks.xml",
            part(
                "styles",
                "<w:style w:type=\"table\" w:styleId=\"Quiet\"><w:rPr><w:vanish/></w:rPr></w:style>",
            ),
        ),
        ("word/h1.xml", part("hdr", &format!("<w:p>{gone}</w:p>"))),
        (
            "word/notes.xml",
            part(
                "footnotes",
                &format!("<w:footnote w:id=\"1\"><w:p>{gone}</w:p></w:footnote>"),
            ),
        ),
        (
            "word/remarks.xml",
            part(
                "comments",
                &format!("<w:comment w:id=\"7\"><w:p>{gone}</w:p></w:comment>"),
            ),
        ),
    ];
    let mut zw = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in files {
        zw.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut zw, text.as_bytes()).unwrap();
    }
    let data = zw.finish().unwrap().into_inner();
    let json = chunks_rs::get_json_from_bytes(&data, "a.docx").unwrap();
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let notes = &doc["annotations"];
    for key in ["headers", "footnotes", "comments"] {
        assert_eq!(notes[key][0]["hidden"], true, "{key}: {notes}");
    }
    assert_eq!(doc["blocks"][0]["rows"][0]["cells"][0]["hidden"], true);
    let chunks =
        chunks_rs::get_chunks_from_bytes(&data, "a.docx", "default", 3, 1, 3, 15).unwrap();
    for c in &chunks {
        assert_eq!(c.metadata["has_hidden_text"], true, "{c:?}");
    }
    let from_json = chunks_rs::chunk_document(&json, "default", 3, 1, 3, 15).unwrap();
    assert_eq!(format!("{from_json:?}"), format!("{chunks:?}"));
}
