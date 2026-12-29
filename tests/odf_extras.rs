//! Comments, headers, footers and pictures of an OpenDocument file.

use std::io::{Cursor, Write};

use chunks_rs::formats::odf;

fn package(body: &str, master: &str) -> Vec<u8> {
    let content = format!(
        "<office:document-content><office:body><office:text>{body}</office:text></office:body></office:document-content>"
    );
    let styles = format!(
        "<office:document-styles><office:master-styles><style:master-page style:name=\"Standard\">{master}</style:master-page></office:master-styles></office:document-styles>"
    );
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [("content.xml", content), ("styles.xml", styles)] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn comments_headers_and_inline_pictures() {
    let body = "<text:p>Before<office:annotation><dc:creator>Ann</dc:creator>\
                <dc:date>2020-01-01T00:00:00</dc:date><text:p>Check this</text:p>\
                </office:annotation> after.</text:p>\
                <text:p><draw:frame><draw:image><office:binary-data>iVBORw0KGgo=\
                </office:binary-data></draw:image></draw:frame></text:p>\
                <text:p><draw:frame><draw:image xlink:href=\"Pictures/x.png\"/></draw:frame></text:p>";
    let master = "<style:header><text:p>Top line</text:p></style:header>\
                  <style:footer><text:p>Page <text:page-number>7</text:page-number></text:p></style:footer>";
    let file = package(body, master);

    let md = odf::to_markdown_from_bytes(&file, "a.odt").unwrap();
    assert!(md.starts_with("> Top line\n\nBefore after."), "{md}");
    assert!(
        md.ends_with("> Page\n\n> **Comment (Ann):** Check this"),
        "{md}"
    );
    assert!(!md.contains("iVBOR") && !md.contains("2020-01-01"), "{md}");
    assert_eq!(md.matches("![](").count(), 2, "{md}");
    let (same, images) = odf::to_markdown_with_images_from_bytes(&file, "a.odt").unwrap();
    assert_eq!((same, images.len()), (md.clone(), 1));

    let doc = odf::to_document_from_bytes(&file, "a.odt").unwrap();
    assert_eq!(chunks_rs::render_markdown(&doc.to_json()).unwrap(), md);
    assert_eq!(doc.annotations.comments[0].text, "Check this");
    assert_eq!(doc.annotations.headers[0].text, "Top line");
    for mode in ["default", "sentence"] {
        let chunks = odf::chunk_from_bytes(&file, "a.odt", mode, 3, 0, 3, 10).unwrap();
        assert!(chunks.iter().all(|c| !c.content.contains("Check this")));
        assert_eq!(
            chunks[0].metadata["header_text"].as_str(),
            (mode == "default").then_some("Top line")
        );
        let again = odf::chunk_document(&doc, mode, 3, 0, 3, 10).unwrap();
        assert_eq!(chunks, again);
    }
}

#[test]
fn a_presentations_image_chunks_name_their_slide() {
    let picture = "<draw:frame><draw:image xlink:href=\"Pictures/x.png\"/>\
                   <svg:title>A chart</svg:title></draw:frame>";
    let content = format!(
        "<office:document-content><office:body><office:presentation>\
         <draw:page><draw:frame><draw:text-box><text:p>One</text:p></draw:text-box></draw:frame></draw:page>\
         <draw:page>{picture}</draw:page>\
         </office:presentation></office:body></office:document-content>"
    );
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("content.xml", content.as_bytes()),
        ("Pictures/x.png", b"\x89PNG\r\n\x1a\nx"),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    let file = zip.finish().unwrap().into_inner();

    let (chunks, images) =
        odf::chunk_with_images_from_bytes(&file, "a.odp", "default", 3, 1, 5, 3).unwrap();
    let image = &chunks[0];
    assert_eq!(image.content_type, "image");
    assert_eq!(
        image.metadata,
        serde_json::json!({
            "image_name": images[0].0,
            "slide_number": 2,
            "alt_text": "A chart",
            "document_metadata": { "source_type": "odp", "total_slides": 2 },
        })
    );
}
