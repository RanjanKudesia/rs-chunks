//! Page breaks and notes by the ten thousand cost time in proportion to their
//! number, not to its square. The limits are for release builds.

use std::io::{Cursor, Write};
use std::time::{Duration, Instant};

fn package(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in parts {
        zw.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zw.write_all(text.as_bytes()).unwrap();
    }
    zw.finish().unwrap().into_inner()
}

fn in_time(what: &str, since: Instant) {
    let took = since.elapsed();
    println!("{what}: {took:?}");
    assert!(
        cfg!(debug_assertions) || took < Duration::from_secs(5),
        "{what} took {took:?}"
    );
}

#[test]
fn many_page_breaks_in_an_odt() {
    let body = "<text:p>abcdefgh</text:p><text:soft-page-break/>".repeat(60_000);
    let content = format!(
        "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\"><office:body>\
         <office:text>{body}</office:text></office:body></office:document-content>"
    );
    let data = package(&[
        ("mimetype", "application/vnd.oasis.opendocument.text"),
        ("content.xml", &content),
    ]);
    let t = Instant::now();
    let json = chunks_rs::get_json_from_bytes(&data, "a.odt").unwrap();
    in_time("odt breaks", t);
    assert!(json.contains("\"page\":60000"));
}

/// A reference in each of many paragraphs, and many in one.
#[test]
fn many_footnotes_in_a_docx() {
    let note = |id: usize| format!("<w:r><w:footnoteReference w:id=\"{id}\"/></w:r>");
    let mut body: String = (1..=50_000)
        .map(|id| format!("<w:p><w:r><w:t>ab</w:t></w:r>{}</w:p>", note(id)))
        .collect();
    body.push_str("<w:p>");
    for id in 50_001..=70_000 {
        body.push_str("<w:r><w:t>word </w:t></w:r>");
        body.push_str(&note(id));
    }
    body.push_str("</w:p>");
    let notes: String = (1..=70_000)
        .map(|id| {
            format!("<w:footnote w:id=\"{id}\"><w:p><w:r><w:t>n</w:t></w:r></w:p></w:footnote>")
        })
        .collect();
    let data = package(&[
        (
            "word/document.xml",
            &format!("<w:document xmlns:w=\"w\"><w:body>{body}</w:body></w:document>"),
        ),
        (
            "word/footnotes.xml",
            &format!("<w:footnotes xmlns:w=\"w\">{notes}</w:footnotes>"),
        ),
    ]);
    let t = Instant::now();
    let json = chunks_rs::get_json_from_bytes(&data, "a.docx").unwrap();
    in_time("docx to JSON", t);
    let t = Instant::now();
    let chunks = chunks_rs::chunk_document(&json, "default", 3, 1, 3, 15).unwrap();
    in_time("docx JSON to chunks", t);
    assert!(!chunks.is_empty());
}
