//! A numbered item's chunk text starts with its number as the document shows
//! it (Word and PDF), in every mode, from the file and from its JSON.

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

fn lvl(ilvl: u8, start: &str, fmt: &str, text: &str) -> String {
    format!(
        r#"<w:lvl w:ilvl="{ilvl}"><w:start w:val="{start}"/><w:numFmt w:val="{fmt}"/><w:lvlText w:val="{text}"/></w:lvl>"#
    )
}

/// numId 1: `3.`, `a)`, a bullet. numId 2: `i.`. numId 3: bullets. numId 4:
/// starts at `start`.
fn docx(body: &str, start: &str) -> Vec<u8> {
    let w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let abs = |id: u8, levels: String| {
        format!(r#"<w:abstractNum w:abstractNumId="{id}">{levels}</w:abstractNum>"#)
    };
    let num = |id: u8| format!(r#"<w:num w:numId="{id}"><w:abstractNumId w:val="{id}"/></w:num>"#);
    let numbering = format!(
        r#"<w:numbering xmlns:w="{w}">{}{}{}{}{}</w:numbering>"#,
        abs(
            1,
            lvl(0, "3", "decimal", "%1.")
                + &lvl(1, "1", "lowerLetter", "%2)")
                + &lvl(2, "1", "bullet", "&#8226;")
        ),
        abs(2, lvl(0, "1", "lowerRoman", "%1.")),
        abs(3, lvl(0, "1", "bullet", "&#8226;")),
        abs(4, lvl(0, start, "decimal", "%1.")),
        (1..=4).map(num).collect::<String>(),
    );
    let document = format!(r#"<w:document xmlns:w="{w}"><w:body>{body}</w:body></w:document>"#);
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [
        ("_rels/.rels", r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_string()),
        ("word/document.xml", document),
        ("word/numbering.xml", numbering),
    ] {
        zw.start_file(name, SimpleFileOptions::default()).unwrap();
        zw.write_all(data.as_bytes()).unwrap();
    }
    zw.finish().unwrap().into_inner()
}

fn p(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

fn item(num: u8, ilvl: u8, text: &str) -> String {
    format!(
        r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{ilvl}"/><w:numId w:val="{num}"/></w:numPr></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#
    )
}

/// One page, one line of Helvetica per entry.
fn pdf(lines: &[&str]) -> Vec<u8> {
    let content: String = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let l = l.replace('(', "\\(").replace(')', "\\)");
            format!("BT /F1 12 Tf 72 {} Td ({l}) Tj ET\n", 720 - 30 * i)
        })
        .collect();
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_string(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_string(),
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>".to_string(),
        format!("<</Length {}>>stream\n{content}endstream", content.len()),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_string(),
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut xref = String::from("xref\n0 6\n0000000000 65535 f \n");
    for (i, object) in objects.iter().enumerate() {
        xref += &format!("{:010} 00000 n \n", bytes.len());
        bytes.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
    }
    let start = bytes.len();
    bytes.extend(
        format!("{xref}trailer\n<</Size 6/Root 1 0 R>>\nstartxref\n{start}\n%%EOF").bytes(),
    );
    bytes
}

type Seen = Vec<(String, String)>;

fn seen(chunks: Vec<chunks_rs::chunk::Chunk>) -> Seen {
    chunks
        .into_iter()
        .map(|c| (c.content_type.to_string(), c.content))
        .collect()
}

fn chunks(bytes: &[u8], name: &str, mode: &str) -> Seen {
    seen(chunks_rs::get_chunks_from_bytes(bytes, name, mode, 50, 0, 3, 50).unwrap())
}

/// Every mode's lines, checked to be the same from the JSON and with images.
fn lines_by_mode(bytes: &[u8], name: &str) -> Vec<(&'static str, Vec<String>)> {
    let json = chunks_rs::get_json_from_bytes(bytes, name).unwrap();
    MODES
        .iter()
        .map(|&mode| {
            let file = chunks(bytes, name, mode);
            let doc = seen(chunks_rs::chunk_document(&json, mode, 50, 0, 3, 50).unwrap());
            assert_eq!(file, doc, "{mode}: JSON");
            let with =
                chunks_rs::get_chunks_with_images_from_bytes(bytes, name, mode, 50, 0, 3, 50)
                    .unwrap();
            assert_eq!(file, seen(with.0), "{mode}: with images");
            let lines = file
                .iter()
                .flat_map(|c| c.1.lines().map(String::from))
                .collect();
            (mode, lines)
        })
        .collect()
}

fn has(lines: &[String], mode: &str, want: &[&str]) {
    let all = lines.join("\n");
    for w in want {
        // `structural` joins short lines with a space, so look for the text.
        assert_eq!(all.matches(w).count(), 1, "{mode}: {w:?} in {all:?}");
    }
}

#[test]
fn word_items_start_with_their_number() {
    let body = p("Steps to take, listed below in order.")
        + &item(1, 0, "Zeta first step:")
        + &item(1, 1, "Eta sub step. It has two sentences.")
        + &item(1, 2, "Theta dotted")
        + &item(1, 0, "Iota second step")
        + &item(2, 0, "Kappa roman")
        + &item(2, 0, "Lambda roman")
        + &item(3, 0, "Mu dotted")
        + &p("A closing paragraph, long enough to be read as one sentence.");
    let bytes = docx(&body, "1");
    for (mode, lines) in lines_by_mode(&bytes, "a.docx") {
        has(
            &lines,
            mode,
            &[
                "3. Zeta first step:",
                "a) Eta sub step.",
                "4. Iota second step",
                "i. Kappa roman",
                "ii. Lambda roman",
            ],
        );
        let all = lines.join("\n");
        assert!(!all.contains('•'), "{mode}: {all:?}");
        let dash = if mode == "semantic" { "- " } else { "" };
        for bullet in ["Theta dotted", "Mu dotted"] {
            assert!(all.contains(&format!("{dash}{bullet}")), "{mode}: {all:?}");
            assert!(mode == "semantic" || !all.contains(&format!("- {bullet}")));
        }
    }
    let json = chunks_rs::get_json_from_bytes(&bytes, "a.docx").unwrap();
    assert!(json.contains(r#""marker":"a)""#) && json.contains(r#""text":"Iota second step""#));
    let md = chunks_rs::get_markdown_from_bytes(&bytes, "a.docx").unwrap();
    assert!(md.contains("3. Zeta first step:"), "{md}");
    assert!(md.contains("2. Lambda roman"), "{md}");
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), md);
    // A stored document without markers gets no number.
    let mut doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    for block in doc["blocks"].as_array_mut().unwrap() {
        if let Some(items) = block.get_mut("items").and_then(|i| i.as_array_mut()) {
            for it in items {
                it.as_object_mut().unwrap().remove("marker");
            }
        }
    }
    for mode in MODES {
        let got = chunks_rs::chunk_document(&doc.to_string(), mode, 50, 0, 3, 50).unwrap();
        let all: String = got.iter().map(|c| c.content.as_str()).collect();
        assert!(
            !all.contains("3. ") && !all.contains("a) "),
            "{mode}: {all}"
        );
    }
}

#[test]
fn a_long_item_keeps_its_number_with_its_text() {
    let long = format!("{}. Then more words here.", "word ".repeat(1500));
    let body = item(2, 0, "Short.") + &item(2, 0, &long);
    let bytes = docx(&body, "1");
    for mode in MODES {
        for (_, content) in chunks(&bytes, "a.docx", mode) {
            let last = content.lines().last().unwrap().trim();
            assert!(last != "i." && last != "ii.", "{mode}: {content:?}");
        }
    }
}

#[test]
fn a_sentence_is_not_the_number() {
    let body = item(2, 0, "One thing. Two things.") + &item(2, 0, "Three things.");
    let got = chunks_rs::get_chunks_from_bytes(&docx(&body, "1"), "a.docx", "sentence", 5, 0, 1, 5)
        .unwrap();
    let got: Vec<_> = got.iter().map(|c| c.content.as_str()).collect();
    assert_eq!(got, ["i. One thing.", "Two things.", "ii. Three things."]);
}

#[test]
fn a_hundred_thousand_items_and_a_hostile_start() {
    let started = std::time::Instant::now();
    let body: String = (0..100_000).map(|_| item(4, 0, "word")).collect();
    for (start, first, last) in [
        ("1", "1. word", "100000. word"),
        ("4294967290", "4294967290. word", "4294967295. word"),
    ] {
        let bytes = docx(&body, start);
        for mode in ["default", "semantic", "sliding_window"] {
            let got = chunks(&bytes, "a.docx", mode);
            assert!(got[0].1.starts_with(first), "{mode}: {:?}", &got[0].1[..40]);
            assert!(got.last().unwrap().1.ends_with(last), "{mode}");
            assert!(got.iter().all(|c| c.1.len() <= 6_000), "{mode}");
        }
    }
    assert!(started.elapsed().as_secs() < 90, "{:?}", started.elapsed());
}

#[test]
fn pdf_items_keep_the_number_they_print() {
    let bytes = pdf(&[
        "Steps to take, listed below.",
        "3) Zeta first step",
        "(4) Eta second step",
        "a) Theta lettered step",
        "- Mu dashed",
        "R. R. Salty wrote it",
        "7. Iota last step",
    ]);
    for (mode, lines) in lines_by_mode(&bytes, "a.pdf") {
        has(
            &lines,
            mode,
            &[
                "3) Zeta first step",
                "(4) Eta second step",
                "a) Theta lettered step",
                "7. Iota last step",
                "R. R. Salty wrote it",
            ],
        );
        let all = lines.join("\n");
        assert!(
            !all.contains("- Mu") && !all.contains("* "),
            "{mode}: {all:?}"
        );
    }
    for mode in MODES {
        let stream = chunks_rs::formats::pdf::stream_from_bytes(bytes.clone(), mode, 50, 0, 3, 50)
            .map(|c| c.unwrap())
            .collect();
        assert_eq!(
            seen(stream),
            chunks(&bytes, "a.pdf", mode),
            "{mode}: stream"
        );
    }
    let json = chunks_rs::get_json_from_bytes(&bytes, "a.pdf").unwrap();
    for marker in ["3)", "(4)", "a)", "7."] {
        assert!(json.contains(&format!(r#""marker":"{marker}""#)), "{json}");
    }
    assert!(json.contains(r#""text":"Theta lettered step""#), "{json}");
    let md = chunks_rs::get_markdown_from_bytes(&bytes, "a.pdf").unwrap();
    assert_eq!(md, chunks_rs::render_markdown(&json).unwrap());
    for line in ["3. Zeta", "4. Eta", "- Theta", "- Mu", "7. Iota"] {
        assert!(md.contains(line), "{md}");
    }
}

/// The numbers after a table, and of an item whose list was changed with
/// tracking on, are LibreOffice's for the same document.
#[test]
fn items_in_table_cells_count_and_old_formatting_does_not() {
    let cell = |pr: &str, body: &str| format!("<w:tc><w:tcPr>{pr}</w:tcPr>{body}</w:tc>");
    let row = |cells: &[String]| format!("<w:tr>{}</w:tr>", cells.concat());
    let table = |rows: &[String]| format!("<w:tbl><w:tblPr/>{}</w:tbl>", rows.concat());
    let nested = table(&[row(&[cell("", &item(4, 0, "nested"))])]) + &p("x");
    let changed = r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="4"/></w:numPr><w:pPrChange w:id="9" w:author="a"><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="3"/></w:numPr></w:pPr></w:pPrChange></w:pPr><w:r><w:t>Omega changed</w:t></w:r></w:p>"#;
    let body = item(4, 0, "Alpha before")
        + &table(&[
            row(&[
                cell(r#"<w:vMerge w:val="restart"/>"#, &item(4, 0, "top")),
                cell("", &item(3, 0, "dotted")),
            ]),
            // The merged cell goes on: its paragraph takes no number.
            row(&[cell("<w:vMerge/>", &item(4, 0, "")), cell("", &p("plain"))]),
            // An empty cell's does.
            row(&[cell("", &item(4, 0, "")), cell("", &nested)]),
        ])
        + &item(4, 0, "Beta after")
        + changed
        + &item(4, 0, "Gamma last");
    let bytes = docx(&body, "1");
    for (mode, lines) in lines_by_mode(&bytes, "a.docx") {
        let want = [
            "1. Alpha before",
            "5. Beta after",
            "6. Omega changed",
            "7. Gamma last",
        ];
        has(&lines, mode, &want);
    }
}
