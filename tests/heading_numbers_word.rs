//! Word's automatic heading numbers stand before the heading in every mode,
//! in the paths and in Markdown, from the file and from its JSON. What each
//! numbering shows was checked against LibreOffice, `w:lvlRestart` (which it
//! does not read) against ECMA-376 17.9.10.

use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;

const MODES: [&str; 7] = [
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

/// `(level, format, text, more)` of a list definition.
type Level<'a> = (u8, &'a str, &'a str, &'a str);

fn levels(of: &[Level]) -> String {
    of.iter()
        .map(|(i, fmt, text, more)| {
            let start = if more.contains("w:start ") { "" } else { r#"<w:start w:val="1"/>"# };
            format!(r#"<w:lvl w:ilvl="{i}">{start}<w:numFmt w:val="{fmt}"/>{more}<w:lvlText w:val="{text}"/></w:lvl>"#)
        })
        .collect()
}

/// Headings 1 to 3 have levels 0 to 2 of list 1; `more` is further `w:num`s.
fn docx(list: &str, more: &str, body: &str) -> Vec<u8> {
    let ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    let styles: String = (1..=3)
        .map(|i| {
            let l = i - 1;
            format!(r#"<w:style w:type="paragraph" w:styleId="Heading{i}"><w:name w:val="heading {i}"/><w:pPr><w:numPr><w:ilvl w:val="{l}"/><w:numId w:val="1"/></w:numPr><w:outlineLvl w:val="{l}"/></w:pPr></w:style>"#)
        })
        .collect();
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [
        ("_rels/.rels", r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_string()),
        ("word/document.xml", format!("<w:document {ns}><w:body>{body}</w:body></w:document>")),
        ("word/styles.xml", format!("<w:styles {ns}>{styles}</w:styles>")),
        ("word/numbering.xml", format!(r#"<w:numbering {ns}><w:abstractNum w:abstractNumId="0">{list}</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>{more}</w:numbering>"#)),
    ] {
        zw.start_file(name, SimpleFileOptions::default()).unwrap();
        zw.write_all(data.as_bytes()).unwrap();
    }
    zw.finish().unwrap().into_inner()
}

fn para(properties: &str, text: &str) -> String {
    format!("<w:p><w:pPr>{properties}</w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>")
}

/// A heading of `level`.
fn h(level: u8, text: &str) -> String {
    para(&format!(r#"<w:pStyle w:val="Heading{level}"/>"#), text)
}

/// An item of list `num`.
fn item(num: u32, level: u8, text: &str) -> String {
    let p = format!(r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{num}"/></w:numPr>"#);
    para(&p, text)
}

fn chunks(bytes: &[u8], mode: &str) -> Vec<chunks_rs::chunk::Chunk> {
    let file = chunks_rs::get_chunks_from_bytes(bytes, "a.docx", mode, 50, 0, 3, 50).unwrap();
    let json = chunks_rs::get_json_from_bytes(bytes, "a.docx").unwrap();
    let doc = chunks_rs::chunk_document(&json, mode, 50, 0, 3, 50).unwrap();
    let images =
        chunks_rs::get_chunks_with_images_from_bytes(bytes, "a.docx", mode, 50, 0, 3, 50).unwrap();
    let all = |c: &[chunks_rs::chunk::Chunk]| serde_json::to_string(c).unwrap();
    assert_eq!(all(&file), all(&doc), "{mode}: JSON");
    assert_eq!(all(&file), all(&images.0), "{mode}: with images");
    file
}

fn lines(bytes: &[u8]) -> Vec<String> {
    let c = chunks(bytes, "section");
    c.iter()
        .flat_map(|c| c.content.lines().map(String::from))
        .collect()
}

#[test]
fn every_mode_path_and_markdown_have_the_number() {
    let list = levels(&[
        (0, "decimal", "%1.", ""),
        (1, "decimal", "%1.%2", ""),
        (2, "lowerLetter", "(%3)", ""),
    ]);
    let body = h(1, "Scope of the work")
        + &para("", "Body text one is here. It has two sentences.")
        + &h(2, "Terms")
        + &h(2, "Fees")
        + &h(3, "Late")
        + &para("", "Body text two is here.")
        + &h(1, "");
    let bytes = docx(&list, "", &(body + &h(1, "End")));
    let want = [
        "1. Scope of the work",
        "1.1 Terms",
        "1.2 Fees",
        "(a) Late",
        "3. End",
    ];
    for mode in MODES {
        let all = chunks(&bytes, mode);
        let text: Vec<&str> = all.iter().map(|c| c.content.as_str()).collect();
        for w in want {
            assert_eq!(
                text.join("\n").matches(w).count(),
                1,
                "{mode}: {w} in {text:?}"
            );
        }
    }
    let late = chunks(&bytes, "section");
    let late = late.iter().find(|c| c.content.contains("Late")).unwrap();
    assert_eq!(late.metadata["section_heading"], "(a) Late");
    assert_eq!(
        late.metadata["heading_path"],
        "1. Scope of the work > 1.2 Fees > (a) Late"
    );

    let markdown = chunks_rs::get_markdown_from_bytes(&bytes, "a.docx").unwrap();
    let json = chunks_rs::get_json_from_bytes(&bytes, "a.docx").unwrap();
    assert!(markdown.contains("# 1. Scope of the work\n"), "{markdown}");
    assert!(markdown.contains("### (a) Late\n"), "{markdown}");
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), markdown);
    let json = serde_json::from_str::<serde_json::Value>(&json).unwrap();
    assert_eq!(json["blocks"][3]["text"], "Fees");
    assert_eq!(json["blocks"][3]["numbering"], "1.2");
}

#[test]
fn numbers_are_what_the_document_shows() {
    let two = |a, b| levels(&[(0, "decimal", "%1.", a), (1, "decimal", "%1.%2", b)]);
    let zero = r#"<w:start w:val="0"/>"#;
    let legal = levels(&[
        (0, "upperRoman", "Article %1.", ""),
        (1, "decimalZero", "Section %1.%2", "<w:isLgl/>"),
    ]);
    let off = para(
        r#"<w:pStyle w:val="Heading1"/><w:numPr><w:numId w:val="0"/></w:numPr>"#,
        "B",
    );
    let all = |of: &[(u8, &str)]| of.iter().map(|&(l, t)| h(l, t)).collect::<String>();
    let cases: Vec<(&str, String, String, &str)> = vec![
        (
            "legal",
            legal,
            all(&[(1, "A"), (2, "B"), (1, "C"), (2, "D")]),
            "Article I. A|Section 1.01 B|Article II. C|Section 2.01 D",
        ),
        (
            "from zero",
            two(zero, zero),
            all(&[(1, "A"), (1, "B"), (2, "C"), (2, "D"), (1, "E")]),
            "0. A|1. B|1.0 C|1.1 D|2. E",
        ),
        (
            "never restarts",
            two("", r#"<w:lvlRestart w:val="0"/>"#),
            all(&[(1, "A"), (2, "B"), (1, "C"), (2, "D")]),
            "1. A|1.1 B|2. C|2.2 D",
        ),
        (
            "turned off",
            two("", ""),
            h(1, "A") + &off + &h(1, "C"),
            "1. A|B|2. C",
        ),
        (
            "bullet",
            levels(&[(0, "bullet", "&#8226;", ""), (1, "decimal", "%2.", "")]),
            all(&[(1, "A"), (2, "B"), (1, "C"), (2, "D")]),
            "A|1. B|C|1. D",
        ),
        (
            "no format",
            levels(&[(0, "none", "", ""), (1, "decimal", "%2.", "")]),
            all(&[(1, "A"), (2, "B"), (2, "C"), (1, "D"), (2, "E")]),
            "A|1. B|2. C|D|1. E",
        ),
    ];
    for (name, list, body, want) in cases {
        assert_eq!(lines(&docx(&list, "", &body)).join("|"), want, "{name}");
    }
    // Restarts only after level 1, not after level 2.
    let third = levels(&[
        (0, "decimal", "%1.", ""),
        (1, "decimal", "%1.%2", ""),
        (2, "decimal", "T%3", r#"<w:lvlRestart w:val="1"/>"#),
    ]);
    let body = all(&[(1, "A"), (3, "B"), (2, "C"), (3, "D"), (1, "E"), (3, "F")]);
    let got = lines(&docx(&third, "", &body)).join("|");
    assert_eq!(got, "1. A|T1 B|1.1 C|T2 D|2. E|T1 F");
}

#[test]
fn lists_of_one_definition_share_their_count() {
    let list = levels(&[(0, "decimal", "%1.", "")]);
    let num = |id: u32, more: &str| {
        format!(r#"<w:num w:numId="{id}"><w:abstractNumId w:val="0"/>{more}</w:num>"#)
    };
    let restart = r#"<w:lvlOverride w:ilvl="0"><w:startOverride w:val="1"/></w:lvlOverride>"#;
    let own = levels(&[(0, "upperLetter", "%1)", "")]);
    let own = format!(r#"<w:lvlOverride w:ilvl="0">{own}</w:lvlOverride>"#);
    let more = num(2, "") + &num(3, restart) + &num(4, &own);
    let body: String = [
        (1, "a"),
        (2, "b"),
        (3, "c"),
        (3, "d"),
        (1, "e"),
        (3, "f"),
        (4, "g"),
    ]
    .iter()
    .map(|(n, t)| item(*n, 0, t))
    .collect();
    assert_eq!(
        lines(&docx(&list, &more, &body)).join("|"),
        "1. a|2. b|1. c|2. d|3. e|4. f|E) g"
    );
}

/// A heading stored by an earlier version may name a bullet as its numbering.
#[test]
fn a_stored_bullet_is_not_a_number() {
    let bytes = docx(&levels(&[(0, "decimal", "%1.", "")]), "", &h(1, "Scope"));
    let json = chunks_rs::get_json_from_bytes(&bytes, "a.docx").unwrap();
    let old = json.replace(r#""numbering":"1.""#, r#""numbering":"•""#);
    assert_ne!(json, old);
    let c = chunks_rs::chunk_document(&old, "default", 50, 0, 3, 50).unwrap();
    assert_eq!(c[0].content, "Scope");
}
