//! What `get_markdown` writes for Word, from the file and from its JSON.

use std::io::{Cursor, Write};

use chunks_rs::formats::docx;

const NS: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
    xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
    xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" \
    xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"";

fn zipped(parts: &[(&str, String)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in parts {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// A package with links `a` and `b`, and footnote 1.
fn package(body: &str, numbering: &str) -> Vec<u8> {
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let link = |id: &str, to: &str| {
        format!("<Relationship Id=\"{id}\" Type=\"{rel}/hyperlink\" Target=\"{to}\" TargetMode=\"External\"/>")
    };
    zipped(&[
        ("word/document.xml", format!("<w:document {NS}><w:body>{body}</w:body></w:document>")),
        ("word/numbering.xml", format!("<w:numbering {NS}>{numbering}</w:numbering>")),
        (
            "word/footnotes.xml",
            format!("<w:footnotes {NS}><w:footnote w:id=\"1\"><w:p><w:r><w:t>Note one.</w:t></w:r></w:p></w:footnote></w:footnotes>"),
        ),
        (
            "word/_rels/document.xml.rels",
            format!(
                "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{}{}</Relationships>",
                link("a", "https://example.com/here"),
                link("b", "https://example.com/two")
            ),
        ),
    ])
}

/// The markdown, which the JSON must give too, as it must give the chunks.
fn markdown(file: &[u8]) -> String {
    let md = docx::to_markdown_from_bytes(file).unwrap();
    let doc = docx::to_document_from_bytes(file).unwrap();
    let json = doc.to_json();
    let again = chunks_rs::render_markdown(&json).unwrap();
    assert_eq!(again, md, "{json}");
    for mode in [
        "default",
        "structural",
        "section",
        "semantic",
        "sentence",
        "page_aware",
        "sliding_window",
    ] {
        let direct = docx::chunk_from_bytes(file, mode, 3, 0, 3, 10).unwrap();
        let from = docx::chunk_document(&doc, mode, 3, 0, 3, 10).unwrap();
        assert_eq!(direct, from, "{mode} {json}");
    }
    md
}

fn t(text: &str) -> String {
    format!("<w:t xml:space=\"preserve\">{text}</w:t>")
}

fn r(text: &str) -> String {
    format!("<w:r>{}</w:r>", t(text))
}

fn p(inner: &str) -> String {
    format!("<w:p>{inner}</w:p>")
}

fn link(id: &str, inner: &str) -> String {
    format!("<w:hyperlink r:id=\"{id}\">{inner}</w:hyperlink>")
}

const HERE: &str = "[here](https://example.com/here)";
const NOTE_REF: &str = "<w:r><w:footnoteReference w:id=\"1\"/></w:r>";
const BREAK: &str = "<w:r><w:br/></w:r>";

#[test]
fn links_are_written_where_they_are() {
    // The same words and target twice, and words that are in an earlier URL.
    let body = p(&[
        r("here, "),
        link("a", &r("here")),
        r(" and "),
        link("a", &r("here")),
        r(" or "),
        link("b", &r("example")),
    ]
    .concat());
    assert_eq!(
        markdown(&package(&body, "")),
        format!("here, {HERE} and {HERE} or [example](https://example.com/two)")
    );
    // Bold, part bold, after a note mark and an escape, on a later line.
    let bold = |s: &str| format!("<w:r><w:rPr><w:b/></w:rPr>{}</w:r>", t(s));
    let body = p(&[
        r("# *x*"),
        NOTE_REF.into(),
        link("a", &bold("here")),
        r(" "),
        link("a", &(bold("he") + &r("re"))),
        BREAK.into(),
        r("then "),
        link("a", &r("here")),
    ]
    .concat());
    let md = markdown(&package(&body, ""));
    assert!(
        md.starts_with(&format!(
            "\\# *x*[^1]**{HERE}** [**he**re](https://example.com/here)"
        )),
        "{md}"
    );
    assert!(md.contains(&format!("then {HERE}")), "{md}");
}

/// Level 0 is `%1.`, level 1 `%2.`, both decimal.
fn numbering() -> String {
    let level = |i: u8| {
        format!(
            "<w:lvl w:ilvl=\"{i}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"%{}.\"/></w:lvl>",
            i + 1
        )
    };
    format!(
        "<w:abstractNum w:abstractNumId=\"0\">{}{}</w:abstractNum><w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num>",
        level(0),
        level(1)
    )
}

fn item(level: u8, inner: &str) -> String {
    p(&format!(
        "<w:pPr><w:numPr><w:ilvl w:val=\"{level}\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr>{inner}"
    ))
}

const PICTURE: &str = "<w:r><w:drawing><wp:inline><wp:docPr id=\"1\" name=\"o\" descr=\"cat\"/><a:graphic><a:graphicData/></a:graphic></wp:inline></w:drawing></w:r>";

#[test]
fn a_list_item_with_a_picture_keeps_its_number() {
    let body = [
        item(0, &r("one")),
        item(0, &(r("two") + PICTURE)),
        item(0, PICTURE),
        item(0, &r("four")),
    ]
    .concat();
    assert_eq!(
        markdown(&package(&body, &numbering())),
        "1. one\n2. two\n\n   [Image: cat]\n3. [Image: cat]\n4. four"
    );
}

#[test]
fn a_number_of_two_levels_is_written_as_it_is_printed() {
    let lvl = |i: u8, start: u8, text: &str| {
        format!("<w:lvl w:ilvl=\"{i}\"><w:start w:val=\"{start}\"/><w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"{text}\"/></w:lvl>")
    };
    let numbering = format!(
        "<w:abstractNum w:abstractNumId=\"0\">{}{}</w:abstractNum><w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num>",
        lvl(0, 10, "%1."),
        lvl(1, 48, "%1.%2.")
    );
    let body = [item(0, &r("Parent")), item(1, &r("Child"))].concat();
    assert_eq!(
        markdown(&package(&body, &numbering)),
        "10. Parent\n    - 10.48. Child"
    );
}

#[test]
fn rtf_writes_a_number_of_two_levels_too() {
    let file = br"{\rtf1\ansi {\listtext 10.\tab}Parent\par {\listtext 10.48.\tab}Child\par}";
    let md = chunks_rs::get_markdown_from_bytes(file, "a.rtf").unwrap();
    assert!(md.contains("- 10.48. Child"), "{md:?}");
    let json = chunks_rs::get_json_from_bytes(file, "a.rtf").unwrap();
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), md);
    let chunks = chunks_rs::get_chunks_from_bytes(file, "a.rtf", "default", 3, 0, 3, 10).unwrap();
    let text: String = chunks.iter().map(|c| c.content.as_str()).collect();
    assert_eq!(text.matches("10.48.").count(), 1, "{text:?}");
}

#[test]
fn odt_writes_a_number_of_two_levels_too() {
    let ns = "xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
        xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\"";
    let content = format!(
        "<office:document-content {ns}><office:automatic-styles><text:list-style xmlns:style=\"s\" style:name=\"L\">\
         <text:list-level-style-number text:level=\"1\" style:num-format=\"1\" style:num-suffix=\".\" text:start-value=\"10\"/>\
         <text:list-level-style-number text:level=\"2\" style:num-format=\"1\" style:num-suffix=\".\" text:display-levels=\"2\"/>\
         </text:list-style></office:automatic-styles><office:body><office:text>\
         <text:list text:style-name=\"L\"><text:list-item><text:p>Parent</text:p><text:list><text:list-item><text:p>Child</text:p>\
         </text:list-item></text:list></text:list-item></text:list>\
         <text:p>Between.</text:p>\
         <text:list text:style-name=\"L\" text:continue-numbering=\"true\"><text:list-item><text:list><text:list-item><text:p>Later</text:p>\
         </text:list-item></text:list></text:list-item></text:list>\
         </office:text></office:body></office:document-content>"
    );
    let file = zipped(&[
        ("mimetype", "application/vnd.oasis.opendocument.text".into()),
        ("content.xml", content.clone()),
    ]);
    let md = chunks_rs::get_markdown_from_bytes(&file, "a.odt").unwrap();
    assert!(md.contains("- 10.1. Child"), "{md:?}");
    let json = chunks_rs::get_json_from_bytes(&file, "a.odt").unwrap();
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), md);
    let chunks = chunks_rs::get_chunks_from_bytes(&file, "a.odt", "default", 3, 0, 3, 10).unwrap();
    let text: String = chunks.iter().map(|c| c.content.as_str()).collect();
    assert_eq!(text.matches("10.1.").count(), 1, "{text:?}");
    let again = chunks_rs::chunk_document(&json, "default", 3, 0, 3, 10).unwrap();
    assert_eq!(chunks, again);

    // A level of its own, after the paragraph that broke the list off.
    let file = zipped(&[
        ("mimetype", "application/vnd.oasis.opendocument.text".into()),
        (
            "content.xml",
            content.replace(" text:display-levels=\"2\"", ""),
        ),
    ]);
    let md = chunks_rs::get_markdown_from_bytes(&file, "a.odt").unwrap();
    assert!(md.contains("Between.\n\n   "), "{md:?}");
    let json = chunks_rs::get_json_from_bytes(&file, "a.odt").unwrap();
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), md);
}

#[test]
fn a_line_break_stays_in_its_paragraph() {
    let body = p(&[
        r("one"),
        BREAK.into(),
        r("# two"),
        BREAK.into(),
        NOTE_REF.into(),
        r("three"),
    ]
    .concat())
        + &p(&(r("a") + PICTURE + BREAK + &r("b")));
    assert!(
        markdown(&package(&body, ""))
            .starts_with("one  \n\\# two  \n[^1]three\n\na  \nb\n\n[Image: cat]"),
        "{}",
        markdown(&package(&body, ""))
    );
}

#[test]
fn a_nested_item_after_a_paragraph_stays_nested() {
    let body = [
        item(0, &r("top")),
        item(1, &r("sub one")),
        p(&r("between")),
        item(1, &r("sub two")),
        item(1, &r("sub three")),
        item(0, &r("top two")),
    ]
    .concat();
    assert_eq!(
        markdown(&package(&body, &numbering())),
        "1. top\n   1. sub one\n\nbetween\n\n   2. sub two\n   3. sub three\n2. top two"
    );
    // Nothing above it: at the margin.
    let body = [p(&r("intro")), item(1, &r("sub"))].concat();
    assert_eq!(markdown(&package(&body, &numbering())), "intro\n\n1. sub");
}

#[test]
fn a_note_referred_to_from_a_paragraph_of_its_own_is_kept() {
    let heading = |s: &str| {
        p(&format!(
            "<w:pPr><w:pStyle w:val=\"Heading1\"/></w:pPr>{}",
            r(s)
        ))
    };
    let bodies = [
        p(&r("anchor")) + &p(NOTE_REF),
        p(NOTE_REF) + &p(&r("anchor")),
        heading("anchor") + &p(NOTE_REF),
        p(&r("anchor")) + &p(PICTURE) + &p(NOTE_REF),
        p(&r("anchor")) + &item(0, NOTE_REF),
    ];
    for body in bodies {
        let file = package(&body, &numbering());
        let md = markdown(&file);
        assert!(
            md.contains("[^1]\n") && md.ends_with("[^1]: Note one."),
            "{md:?}"
        );
        for mode in ["default", "structural"] {
            let chunks = docx::chunk_from_bytes(&file, mode, 3, 0, 3, 10).unwrap();
            let held: Vec<_> = chunks
                .iter()
                .filter(|c| c.metadata["footnotes"].to_string().contains("Note one."))
                .collect();
            assert_eq!(held.len(), 1, "{mode} {body} {chunks:?}");
            assert!(
                held[0].content.contains("anchor"),
                "{mode} {body} {chunks:?}"
            );
        }
    }
}

#[test]
fn a_number_the_marker_does_not_say_is_in_the_json() {
    // A level text with digits of its own, and a bullet that is a letter.
    let numbering = "<w:abstractNum w:abstractNumId=\"0\">\
        <w:lvl w:ilvl=\"0\"><w:start w:val=\"1\"/><w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"%1 (2019)\"/></w:lvl>\
        <w:lvl w:ilvl=\"1\"><w:numFmt w:val=\"bullet\"/><w:lvlText w:val=\"v\"/></w:lvl>\
        </w:abstractNum><w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num>";
    let body = [item(0, &r("one")), item(1, &r("dot")), item(0, &r("two"))].concat();
    assert_eq!(
        markdown(&package(&body, numbering)),
        "1. one\n   - dot\n2. two"
    );
    // Nothing is added where the marker says it.
    let body = item(0, &r("one"));
    let doc = docx::to_document_from_bytes(&package(&body, &self::numbering())).unwrap();
    assert!(!doc.to_json().contains("\"number\""), "{}", doc.to_json());
}

#[test]
fn a_heading_ends_what_an_item_can_be_under() {
    let heading =
        "<w:p><w:pPr><w:pStyle w:val=\"Heading1\"/></w:pPr><w:r><w:t>Next</w:t></w:r></w:p>";
    let body = [item(0, &r("top")), heading.into(), item(1, &r("deep"))].concat();
    let md = markdown(&package(&body, &numbering()));
    assert!(
        md.ends_with("# Next\n\n1. deep") || md.ends_with("# Next\n\n- deep"),
        "{md:?}"
    );
}

#[test]
fn a_drop_cap_and_its_paragraph_keep_their_links_and_notes() {
    let cap = format!(
        "<w:p><w:pPr><w:framePr w:dropCap=\"drop\" w:lines=\"3\"/></w:pPr>{}{NOTE_REF}</w:p>",
        link("a", &r("O"))
    );
    let body = cap + &p(&[r("ne "), link("b", &r("two"))].concat());
    assert_eq!(
        markdown(&package(&body, "")),
        "[O](https://example.com/here)[^1]ne [two](https://example.com/two)\n\n---\n\n[^1]: Note one."
    );
}
