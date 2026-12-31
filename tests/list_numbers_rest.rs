//! List numbers in chunk text: ODT, ODP, RTF, PowerPoint, and the JSON of TXT.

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

/// The `marker` of every list item of the JSON, in order.
fn markers(data: &[u8], name: &str) -> Vec<String> {
    let doc: Value = serde_json::from_str(&get_json_from_bytes(data, name).unwrap()).unwrap();
    let blocks = doc["blocks"].as_array().unwrap();
    let items = blocks
        .iter()
        .flat_map(|b| b["items"].as_array().into_iter().flatten());
    items
        .filter_map(|i| {
            let marker = i["marker"].as_str()?;
            assert!(!i["text"].as_str().unwrap().starts_with(marker), "{i}");
            Some(marker.to_string())
        })
        .collect()
}

/// A stored document whose items lost their markers gets no numbers.
fn without_markers(data: &[u8], name: &str) -> String {
    let mut doc: Value = serde_json::from_str(&get_json_from_bytes(data, name).unwrap()).unwrap();
    for block in doc["blocks"].as_array_mut().unwrap() {
        for item in block["items"].as_array_mut().into_iter().flatten() {
            item.as_object_mut().unwrap().remove("marker");
        }
    }
    let chunks = chunk_document(&doc.to_string(), "default", 3, 0, 3, 10).unwrap();
    chunks.iter().map(|c| c.content.clone() + "\n").collect()
}

// ── ODF ──────────────────────────────────────────────────────────────────────

fn odf(styles: &str, body: &str, kind: &str) -> Vec<u8> {
    let content = format!(
        "<office:document-content><office:automatic-styles>{styles}</office:automatic-styles>\
         <office:body><office:{kind}>{body}</office:{kind}></office:body></office:document-content>"
    );
    zipped(&[("content.xml", content)])
}

fn level(n: u32, format: &str, more: &str) -> String {
    format!(
        "<text:list-level-style-number text:level=\"{n}\" style:num-format=\"{format}\" {more}/>"
    )
}

fn item(text: &str) -> String {
    format!("<text:list-item><text:p>{text}</text:p></text:list-item>")
}

fn odt_sample() -> Vec<u8> {
    let styles = format!(
        "<text:list-style style:name=\"L\">{}{}{}</text:list-style>\
         <text:list-style style:name=\"D\">{}{}\
         <text:list-level-style-bullet text:level=\"3\" text:bullet-char=\"*\"/></text:list-style>",
        level(1, "1", "style:num-suffix=\".\""),
        level(2, "a", "style:num-suffix=\")\""),
        level(3, "I", "style:num-prefix=\"(\" style:num-suffix=\")\""),
        level(1, "1", "style:num-suffix=\".\" text:start-value=\"3\""),
        level(2, "1", "style:num-suffix=\".\" text:display-levels=\"2\""),
    );
    let sub = |inner: &str| format!("<text:list>{inner}</text:list>");
    let body = format!(
        "<text:list text:style-name=\"L\" xml:id=\"one\">\
           <text:list-item><text:p>Alpha step.</text:p>{}</text:list-item>\
           <text:list-item><text:p>Beta step</text:p><text:p>Second paragraph</text:p>{}</text:list-item>\
         </text:list>\
         <text:p>Between.</text:p>\
         <text:list text:style-name=\"L\" text:continue-numbering=\"true\">\
           <text:list-header><text:p>Header line</text:p></text:list-header>\
           {}\
           <text:list-item text:start-value=\"10\"><text:p>Tenth</text:p></text:list-item>\
         </text:list>\
         <text:p>Again.</text:p>\
         <text:list text:style-name=\"D\">\
           <text:list-item><text:p>Third</text:p>{}</text:list-item>\
         </text:list>\
         <text:p>More.</text:p>\
         <text:list text:style-name=\"L\" text:continue-list=\"one\">{}</text:list>",
        sub(&(item("Sub one") + &item("Sub two") + &sub(&item("Deep")).replace("<text:list>", "<text:list-item><text:list>").replace("</text:list>", "</text:list></text:list-item>"))),
        sub(&item("Sub again")),
        item("Gamma"),
        sub(&(item("Child") + &format!("<text:list-item>{}</text:list-item>", sub(&item("Dot"))))),
        item("Listed"),
    );
    odf(&styles, &body, "text")
}

#[test]
fn odt_numbers() {
    let file = odt_sample();
    check(
        &file,
        "a.odt",
        &[
            "1. Alpha step.",
            "a) Sub one",
            "b) Sub two",
            "(I) Deep",
            "2. Beta step",
            "Second paragraph",
            "a) Sub again",
            "Header line",
            "3. Gamma",
            "10. Tenth",
            "3. Third",
            "3.1. Child",
            "Dot",
            "3. Listed",
        ],
    );
    assert_eq!(
        markers(&file, "a.odt"),
        ["1.", "a)", "b)", "(I)", "2.", "a)", "3.", "10.", "3.", "3.1.", "3."]
    );
    let md = get_markdown_from_bytes(&file, "a.odt").unwrap();
    for line in [
        "3. Gamma",
        "10. Tenth",
        "3. Third",
        "1. Alpha step.",
        "- Dot",
    ] {
        assert!(md.contains(line), "{line}\n{md}");
    }
    assert!(!md.contains("a) "), "{md}");
    let bare = without_markers(&file, "a.odt");
    assert!(
        bare.contains("Gamma") && !bare.contains("3. ") && !bare.contains("a)"),
        "{bare}"
    );
}

#[test]
fn odp_numbers_on_slides() {
    let styles = format!(
        "<text:list-style style:name=\"L\">{}</text:list-style>",
        level(
            1,
            "A",
            "style:num-suffix=\".\" style:num-letter-sync=\"true\" text:start-value=\"27\""
        ),
    );
    let body = format!(
        "<draw:page><draw:frame><draw:text-box><text:list text:style-name=\"L\">{}{}</text:list>\
         </draw:text-box></draw:frame></draw:page>",
        item("One"),
        item("Two"),
    );
    let file = odf(&styles, &body, "presentation");
    check(&file, "a.odp", &["AA. One", "BB. Two"]);
}

#[test]
fn odp_text_box_counts_across_lists() {
    let styles = format!(
        "<text:list-style style:name=\"L\">{}</text:list-style>\
         <text:list-style style:name=\"M\">{}</text:list-style>",
        level(1, "1", "style:num-suffix=\".\""),
        level(1, "1", "style:num-suffix=\".\""),
    );
    let list = |style: &str, text: &str| {
        format!(
            "<text:list text:style-name=\"{style}\">{}</text:list>",
            item(text)
        )
    };
    let boxed =
        |inner: String| format!("<draw:frame><draw:text-box>{inner}</draw:text-box></draw:frame>");
    let body = format!(
        "<draw:page>{}{}</draw:page>",
        boxed(list("L", "One") + &list("M", "Two")),
        boxed(list("L", "Again")),
    );
    let file = odf(&styles, &body, "presentation");
    check(&file, "a.odp", &["1. One", "2. Two", "1. Again"]);
}

#[test]
fn odt_hostile_and_long() {
    let huge = "4294967295";
    let styles = format!(
        "<text:list-style style:name=\"L\">{}{}</text:list-style>",
        level(
            1,
            "i",
            &format!(
                "style:num-suffix=\"{}\" text:start-value=\"{huge}\"",
                "x".repeat(1000)
            )
        ),
        level(2, "a", "text:display-levels=\"4294967295\""),
    );
    let body = format!(
        "<text:list text:style-name=\"L\"><text:list-item text:start-value=\"{huge}\"><text:p>One</text:p>\
         <text:list>{}</text:list></text:list-item>{}</text:list>",
        item("In"),
        item("Two"),
    );
    check(&odf(&styles, &body, "text"), "a.odt", &[]);

    let style = format!(
        "<text:list-style style:name=\"L\">{}</text:list-style>",
        level(1, "1", "style:num-suffix=\".\""),
    );
    let body = format!(
        "<text:list text:style-name=\"L\">{}</text:list>",
        (1..=100_000)
            .map(|n| item(&format!("row {n}")))
            .collect::<String>(),
    );
    let started = std::time::Instant::now();
    let text = text_of(&odf(&style, &body, "text"), "a.odt", "default");
    assert!(text.contains("9999. row 9999") && text.contains("100000. row 100000"));
    assert!(started.elapsed().as_secs() < 60);
}

// ── RTF ──────────────────────────────────────────────────────────────────────

fn rtf(items: &[(&str, &str)]) -> Vec<u8> {
    let body: String = items
        .iter()
        .map(|(mark, text)| format!("{{\\listtext {mark}\\tab}}{text}\\par\n"))
        .collect();
    format!("{{\\rtf1\\ansi Intro.\\par\n{body}}}").into_bytes()
}

#[test]
fn rtf_keeps_the_printed_number() {
    let file = rtf(&[
        ("3.", "Three. And more."),
        ("4)", "Four *stars*"),
        ("1.1.", "Sub"),
        ("viii.", "Eight"),
        ("(iii)", "Aye"),
        ("(1)", "Bracketed"),
        ("a.", "Letter"),
        ("\\'b7", "Dot"),
    ]);
    check(
        &file,
        "a.rtf",
        &[
            "3. Three. And more.",
            "4) Four *stars*",
            "1.1. Sub",
            "viii. Eight",
            "(iii) Aye",
            "Dot",
        ],
    );
    assert_eq!(
        markers(&file, "a.rtf"),
        ["3.", "4)", "1.1.", "viii.", "(iii)"]
    );
    let md = get_markdown_from_bytes(&file, "a.rtf").unwrap();
    for line in [
        "3. Three",
        "4) Four",
        "- 1.1. Sub",
        "- Eight",
        "- Aye",
        "(1) Bracketed",
        "a. Letter",
        "- Dot",
    ] {
        assert!(md.contains(line), "{line}\n{md}");
    }
    assert!(!without_markers(&file, "a.rtf").contains("3. "));
}

#[test]
fn rtf_long_list() {
    let body: String = (1..=100_000)
        .map(|n| format!("{{\\listtext {n}.\\tab}}row\\par\n"))
        .collect();
    let file = format!("{{\\rtf1 {body}}}").into_bytes();
    let started = std::time::Instant::now();
    let text = text_of(&file, "a.rtf", "default");
    assert!(text.contains("9999. row") && text.contains("100000."));
    assert!(started.elapsed().as_secs() < 60);
}

// ── PowerPoint ───────────────────────────────────────────────────────────────

fn para(pr: &str, level: u8, text: &str) -> String {
    format!("<a:p><a:pPr lvl=\"{level}\">{pr}</a:pPr><a:r><a:t>{text}</a:t></a:r></a:p>")
}

fn auto(kind: &str, start: &str) -> String {
    format!("<a:buAutoNum type=\"{kind}\" {start}/>")
}

fn pptx(shapes: &[String]) -> Vec<u8> {
    let body: String = shapes
        .iter()
        .map(|p| format!("<p:sp><p:txBody>{p}</p:txBody></p:sp>"))
        .collect();
    let slide = format!("<p:sld><p:cSld><p:spTree>{body}</p:spTree></p:cSld></p:sld>");
    zipped(&[("ppt/slides/slide1.xml", slide)])
}

#[test]
fn pptx_numbers() {
    let arabic = auto("arabicPeriod", "startAt=\"3\"");
    let letter = auto("alphaLcParenR", "");
    let roman = auto("romanUcParenBoth", "startAt=\"8\"");
    let first = [
        para(&arabic, 0, "Ship it."),
        para(&letter, 1, "Pack"),
        para(&letter, 1, "Send"),
        para(&arabic, 0, "Bill"),
        para(&letter, 1, "Post"),
        "<a:p/>".to_string(),
        para(&arabic, 0, "Close"),
        para("<a:buNone/>", 0, "Note"),
        para(&arabic, 0, "Reopen"),
        para("<a:buChar char=\"*\"/>", 1, "Bullet"),
        para(&auto("circleNumDbPlain", ""), 0, "Circle"),
    ]
    .concat();
    let second = [
        para(&roman, 0, "Eight"),
        para(&roman, 0, "Nine"),
        para(&auto("arabicPlain", ""), 0, "Plain"),
        para(&auto("alphaUcPeriod", "startAt=\"27\""), 0, "Wide"),
    ]
    .concat();
    let file = pptx(&[first, second]);
    check(
        &file,
        "a.pptx",
        &[
            "3. Ship it.",
            "a) Pack",
            "b) Send",
            "4. Bill",
            "a) Post",
            "5. Close",
            "Note",
            "3. Reopen",
            "Bullet",
            "1. Circle",
            "(VIII) Eight",
            "(IX) Nine",
            "1 Plain",
            "AA. Wide",
        ],
    );
    assert_eq!(
        markers(&file, "a.pptx"),
        ["3.", "a)", "b)", "4.", "a)", "5.", "3.", "1.", "(VIII)", "(IX)", "1", "AA."]
    );
    let md = get_markdown_from_bytes(&file, "a.pptx").unwrap();
    for line in [
        "3. Ship it.",
        "4. Bill",
        "5. Close",
        "8. Eight",
        "9. Nine",
        "27. Wide",
    ] {
        assert!(md.contains(line), "{line}\n{md}");
    }
    let bare = without_markers(&file, "a.pptx");
    assert!(bare.contains("Ship it.") && !bare.contains("3. "), "{bare}");
}

#[test]
fn pptx_hostile_and_long() {
    let start = auto("alphaLcPeriod", "startAt=\"4294967295\"");
    let file =
        pptx(&[para(&start, 0, "One") + &para(&start, 200, "Deep") + &para(&start, 0, "Two")]);
    check(&file, "a.pptx", &["4294967295. One", "4294967295. Two"]);

    let arabic = auto("arabicPeriod", "");
    let body: String = (0..100_000).map(|_| para(&arabic, 0, "row")).collect();
    let started = std::time::Instant::now();
    let text = text_of(&pptx(&[body]), "a.pptx", "default");
    assert!(text.contains("100000. row"));
    assert!(started.elapsed().as_secs() < 60);
}

// ── TXT ──────────────────────────────────────────────────────────────────────

#[test]
fn txt_json_says_the_marker() {
    let file = b"3. Three\n4. Four\n   5) Five\n";
    assert_eq!(markers(file, "a.txt"), ["3.", "4.", "5)"]);
    check(file, "a.txt", &["3. Three", "4. Four", "5) Five"]);
}

#[test]
fn a_document_that_holds_our_marks_loses_no_words() {
    let own = "Before \u{FDEE}kept\u{FDEF} after";
    let list = |text: &str| {
        let styles = format!(
            "<text:list-style style:name=\"L\">{}</text:list-style>",
            level(1, "1", "style:num-suffix=\".\"")
        );
        let body = format!(
            "<text:p>{own}</text:p><text:list text:style-name=\"L\">{}</text:list>",
            item(text)
        );
        odf(&styles, &body, "text")
    };
    let slide = pptx(&[para("", 0, own) + &para(&auto("arabicPeriod", ""), 0, own)]);
    // U+FDEE and U+FDEF, as RTF writes them.
    let coded = "Before \\u-530?kept\\u-529? after";
    for (file, name) in [
        (list(own), "a.odt"),
        (slide, "a.pptx"),
        (rtf(&[("1.", coded)]), "a.rtf"),
    ] {
        check(&file, name, &[]);
        for mode in MODES {
            let text = text_of(&file, name, mode);
            assert!(
                text.contains("1. Before kept after"),
                "{name} {mode}: {text}"
            );
        }
    }
}

#[test]
fn rtf_letters_stay_with_their_sentence() {
    let file = rtf(&[("a.", "First one. More."), ("b.", "Second one.")]);
    let chunks = get_chunks_from_bytes(&file, "a.rtf", "sentence", 3, 0, 1, 10).unwrap();
    let texts: Vec<_> = chunks.iter().map(|c| c.content.trim()).collect();
    assert_eq!(texts, ["Intro. a. First one.", "More. b. Second one."]);
}

#[test]
fn a_wrapped_sentence_may_end_like_a_list_number() {
    let md = "It is the type of the variable\np. It says where.\n\nSteps:\na. First one\nb. Second one. More.\n";
    let chunks = get_chunks_from_bytes(md.as_bytes(), "a.md", "sentence", 3, 0, 1, 10).unwrap();
    let texts: Vec<_> = chunks.iter().map(|c| c.content.trim()).collect();
    let want = [
        "It is the type of the variable p.",
        "It says where.",
        "Steps: a. First one b. Second one.",
        "More.",
    ];
    assert_eq!(texts, want);
}
