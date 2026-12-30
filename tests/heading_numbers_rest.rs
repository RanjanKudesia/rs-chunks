//! Numbered headings keep their number: ODT, ODP and RTF.

use std::io::{Cursor, Write};

use chunks_rs::{
    chunk_document, get_chunks_from_bytes, get_chunks_with_images_from_bytes, get_json_from_bytes,
    get_markdown_from_bytes, render_markdown,
};
use serde_json::Value;

const MODES: [&str; 7] = [
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

fn zipped(parts: &[(&str, String)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in parts {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn text_of(data: &[u8], name: &str, mode: &str) -> String {
    let chunks = get_chunks_from_bytes(data, name, mode, 3, 0, 3, 10).unwrap();
    let texts: Vec<_> = chunks.iter().map(|c| c.content.as_str()).collect();
    texts.join("\n")
}

/// Chunks of the file, its JSON and its with-images path are one, in every
/// mode; `lines` are lines of them.
fn check(data: &[u8], name: &str, lines: &[&str]) {
    let json = get_json_from_bytes(data, name).unwrap();
    let md = get_markdown_from_bytes(data, name).unwrap();
    assert_eq!(render_markdown(&json).unwrap(), md, "{name}");
    for mode in MODES {
        let chunks = get_chunks_from_bytes(data, name, mode, 3, 0, 3, 10).unwrap();
        let again = chunk_document(&json, mode, 3, 0, 3, 10).unwrap();
        assert_eq!(chunks, again, "{name} {mode}");
        for c in &chunks {
            if let Some(n) = c.metadata["char_count"].as_u64() {
                assert_eq!(n as usize, c.content.chars().count(), "{name} {mode}");
            }
            if let Some(blocks) = c.metadata["blocks"].as_array() {
                assert!(!blocks.is_empty(), "{name} {mode}: {c:?}");
            }
        }
        let (with, _) = get_chunks_with_images_from_bytes(data, name, mode, 3, 0, 3, 10).unwrap();
        // With images, `.odp` chunks have never had their slide metadata.
        let texts =
            |c: &[chunks_rs::Chunk]| c.iter().map(|c| c.content.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&chunks), texts(&with), "{name} {mode} with images");
        let text = text_of(data, name, mode);
        let found: Vec<&str> = text.lines().map(str::trim).collect();
        for line in lines {
            // Sentences are joined by spaces, so a line may run on there.
            let held = match mode {
                "sentence" => text.contains(line),
                _ => found.contains(line),
            };
            assert!(held, "{name} {mode}: {line:?} not in\n{text}");
        }
        assert!(!text.contains(['\u{FDEE}', '\u{FDEF}']), "{name} {mode}");
    }
    assert!(!(md + &json).contains(['\u{FDEE}', '\u{FDEF}']), "{name}");
}

/// `(text, numbering)` of every heading of the JSON.
fn headings(data: &[u8], name: &str) -> Vec<(String, Option<String>)> {
    let doc: Value = serde_json::from_str(&get_json_from_bytes(data, name).unwrap()).unwrap();
    let blocks = doc["blocks"].as_array().unwrap().iter();
    blocks
        .filter(|b| b["type"] == "heading")
        .map(|b| {
            let text = b["text"].as_str().unwrap().to_string();
            (text, b["numbering"].as_str().map(str::to_string))
        })
        .collect()
}

fn numbered(expect: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
    let some = |n: &str| (!n.is_empty()).then(|| n.to_string());
    expect
        .iter()
        .map(|&(t, n)| (t.to_string(), some(n)))
        .collect()
}

fn odf(styles: &str, auto: &str, body: &str, kind: &str) -> Vec<u8> {
    let content = format!(
        "<office:document-content><office:automatic-styles>{auto}</office:automatic-styles>\
         <office:body><office:{kind}>{body}</office:{kind}></office:body></office:document-content>"
    );
    let styles = format!(
        "<office:document-styles><office:styles>{styles}</office:styles></office:document-styles>"
    );
    zipped(&[("content.xml", content), ("styles.xml", styles)])
}

fn outline(levels: &[(&str, &str)]) -> String {
    let levels: String = levels
        .iter()
        .enumerate()
        .map(|(i, (format, more))| {
            format!(
                "<text:outline-level-style text:level=\"{}\" style:num-format=\"{format}\" {more}/>",
                i + 1
            )
        })
        .collect();
    format!("<text:outline-style style:name=\"Outline\">{levels}</text:outline-style>")
}

fn h(level: u32, more: &str, text: &str) -> String {
    format!("<text:h text:outline-level=\"{level}\" {more}>{text}</text:h>")
}

fn p(text: &str) -> String {
    format!("<text:p>{text}</text:p>")
}

#[test]
fn outline_numbered_headings_of_odt() {
    let styles = outline(&[
        ("1", "style:num-suffix=\".\""),
        ("1", "text:display-levels=\"2\""),
    ]);
    let body = [
        h(1, "", "Scope"),
        p("Body."),
        h(2, "", "Terms"),
        // Takes its count, shows nothing.
        h(2, "", ""),
        "<text:h text:outline-level=\"2\"/>".to_string(),
        h(2, "", "Words"),
        h(1, "", "Fees"),
        h(1, "text:is-list-header=\"true\"", "Preface"),
        h(2, "", "Rates"),
        h(
            1,
            "text:restart-numbering=\"true\" text:start-value=\"7\"",
            "Annex",
        ),
        p("The end."),
    ]
    .concat();
    let data = odf(&styles, "", &body, "text");
    let lines = [
        "1. Scope",
        "1.1 Terms",
        "1.4 Words",
        "2. Fees",
        "Preface",
        "2.1 Rates",
        "7. Annex",
    ];
    check(&data, "a.odt", &lines);
    let md = get_markdown_from_bytes(&data, "a.odt").unwrap();
    assert!(
        md.contains("# 1. Scope") && md.contains("## 1.1 Terms"),
        "{md}"
    );
    assert_eq!(
        headings(&data, "a.odt"),
        numbered(&[
            ("Scope", "1."),
            ("Terms", "1.1"),
            ("Words", "1.4"),
            ("Fees", "2."),
            ("Preface", ""),
            ("Rates", "2.1"),
            ("Annex", "7."),
        ])
    );
    let chunks = get_chunks_from_bytes(&data, "a.odt", "default", 3, 0, 3, 10).unwrap();
    let paths: Vec<String> = chunks.iter().map(|c| c.metadata.to_string()).collect();
    assert!(paths.concat().contains("1. Scope"), "{paths:?}");

    // A stored heading without `numbering` and without source gets none.
    let mut doc: Value =
        serde_json::from_str(&get_json_from_bytes(&data, "a.odt").unwrap()).unwrap();
    for b in doc["blocks"].as_array_mut().unwrap() {
        b.as_object_mut().unwrap().remove("source");
    }
    let with = render_markdown(&doc.to_string()).unwrap();
    assert!(with.contains("# 1. Scope"), "{with}");
    for b in doc["blocks"].as_array_mut().unwrap() {
        b.as_object_mut().unwrap().remove("numbering");
    }
    let without = render_markdown(&doc.to_string()).unwrap();
    assert!(without.contains("# Scope"), "{without}");
}

#[test]
fn outline_without_a_format_shows_nothing() {
    let styles = outline(&[("", ""), ("1", "text:display-levels=\"2\"")]);
    let body = [h(1, "", "Scope"), h(2, "", "Terms")].concat();
    let data = odf(&styles, "", &body, "text");
    check(&data, "a.odt", &["Scope", "1 Terms"]);
    assert_eq!(
        headings(&data, "a.odt"),
        numbered(&[("Scope", ""), ("Terms", "1")])
    );
}

#[test]
fn headings_in_numbered_lists() {
    let level = "<text:list-level-style-number text:level=\"1\" style:num-format=\"A\" \
                 style:num-prefix=\"Part [\" style:num-suffix=\"]\"/>";
    let auto = format!("<text:list-style style:name=\"L\">{level}</text:list-style>");
    let item = |x: String| format!("<text:list-item>{x}</text:list-item>");
    let list = format!(
        "<text:list text:style-name=\"L\">{}{}</text:list>",
        item(h(1, "", "Scope")),
        item(h(1, "", "Fees")),
    );
    for (name, kind, body) in [
        ("a.odt", "text", list.clone() + &p("Body.")),
        (
            "a.odp",
            "presentation",
            format!(
                "<draw:page><draw:frame><draw:text-box>{list}</draw:text-box></draw:frame></draw:page>"
            ),
        ),
    ] {
        let data = odf("", &auto, &body, kind);
        check(&data, name, &["Part [A] Scope", "Part [B] Fees"]);
        let found = headings(&data, name);
        let found: Vec<_> = found.iter().filter(|h| !h.0.starts_with("Slide")).collect();
        let expect = numbered(&[("Scope", "Part [A]"), ("Fees", "Part [B]")]);
        assert_eq!(found, expect.iter().collect::<Vec<_>>(), "{name}");
    }
}

const SHEET: &str = r"{\stylesheet{\s0 Normal;}{\s1\outlinelevel0 heading 1;}}";

fn rtf(body: &str) -> Vec<u8> {
    format!("{{\\rtf1\\ansi{SHEET}{body}}}").into_bytes()
}

#[test]
fn rtf_listtext_before_or_inside_a_heading() {
    let data = rtf(concat!(
        r"{\listtext\pard\plain 1.\tab}\pard\plain\s1 Scope\par",
        r"\pard\plain Body.\par",
        r"\pard\plain\s1{\listtext\pard\plain 1.1\tab}Terms\par",
        // Under the heading style still in force.
        r"{\listtext\pard\plain Chapter 2\tab}\pard\plain\s1 Fees\par",
        r"{\listtext\pard\plain a)\tab}Rates\par",
        r"{\listtext\pard\plain o\tab}\pard\plain\s1 Bullet\par",
        // An empty heading's number is not the next paragraph's.
        r"{\listtext\pard\plain 9.\tab}\pard\plain\s1\par",
        r"\pard\plain\s1 Last\par\pard\plain After.\par",
    ));
    let lines = ["1. Scope", "1.1 Terms", "Chapter 2 Fees", "a) Rates"];
    check(&data, "a.rtf", &lines);
    assert_eq!(
        headings(&data, "a.rtf"),
        numbered(&[
            ("Scope", "1."),
            ("Terms", "1.1"),
            ("Fees", "Chapter 2"),
            ("Rates", "a)"),
            ("Bullet", ""),
            ("Last", ""),
        ])
    );
    let md = get_markdown_from_bytes(&data, "a.rtf").unwrap();
    assert!(md.contains("# 1. Scope\n"), "{md}");
    assert!(!md.contains("9."), "{md}");
}

#[test]
fn hostile_heading_counts() {
    let styles = outline(&[("1", "text:start-value=\"4294967295\"")]);
    let body = h(1, "", "x").repeat(100_000);
    let data = odf(&styles, "", &body, "text");
    let start = std::time::Instant::now();
    let md = get_markdown_from_bytes(&data, "a.odt").unwrap();
    assert!(md.ends_with("# 4294967295 x"));
    assert!(start.elapsed().as_secs() < 30);
}

/// As LibreOffice saves `Article I.`, `Section 1.01`, and `1-a`.
#[test]
fn a_number_written_by_its_template() {
    let styles = outline(&[
        ("I", "loext:num-list-format=\"Article %1%.\" style:num-prefix=\"Article \" style:num-suffix=\".\""),
        ("01, 02, 03, ...", "loext:is-legal=\"true\" loext:num-list-format=\"Section %1%.%2%\" text:display-levels=\"2\""),
        ("a", "loext:num-list-format=\"%2%-%3%\" text:display-levels=\"2\""),
    ]);
    let body = h(1, "", "Scope") + &h(2, "", "Terms") + &h(2, "", "Fees") + &h(3, "", "Late");
    let data = odf(&styles, "", &body, "text");
    let want = [
        "Article I. Scope",
        "Section 1.01 Terms",
        "Section 1.02 Fees",
        "02-a Late",
    ];
    check(&data, "a.odt", &want);
}

#[test]
fn rtf_items_keep_a_mixed_number() {
    let data = rtf("{\\listtext\\pard\\plain D.1\\tab}\\ilvl1\\ls1 Fees\\par{\\listtext\\pard\\plain D.2\\tab}\\ilvl1\\ls1 Terms\\par");
    check(&data, "a.rtf", &["D.1 Fees", "D.2 Terms"]);
}

/// `\listtext` comes before the `\pard` that ends the heading above it.
#[test]
fn rtf_item_after_a_heading_keeps_its_number() {
    let data = rtf(concat!(
        "\\pard\\plain\\s1 Head\\par",
        "{\\listtext\\pard\\plain 1.\\tab}\\pard\\plain\\ls1 one\\par",
        "{\\listtext\\pard\\plain 2.\\tab}\\pard\\plain\\ls1 two\\par",
    ));
    check(&data, "a.rtf", &["1. one", "2. two"]);
    assert_eq!(headings(&data, "a.rtf"), numbered(&[("Head", "")]));
}
