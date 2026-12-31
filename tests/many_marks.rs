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

/// Comments that are never closed cover every paragraph after them.
#[test]
fn many_open_comments_in_a_docx() {
    let starts = |ids: std::ops::Range<usize>| -> String {
        ids.map(|id| format!("<w:commentRangeStart w:id=\"{id}\"/>"))
            .collect()
    };
    let count = 20_000;
    let body = format!(
        "<w:p>{}<w:r><w:t>a</w:t></w:r></w:p>{}",
        starts(0..count),
        "<w:p><w:r><w:t>b</w:t></w:r></w:p>".repeat(count)
    );
    let comments: String = (0..count)
        .map(|id| {
            format!("<w:comment w:id=\"{id}\"><w:p><w:r><w:t>n</w:t></w:r></w:p></w:comment>")
        })
        .collect();
    let data = package(&[
        (
            "word/document.xml",
            &format!("<w:document xmlns:w=\"w\"><w:body>{body}</w:body></w:document>"),
        ),
        (
            "word/comments.xml",
            &format!("<w:comments xmlns:w=\"w\">{comments}</w:comments>"),
        ),
    ]);
    let t = Instant::now();
    let json = chunks_rs::get_json_from_bytes(&data, "a.docx").unwrap();
    in_time("docx comments", t);
    // Each comment still names the paragraph it starts in; the document has a
    // "blocks" too.
    assert_eq!(json.matches("\"blocks\":[").count(), count + 1);
    assert!(json.len() < 64 << 20, "{} bytes", json.len());
}

/// The control around many paragraphs is not copied to each without end.
#[test]
fn a_long_control_name_around_many_paragraphs_in_a_docx() {
    let long = "x".repeat(1 << 20);
    let paragraphs = "<w:p><w:r><w:t>b</w:t></w:r></w:p>".repeat(20_000);
    let document = format!(
        "<w:document xmlns:w=\"w\"><w:body><w:sdt><w:sdtPr><w:alias w:val=\"{long}\"/></w:sdtPr>\
         <w:sdtContent>{paragraphs}</w:sdtContent></w:sdt></w:body></w:document>"
    );
    let data = package(&[("word/document.xml", &document)]);
    let t = Instant::now();
    let json = chunks_rs::get_json_from_bytes(&data, "a.docx").unwrap();
    in_time("docx control", t);
    assert!(json.len() < 64 << 20, "{} bytes", json.len());
}

/// Every surface of one file whose long `value` sits among many small pieces:
/// each stays in proportion, and the structured document gives the same
/// chunks and markdown.
fn stays_small(name: &str, data: &[u8], modes: &[&str], most: usize) {
    let t = Instant::now();
    let markdown = chunks_rs::get_markdown_from_bytes(data, name).unwrap();
    assert!(markdown.len() < most, "markdown of {}", markdown.len());
    let json = chunks_rs::get_json_from_bytes(data, name).unwrap();
    assert!(json.len() < most, "JSON of {}", json.len());
    assert!(chunks_rs::render_markdown(&json).unwrap() == markdown);
    for mode in modes {
        let chunks = chunks_rs::get_chunks_from_bytes(data, name, mode, 3, 1, 5, 3).unwrap();
        let size: usize = chunks
            .iter()
            .map(|c| c.content.len() + c.metadata.to_string().len())
            .sum();
        assert!(size < most, "{mode}: {size}");
        let again = chunks_rs::chunk_document(&json, mode, 3, 1, 5, 3).unwrap();
        assert!(
            chunks.len() == again.len()
                && chunks
                    .iter()
                    .zip(&again)
                    .all(|(a, b)| a.content == b.content && a.metadata == b.metadata),
            "{mode}: from the document"
        );
    }
    in_time(name, t);
}

const LONG: usize = 1 << 20;

fn rels(kind: &str, target: &str) -> String {
    format!(
        "<Relationships><Relationship Id=\"l\" \
         Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}\" \
         Target=\"{target}\" TargetMode=\"External\"/></Relationships>"
    )
}

fn docx_of(body: &str, part: (&str, &str)) -> Vec<u8> {
    let body =
        format!("<w:document xmlns:w=\"w\" xmlns:r=\"r\"><w:body>{body}</w:body></w:document>");
    package(&[("word/document.xml", &body), part])
}

/// Runs that differ, so each is a span of its own.
fn runs() -> String {
    "<w:r><w:rPr><w:b/></w:rPr><w:t>a </w:t></w:r><w:r><w:t>b </w:t></w:r>".repeat(5_000)
}

#[test]
fn many_links_in_one_paragraph_of_a_docx() {
    let link = "<w:hyperlink r:id=\"l\"><w:r><w:t>a</w:t></w:r></w:hyperlink><w:r><w:rPr><w:b/></w:rPr><w:t>b </w:t></w:r>";
    let rels = rels("hyperlink", "http://a/");
    let data = docx_of(
        &format!("<w:p>{}</w:p>", link.repeat(50_000)),
        ("word/_rels/document.xml.rels", &rels),
    );
    let t = Instant::now();
    let md = chunks_rs::get_markdown_from_bytes(&data, "a.docx").unwrap();
    in_time("docx links", t);
    assert_eq!(md.matches("[a](http://a/)").count(), 50_000);
}

#[test]
fn a_long_link_target_over_many_runs_in_a_docx() {
    let url = format!("http://a/{}", "x".repeat(LONG));
    let paragraph = format!(
        "<w:p><w:hyperlink r:id=\"l\">{}</w:hyperlink></w:p>",
        runs()
    );
    let paragraphs =
        "<w:p><w:hyperlink r:id=\"l\"><w:r><w:t>c</w:t></w:r></w:hyperlink></w:p>".repeat(5_000);
    let data = docx_of(
        &(paragraph + &paragraphs),
        ("word/_rels/document.xml.rels", &rels("hyperlink", &url)),
    );
    stays_small("a.docx", &data, &["default"], 64 << 20);

    // An anchor and a field's target, which only the document carries.
    let long = "x".repeat(LONG);
    for body in [
        format!(
            "<w:p><w:hyperlink w:anchor=\"{long}\">{}</w:hyperlink></w:p>",
            runs()
        ),
        format!(
            "<w:p><w:fldSimple w:instr=\"HYPERLINK &quot;{long}&quot;\">{}</w:fldSimple></w:p>",
            runs()
        ),
    ] {
        let data = docx_of(&body, ("word/_rels/none", ""));
        stays_small("a.docx", &data, &[], 64 << 20);
    }
}

#[test]
fn a_long_heading_style_and_list_marker_in_a_docx() {
    let paragraphs = |properties: &str| {
        format!("<w:p><w:pPr>{properties}</w:pPr><w:r><w:t>It has words.</w:t></w:r></w:p>")
            .repeat(2_000)
    };
    // A heading that long names every chunk under it.
    let styles = "<w:styles xmlns:w=\"w\"><w:style w:type=\"paragraph\" w:styleId=\"H\">\
                  <w:name w:val=\"heading 1\"/></w:style></w:styles>";
    let heading = "word ".repeat(LONG / 5);
    let body = format!(
        "<w:p><w:pPr><w:pStyle w:val=\"H\"/></w:pPr><w:r><w:t>{heading}</w:t></w:r></w:p>{}",
        paragraphs("")
    );
    let data = docx_of(&body, ("word/styles.xml", styles));
    let modes = ["default", "section", "semantic", "page_aware"];
    stays_small("a.docx", &data, &modes, 64 << 20);
    let chunks = chunks_rs::get_chunks_from_bytes(&data, "a.docx", "default", 3, 1, 5, 3).unwrap();
    assert!(chunks
        .iter()
        .any(|c| c.metadata["metadata_truncated"] == true));

    let long = "x".repeat(LONG);
    let styles = styles.replace("heading 1", &long);
    let data = docx_of(
        &paragraphs("<w:pStyle w:val=\"H\"/>"),
        ("word/styles.xml", &styles),
    );
    stays_small("a.docx", &data, &["default"], 64 << 20);

    let numbering = format!(
        "<w:numbering xmlns:w=\"w\"><w:abstractNum w:abstractNumId=\"0\"><w:lvl w:ilvl=\"0\">\
         <w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"{long}%1\"/></w:lvl></w:abstractNum>\
         <w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num></w:numbering>"
    );
    let data = docx_of(
        &paragraphs("<w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr>"),
        ("word/numbering.xml", &numbering),
    );
    stays_small("a.docx", &data, &["semantic"], 64 << 20);
}

fn pptx_of(slides: &[String], rel: &str, after: &str) -> Vec<u8> {
    let ids: String = (0..slides.len())
        .map(|i| format!("<p:sldId id=\"{}\" r:id=\"s{i}\"/>", 256 + i))
        .collect();
    let presentation = format!(
        "<p:presentation xmlns:p=\"p\" xmlns:r=\"r\"><p:sldIdLst>{ids}</p:sldIdLst>{after}\
         </p:presentation>"
    );
    let rels_of_all: String = (0..slides.len())
        .map(|i| {
            format!(
                "<Relationship Id=\"s{i}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{}.xml\"/>",
                i + 1
            )
        })
        .collect();
    let mut parts = vec![
        ("ppt/presentation.xml".to_string(), presentation),
        (
            "ppt/_rels/presentation.xml.rels".to_string(),
            format!("<Relationships>{rels_of_all}</Relationships>"),
        ),
    ];
    for (i, shapes) in slides.iter().enumerate() {
        parts.push((
            format!("ppt/slides/slide{}.xml", i + 1),
            format!(
                "<p:sld xmlns:p=\"p\" xmlns:a=\"a\" xmlns:r=\"r\"><p:cSld><p:spTree>{shapes}\
                 </p:spTree></p:cSld></p:sld>"
            ),
        ));
        parts.push((
            format!("ppt/slides/_rels/slide{}.xml.rels", i + 1),
            rel.to_string(),
        ));
    }
    let parts: Vec<_> = parts
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    package(&parts)
}

#[test]
fn a_long_link_title_and_section_name_in_a_pptx() {
    let shape = |ph: &str, body: &str| {
        format!(
            "<p:sp><p:nvSpPr><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:txBody>{body}</p:txBody></p:sp>"
        )
    };
    let text = |t: &str| format!("<a:p><a:r><a:t>{t}</a:t></a:r></a:p>");
    let linked = "<a:p><a:r><a:rPr><a:hlinkClick r:id=\"l\"/></a:rPr><a:t>a</a:t></a:r></a:p>";
    let url = format!("http://a/{}", "x".repeat(LONG));
    let data = pptx_of(
        &[shape("", &linked.repeat(5_000))],
        &rels("hyperlink", &url),
        "",
    );
    stays_small("a.pptx", &data, &["default"], 64 << 20);

    let title = shape("<p:ph type=\"title\"/>", &text(&"word ".repeat(LONG / 5)));
    let data = pptx_of(
        &[title + &shape("", &text("It has words.").repeat(2_000))],
        "<Relationships/>",
        "",
    );
    let modes = ["default", "section", "semantic"];
    stays_small("a.pptx", &data, &modes, 64 << 20);

    let ids: String = (0..300)
        .map(|i| format!("<p14:sldId id=\"{}\"/>", 256 + i))
        .collect();
    let section = format!(
        "<p:extLst><p:ext><p14:sectionLst xmlns:p14=\"p14\"><p14:section name=\"{}\" id=\"a\">\
         <p14:sldIdLst>{ids}</p14:sldIdLst></p14:section></p14:sectionLst></p:ext></p:extLst>",
        "x".repeat(LONG)
    );
    let slides = vec![shape("", &text("It has words.")); 300];
    let data = pptx_of(&slides, "<Relationships/>", &section);
    let modes = ["default", "section", "semantic"];
    stays_small("a.pptx", &data, &modes, 64 << 20);
}

/// A title, an address list and a book's contents list are in every chunk.
#[test]
fn a_long_name_or_list_in_every_chunk() {
    let lines = "It has words.\n\n".repeat(5_000);
    let long = "x".repeat(LONG);
    let title = format!("Subject: {long}\nFrom: {long} <a@b>\n\n{lines}");
    let to = format!("To: {}a@b\n\n{lines}", "a@b,\n ".repeat(20_000));
    for (name, data) in [
        ("a.eml", title),
        ("a.eml", to),
        (
            "a.mbox",
            format!("From a@b Mon Jan  1 00:00:00 2024\nSubject: {long}\n\n{lines}"),
        ),
        (
            "a.rtf",
            format!(
                "{{\\rtf1 {{\\info{{\\title {long}}}}}{}}}",
                "It has words.\\par ".repeat(5_000)
            ),
        ),
    ] {
        let t = Instant::now();
        let chunks =
            chunks_rs::get_chunks_from_bytes(data.as_bytes(), name, "sentence", 3, 1, 1, 3)
                .unwrap();
        in_time(name, t);
        let size: usize = chunks.iter().map(|c| c.metadata.to_string().len()).sum();
        assert!(size < 600 << 20, "{name}: {size}");
        assert!(chunks
            .iter()
            .any(|c| c.metadata["metadata_truncated"] == true));
    }

    let contents = "<navPoint><navLabel><text>chapter</text></navLabel>\
                    <content src=\"a.xhtml\"/></navPoint>"
        .repeat(10_000);
    let data = package(&[
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            "<container><rootfiles><rootfile full-path=\"c.opf\"/></rootfiles></container>",
        ),
        (
            "c.opf",
            "<package><metadata/><manifest>\
             <item id=\"a\" href=\"a.xhtml\" media-type=\"application/xhtml+xml\"/>\
             <item id=\"n\" href=\"n.ncx\" media-type=\"application/x-dtbncx+xml\"/></manifest>\
             <spine toc=\"n\"><itemref idref=\"a\"/></spine></package>",
        ),
        ("n.ncx", &format!("<ncx><navMap>{contents}</navMap></ncx>")),
        (
            "a.xhtml",
            &format!(
                "<html><body>{}</body></html>",
                "<p>It has words.</p>".repeat(5_000)
            ),
        ),
    ]);
    let t = Instant::now();
    let chunks = chunks_rs::get_chunks_from_bytes(&data, "a.epub", "sentence", 3, 1, 1, 3).unwrap();
    in_time("epub", t);
    let listed = |c: &chunks_rs::Chunk| {
        c.metadata["document_metadata"]["toc"]
            .as_array()
            .unwrap()
            .len()
    };
    assert!(chunks.iter().all(|c| listed(c) < 1_000));
}

/// The language named once is written around every code cell.
#[test]
fn a_long_language_name_in_a_notebook() {
    let cell = "{\"cell_type\":\"code\",\"metadata\":{},\"outputs\":[],\"source\":\"x = 1\"}";
    let data = format!(
        "{{\"nbformat\":4,\"nbformat_minor\":5,\"metadata\":{{\"language_info\":{{\"name\":\"{}\"}}}},\
         \"cells\":[{}]}}",
        "x".repeat(LONG),
        vec![cell; 5_000].join(",")
    );
    stays_small("a.ipynb", data.as_bytes(), &["default"], 64 << 20);
}

#[test]
fn a_docx_whose_links_cannot_be_read_still_gives_its_text() {
    let rels = " ".repeat(11 << 20);
    let data = docx_of(
        "<w:p><w:r><w:t>Body</w:t></w:r></w:p>",
        ("word/_rels/document.xml.rels", &rels),
    );
    let json = chunks_rs::get_json_from_bytes(&data, "a.docx").unwrap();
    assert!(json.contains("Body"));
    let chunks = chunks_rs::get_chunks_from_bytes(&data, "a.docx", "semantic", 3, 1, 3, 15);
    assert_eq!(chunks.unwrap()[0].content, "Body");
}
