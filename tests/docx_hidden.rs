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
