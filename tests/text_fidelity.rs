//! Text a document shows is text its chunks, markdown and JSON hold: nothing
//! read as markup that is not, nothing run together, no value moved.

use chunks_rs::{
    chunk_document, get_chunks_from_bytes, get_json_from_bytes, get_markdown_from_bytes,
};
use std::io::Write;

const MODES: [&str; 7] = [
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

fn chunks(data: &[u8], name: &str, mode: &str) -> Vec<chunks_rs::Chunk> {
    get_chunks_from_bytes(data, name, mode, 3, 1, 3, 15).unwrap()
}

fn text(data: &[u8], name: &str) -> String {
    let all: Vec<String> = chunks(data, name, "default")
        .into_iter()
        .map(|c| c.content)
        .collect();
    all.join("\n")
}

fn zip(parts: &[(&str, String)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in parts {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn rels(items: &[(&str, &str, &str)]) -> String {
    let rows: String = items
        .iter()
        .map(|(id, kind, to)| {
            format!(r#"<Relationship Id="{id}" Type="{REL}/{kind}" Target="{to}"/>"#)
        })
        .collect();
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rows}</Relationships>"#
    )
}

fn docx(body: &str, more: &[(&str, String)]) -> Vec<u8> {
    let w = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    let mut parts = vec![
        (
            "_rels/.rels",
            rels(&[("rId1", "officeDocument", "word/document.xml")]),
        ),
        (
            "word/document.xml",
            format!(r#"<w:document {w} xmlns:r="{REL}"><w:body>{body}</w:body></w:document>"#),
        ),
    ];
    parts.extend(more.iter().map(|(n, b)| (*n, b.replace("{w}", w))));
    zip(&parts)
}

fn pptx(shapes: &str) -> Vec<u8> {
    let ns = format!(
        r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="{REL}""#
    );
    zip(&[
        (
            "_rels/.rels",
            rels(&[("rId1", "officeDocument", "ppt/presentation.xml")]),
        ),
        (
            "ppt/presentation.xml",
            format!(
                r#"<p:presentation {ns}><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst></p:presentation>"#
            ),
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            rels(&[("rId1", "slide", "slides/slide1.xml")]),
        ),
        (
            "ppt/slides/slide1.xml",
            format!(r#"<p:sld {ns}><p:cSld><p:spTree>{shapes}</p:spTree></p:cSld></p:sld>"#),
        ),
    ])
}

fn same_from_json(data: &[u8], name: &str) {
    let json = get_json_from_bytes(data, name).unwrap();
    for mode in MODES {
        let file = serde_json::to_value(chunks(data, name, mode)).unwrap();
        let doc = chunk_document(&json, mode, 3, 1, 3, 15).unwrap();
        assert_eq!(serde_json::to_value(doc).unwrap(), file, "{name} {mode}");
    }
}

const LITERAL: &str =
    r"M*A*S*H __init__ List<String> arr[0] see [12] a ~~b~~ `x` 5 * 3 C:\new\dir x<y id_";

#[test]
fn characters_that_look_like_markup_are_kept() {
    let html = LITERAL.replace('<', "&lt;").replace('>', "&gt;");
    let rtf = LITERAL.replace('\\', r"\\");
    let files = [
        ("a.html", format!("<p>{html}</p>")),
        ("a.rtf", format!(r"{{\rtf1\ansi {rtf}\par}}")),
        ("a.json", serde_json::json!([{ "k": LITERAL }]).to_string()),
        (
            "a.eml",
            format!("From: a@b.c\nSubject: s\nContent-Type: text/plain\n\n{LITERAL}\n"),
        ),
    ];
    for (name, body) in files {
        assert!(
            text(body.as_bytes(), name).contains(LITERAL),
            "{name}: {}",
            text(body.as_bytes(), name)
        );
        same_from_json(body.as_bytes(), name);
    }
}

#[test]
fn an_html_email_is_read_as_html() {
    let eml = "From: a@b.c\nSubject: hi\nContent-Type: text/html\n\n<h1>Hello\nAnn</h1><p>Thanks</p><ul><li>one\ntwo</li></ul>";
    let md = get_markdown_from_bytes(eml.as_bytes(), "a.eml").unwrap();
    assert!(md.contains("# Hello Ann\n\nThanks\n\n- one two"), "{md:?}");
}

#[test]
fn enriched_mail_shows_its_words_not_its_commands() {
    let body = "<Bold>Hi</Bold> <Color><Param>red</Param>all</Color>, 3 << 4 < 5";
    let mail = |kind: &str| format!("From: a@b.c\nSubject: s\nContent-Type: {kind}\n\n{body}\n");
    let read = |kind: &str| text(mail(kind).as_bytes(), "a.eml");
    assert!(read("text/enriched").contains("Hi all, 3 < 4 < 5"));
    assert!(read("text/plain").contains(body));
}

#[test]
fn a_line_break_in_html_source_ends_no_item_row_or_heading() {
    let html = "<h2>A\nb</h2><ul><li>x\ny<br>z<ul><li>in</li></ul></li></ul>\
        <table><tr><th>p\nq</th><td><div>5</div><div>6</div></td></tr></table>";
    assert_eq!(
        text(html.as_bytes(), "a.html"),
        "A b\nx y z\n  in\np q | 5 6"
    );
}

#[test]
fn html_table_values_stay_in_their_column() {
    let html = "<table><tr><td>Region</td><th>Q1</th><td>Q2</td><td></td></tr>\
        <tr><td></td><td/><td>7</td></tr><tr><td colspan=\"2\">all</td><td>8</td></tr>\
        <tr><td rowspan=2>N</td><td>1</td><td>2</td></tr><tr><td>3</td><td>4</td></tr></table>";
    assert_eq!(
        text(html.as_bytes(), "a.html"),
        "Region | Q1 | Q2\n |  | 7\nall |  | 8\nN | 1 | 2\n | 3 | 4"
    );
    same_from_json(html.as_bytes(), "a.html");
}

#[test]
fn a_less_than_sign_opens_no_tag() {
    let html = "<p>3 < 4 and I <3 it, <a title=\"a > b\">link</a> end</></p>";
    assert_eq!(
        text(html.as_bytes(), "a.html"),
        "3 < 4 and I <3 it, link end"
    );
}

#[test]
fn a_csv_of_hash_lines_is_data() {
    let md = get_markdown_from_bytes(b"#ff0000,red\n#00ff00,green\n", "a.csv").unwrap();
    assert!(md.contains("| #ff0000 | red |"), "{md:?}");
}

#[test]
fn wrapped_lines_belong_to_their_list_item() {
    let j =
        get_json_from_bytes(b"- one\n  more\n    - in\n        - deep\n- two\n", "a.md").unwrap();
    assert_eq!(
        text(b"- one\n  more\n    - in\n- two\nlazy\n", "a.md"),
        "one more\n    in\ntwo lazy"
    );
    let j: serde_json::Value = serde_json::from_str(&j).unwrap();
    let items: Vec<_> = j["blocks"][0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["level"].as_u64().unwrap(), i["text"].as_str().unwrap()))
        .collect();
    assert_eq!(items, [(0, "one more"), (1, "in"), (2, "deep"), (0, "two")]);
}

#[test]
fn word_hyphens_notes_and_orphan_merged_cells_are_kept() {
    let body = r#"<w:p><w:r><w:t>555</w:t><w:noBreakHyphen/><w:t>1234</w:t><w:footnoteReference w:id="1"/></w:r></w:p>
        <w:tbl><w:tr><w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p><w:r><w:t>orphan</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#;
    let notes = r#"<w:footnotes {w}><w:footnote w:id="1"><w:p><w:r><w:t>first note</w:t></w:r></w:p></w:footnote></w:footnotes>"#;
    let f = docx(body, &[("word/footnotes.xml", notes.into())]);
    let all = chunks(&f, "a.docx", "default");
    assert!(all[0].content.contains("555\u{2011}1234"));
    assert_eq!(all[0].metadata["footnotes"][0]["text"], "first note");
    assert!(text(&f, "a.docx").contains("orphan"));
    same_from_json(&f, "a.docx");
}

#[test]
fn an_imported_part_reads_the_same_from_the_json() {
    let f = docx(
        r#"<w:p><w:r><w:t>Host</w:t></w:r></w:p><w:altChunk r:id="rId9"/>"#,
        &[
            (
                "word/_rels/document.xml.rels",
                rels(&[("rId9", "aFChunk", "in.txt")]),
            ),
            ("word/in.txt", "line one\nline  two\n\nnext * para".into()),
        ],
    );
    same_from_json(&f, "a.docx");
}

#[test]
fn a_title_over_an_empty_table_is_found_in_any_language() {
    for title in ["日日a", "Plain title"] {
        let f = pptx(&format!(
            r#"<p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp>
            <p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr><a:tc><a:txBody><a:p/></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#
        ));
        for mode in MODES {
            for c in chunks(&f, "a.pptx", mode) {
                assert!(c.content.contains(title));
                assert_eq!(
                    c.metadata["blocks"],
                    serde_json::json!([0]),
                    "{title} {mode}"
                );
            }
        }
        same_from_json(&f, "a.pptx");
    }
}

#[test]
fn moved_blocks_do_not_run_together() {
    for name in ["a.md", "a.txt"] {
        let j = get_json_from_bytes(b"First here.\n\nLast one.", name).unwrap();
        let mut j: serde_json::Value = serde_json::from_str(&j).unwrap();
        j["blocks"].as_array_mut().unwrap().reverse();
        let md = chunks_rs::render_markdown(&j.to_string()).unwrap();
        assert!(md.starts_with("Last one.\n\nFirst here."), "{md:?}");
    }
}

/// Chinese and Japanese put no space after a sentence: it still ends one, the
/// text is joined back as written, and a size cut falls on it.
#[test]
fn sentences_without_spaces_are_sentences() {
    let prose = "今天天气很好。".repeat(400);
    for name in ["a.txt", "a.md", "a.html"] {
        let get = |mode: &str| {
            chunks_rs::get_chunks_from_bytes(prose.as_bytes(), name, mode, 3, 1, 2, 15).unwrap()
        };
        let sentences = get("sentence");
        assert_eq!(sentences.len(), 200, "{name}");
        assert_eq!(
            sentences[0].content, "今天天气很好。今天天气很好。",
            "{name}"
        );
        let parts = get("default");
        assert!(parts.len() > 1, "{name}");
        assert!(parts.iter().all(|c| c.content.ends_with('。')), "{name}");
    }
}

/// A `sentence` chunk may span paragraphs, and then keeps the break between
/// them; a paragraph too long for one block is not broken by that.
#[test]
fn a_sentence_chunk_keeps_the_paragraph_break() {
    let prose = "First one. Second one.\n\nThird one. Fourth one.\n";
    for name in ["a.txt", "a.md"] {
        assert_eq!(
            chunks(prose.as_bytes(), name, "sentence")[0].content,
            "First one. Second one.\n\nThird one.",
            "{name}"
        );
        let long = "Word after word is written here. ".repeat(100);
        let got = chunks(long.as_bytes(), name, "sentence");
        assert!(got.iter().all(|c| !c.content.contains('\n')), "{name}");
    }
    let html = b"<p>First one. Second one.</p><p>Third one.</p>";
    assert_eq!(
        chunks(html, "a.html", "sentence")[0].content,
        "First one. Second one.\n\nThird one."
    );
}

/// A short line with no capitals is a heading in `.txt`, unless it ends as a
/// sentence does.
#[test]
fn a_question_stays_a_heading_and_a_statement_does_not() {
    let kind = |line: &str| {
        let text = format!("{line}\n\nProse under it, long enough to stand.\n");
        chunks(text.as_bytes(), "a.txt", "sentence")[0]
            .content_type
            .clone()
    };
    assert_eq!(kind("什么是统一码？"), "heading");
    assert_ne!(kind("今天天气很好。"), "heading");
}

/// A text/plain mail body: its chunk text and markdown, the JSON agreeing.
fn mail(body: &str) -> (String, String) {
    let data = format!("Content-Type: text/plain\n\n{body}\n").into_bytes();
    let all: Vec<String> = chunks(&data, "a.eml", "default")
        .into_iter()
        .map(|c| c.content)
        .collect();
    let markdown = get_markdown_from_bytes(&data, "a.eml").unwrap();
    let json = get_json_from_bytes(&data, "a.eml").unwrap();
    for mode in MODES {
        let from_json = chunk_document(&json, mode, 3, 1, 3, 15).unwrap();
        let content = |c: &[chunks_rs::Chunk]| -> Vec<String> {
            c.iter().map(|c| c.content.clone()).collect()
        };
        assert_eq!(content(&from_json), content(&chunks(&data, "a.eml", mode)));
    }
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), markdown);
    (all.join("\n"), markdown)
}

#[test]
fn a_plain_line_of_hashes_and_words_is_not_a_heading() {
    let (text, markdown) = mail("# 5 items left\n\n###\n\nC# stays");
    assert_eq!(text, "# 5 items left\n###\nC# stays");
    assert_eq!(markdown, "\\# 5 items left\n\n\\###\n\nC# stays");
}

#[test]
fn a_number_outside_a_list_from_one_stays_text() {
    for body in [
        "1999. It was a good year.",
        "4. four\n5. five",
        "1. one\n3. three",
    ] {
        let (text, markdown) = mail(body);
        assert_eq!(text, body);
        assert!(markdown.contains("\\."), "{markdown}");
    }
    // A list a reader sees stays one.
    let list = "1. one\n\n2. two\n   more of it\n3. three";
    assert_eq!(mail(list).1, list);
}

#[test]
fn a_line_drawn_under_text_does_not_make_it_a_heading() {
    for line in ["---", "=====", "___", "***"] {
        let (text, _) = mail(&format!("Totals\n{line}"));
        assert!(text.starts_with("Totals"), "{text:?}");
        let data = format!("Content-Type: text/plain\n\nTotals\n{line}\n");
        for c in chunks(data.as_bytes(), "a.eml", "default") {
            assert_ne!(c.content_type, "heading", "{line}: {c:?}");
            assert!(!c.content.contains('\\'), "{:?}", c.content);
        }
    }
    // Quotes, bullets and what is inside a line are left alone.
    let kept = "> quoted\n\n- dash\n* star\n\nsee # 1999. here";
    assert_eq!(mail(kept).1, kept);
}
