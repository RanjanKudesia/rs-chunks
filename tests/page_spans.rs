//! A chunk that runs over a page or slide boundary says which it holds.

use std::io::{Cursor, Write};

use chunks_rs::document::Document;
use chunks_rs::formats::{doc, odf, ppt};
use serde_json::json;
use zip::write::SimpleFileOptions;

/// Two sentences, on two pages (`key` = "page") or slides ("slide").
fn two(format: &str, key: &str) -> Document {
    let block = |id: u32, at: u32| {
        json!({ "type": "paragraph", "id": id, "location": { key: at },
                "text": format!("Sentence number {id} has words of its own.") })
    };
    Document::from_json(
        &json!({ "schema": "chunk-engine/document@1", "format": format, "metadata": {},
                 "blocks": [block(0, 1), block(1, 2)] })
        .to_string(),
    )
    .unwrap()
}

#[test]
fn a_doc_chunk_over_two_pages_says_so() {
    let doc_ = two("doc", "page");
    let crossing = doc::chunk_document(&doc_, "sentence", 3, 1, 2, 15).unwrap();
    assert_eq!(crossing[0].metadata["page_number"], 1);
    assert_eq!(crossing[0].metadata["page_start"], 1);
    assert_eq!(crossing[0].metadata["page_end"], 2);
    // One page: `page_number` says it all.
    let within = doc::chunk_document(&doc_, "sentence", 3, 1, 1, 15).unwrap();
    assert!(within.iter().all(|c| c.metadata.get("page_end").is_none()));
}

#[test]
fn a_ppt_chunk_over_two_slides_says_so() {
    let deck = two("ppt", "slide");
    let crossing = ppt::chunk_document(&deck, "sentence", 3, 1, 2, 15).unwrap();
    assert_eq!(crossing[0].metadata["slide_number"], 1);
    assert_eq!(crossing[0].metadata["slide_range"], json!([1, 2]));
    let within = ppt::chunk_document(&deck, "sentence", 3, 1, 1, 15).unwrap();
    assert!(within
        .iter()
        .all(|c| c.metadata.get("slide_range").is_none()));
}

#[test]
fn an_odp_chunk_over_two_slides_says_so() {
    let slide = |n: u32| {
        format!(
            "<draw:page><draw:frame><draw:text-box><text:p>Words on slide number {n} here.\
             </text:p></draw:text-box></draw:frame></draw:page>"
        )
    };
    let content = format!(
        "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\" \
         xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\">\
         <office:body><office:presentation>{}{}</office:presentation></office:body>\
         </office:document-content>",
        slide(1),
        slide(2)
    );
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default();
    for (name, text) in [
        (
            "mimetype",
            "application/vnd.oasis.opendocument.presentation",
        ),
        ("content.xml", content.as_str()),
    ] {
        zw.start_file(name, stored).unwrap();
        zw.write_all(text.as_bytes()).unwrap();
    }
    let bytes = zw.finish().unwrap().into_inner();

    let file = odf::chunk_from_bytes(&bytes, "x.odp", "sliding_window", 10, 1, 3, 15).unwrap();
    assert_eq!(file[0].metadata["slide_range"], json!([1, 2]), "{file:?}");
    let parsed = odf::to_document_from_bytes(&bytes, "x.odp").unwrap();
    let from_json = odf::chunk_document(&parsed, "sliding_window", 10, 1, 3, 15).unwrap();
    assert_eq!(file, from_json);
    // `default` cuts at each slide.
    let per_slide = odf::chunk_from_bytes(&bytes, "x.odp", "default", 3, 1, 3, 15).unwrap();
    assert!(per_slide
        .iter()
        .all(|c| c.metadata.get("slide_range").is_none()));
}

/// Every DOCX mode names the pages of a chunk, first and last when it runs on.
#[test]
fn every_docx_mode_says_which_pages() {
    let p = |t: &str, at: &str| format!("<w:p><w:r>{at}<w:t>{t}</w:t></w:r></w:p>");
    let body = p("The first page has this sentence.", "")
        + &p(
            "The second page has that sentence.",
            "<w:lastRenderedPageBreak/>",
        );
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zw.start_file("word/document.xml", SimpleFileOptions::default())
        .unwrap();
    write!(
        zw,
        "<w:document xmlns:w=\"w\"><w:body>{body}</w:body></w:document>"
    )
    .unwrap();
    let data = zw.finish().unwrap().into_inner();
    let chunks =
        |mode: &str| chunks_rs::get_chunks_from_bytes(&data, "a.docx", mode, 3, 1, 1, 15).unwrap();
    for mode in [
        "default",
        "section",
        "semantic",
        "sentence",
        "sliding_window",
    ] {
        let all = chunks(mode);
        let first = &all.first().unwrap().metadata;
        assert_eq!(first["page_number"], 1, "{mode}");
        let last = &all.last().unwrap().metadata;
        let end = last.get("page_end").unwrap_or(&last["page_number"]);
        assert_eq!(*end, json!(2), "{mode}: {all:?}");
    }
    assert_eq!(chunks("sentence")[1].metadata["page_number"], 2);
    assert!(chunks("sentence")[1].metadata.get("page_start").is_none());
}

/// An `.rtf` file says where its pages break; one that does not gets no page.
#[test]
fn rtf_chunks_say_which_pages() {
    let chunks = |body: &str| {
        let rtf = format!("{{\\rtf1 {body}}}");
        chunks_rs::get_chunks_from_bytes(rtf.as_bytes(), "a.rtf", "sentence", 3, 1, 1, 15).unwrap()
    };
    let pages = |body: &str| -> Vec<_> {
        chunks(body)
            .iter()
            .map(|c| c.metadata["page_start"].as_u64())
            .collect()
    };
    let two = "First one.\\par\\page Second one.\\par";
    assert_eq!(pages(two), [Some(1), Some(2)]);
    assert_eq!(
        pages("First one.\\par\\sect\\sectd Second one.\\par"),
        [Some(1), Some(2)]
    );
    assert_eq!(
        pages("First one.\\par\\sect\\sectd\\sbknone Second one.\\par"),
        [None, None]
    );
    assert_eq!(pages("First one.\\par Second one.\\par"), [None]);
    let titled = format!("{{\\rtf1{{\\info{{\\title Name}}}} {two}}}");
    let data = titled.as_bytes();
    let json = chunks_rs::get_json_from_bytes(data, "a.rtf").unwrap();
    let from_file =
        chunks_rs::get_chunks_from_bytes(data, "a.rtf", "sentence", 3, 1, 1, 15).unwrap();
    let from_json = chunks_rs::chunk_document(&json, "sentence", 3, 1, 1, 15).unwrap();
    assert_eq!(format!("{from_json:?}"), format!("{from_file:?}"));
    assert_eq!(from_file.last().unwrap().metadata["page_start"], 2);
}

/// An `.odt` file's pages: its saved soft breaks and its break styles.
#[test]
fn odt_chunks_say_which_pages() {
    let p = |style: &str, t: &str| format!("<text:p text:style-name=\"{style}\">{t}</text:p>");
    let body = p("S", "First one.")
        + &p(
            "S",
            "Second starts here <text:soft-page-break/>and runs on.",
        )
        + &p("S", "Third one.")
        + &p("B", "Fourth one.")
        + &p("S", "<text:soft-page-break/>Fifth one.");
    let content = format!(
        "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" xmlns:style=\"s\" \
         xmlns:fo=\"f\"><office:automatic-styles><style:style style:name=\"B\" \
         style:family=\"paragraph\"><style:paragraph-properties fo:break-before=\"page\"/>\
         </style:style></office:automatic-styles><office:body><office:text>{body}\
         </office:text></office:body></office:document-content>"
    );
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zw.start_file("mimetype", SimpleFileOptions::default())
        .unwrap();
    write!(zw, "application/vnd.oasis.opendocument.text").unwrap();
    zw.start_file("content.xml", SimpleFileOptions::default())
        .unwrap();
    zw.write_all(content.as_bytes()).unwrap();
    let data = zw.finish().unwrap().into_inner();
    let chunks = chunks_rs::get_chunks_from_bytes(&data, "a.odt", "sentence", 3, 1, 1, 15).unwrap();
    let pages: Vec<_> = chunks
        .iter()
        .map(|c| c.metadata["page_start"].as_u64().unwrap())
        .collect();
    assert_eq!(pages, [1, 1, 2, 3, 4], "{chunks:?}");
    let json = chunks_rs::get_json_from_bytes(&data, "a.odt").unwrap();
    let from_json = chunks_rs::chunk_document(&json, "sentence", 3, 1, 1, 15).unwrap();
    assert_eq!(format!("{from_json:?}"), format!("{chunks:?}"));
}
