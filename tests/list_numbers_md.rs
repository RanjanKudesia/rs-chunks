//! A numbered item keeps its number in chunk text: Markdown, HTML and the
//! formats that read them (EML, MBOX, IPYNB, EPUB).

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

fn file(name: &str, data: &[u8]) -> String {
    let dir = std::env::temp_dir().join(format!("list_numbers_md_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, data).unwrap();
    path.to_str().unwrap().to_string()
}

fn text(chunks: &[chunks_rs::Chunk]) -> String {
    let parts: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
    parts.join("\n")
}

/// Every mode, from the file, the bytes and the JSON: the same chunks, each
/// with every line of `lines`.
fn check(name: &str, data: &[u8], lines: &[&str]) -> serde_json::Value {
    let path = file(name, data);
    let json = chunks_rs::get_json(&path).unwrap();
    assert_eq!(
        chunks_rs::get_markdown(&path).unwrap(),
        chunks_rs::render_markdown(&json).unwrap(),
        "{name} markdown from JSON"
    );
    for mode in MODES {
        let ser = |c: &[chunks_rs::Chunk]| serde_json::to_string(c).unwrap();
        let from_file = chunks_rs::get_chunks(&path, mode, 3, 1, 3, 15).unwrap();
        let from_json = chunks_rs::chunk_document(&json, mode, 3, 1, 3, 15).unwrap();
        assert_eq!(ser(&from_file), ser(&from_json), "{name} {mode} JSON");
        let bytes = chunks_rs::get_chunks_from_bytes(data, name, mode, 3, 1, 3, 15).unwrap();
        assert_eq!(text(&from_file), text(&bytes), "{name} {mode} bytes");
        let images =
            chunks_rs::get_chunks_with_images_from_bytes(data, name, mode, 3, 1, 3, 15).unwrap();
        assert_eq!(text(&from_file), text(&images.0), "{name} {mode} images");
        let all = text(&from_file);
        for line in lines {
            assert!(
                // Sentence mode takes list lines without their indent.
                all.lines()
                    .any(|l| l == *line || mode == "sentence" && l == line.trim_start()),
                "{name} {mode}: no line {line:?} in\n{all}"
            );
        }
    }
    serde_json::from_str(&json).unwrap()
}

/// `(marker, text)` of every list item.
fn items(json: &serde_json::Value) -> Vec<(Option<String>, String)> {
    json["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["items"].as_array())
        .flatten()
        .map(|i| {
            (
                i["marker"].as_str().map(str::to_string),
                i["text"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn markdown_keeps_what_is_written_and_counts_a_lazy_list() {
    let md = "Steps to take:\n\n3. Unpack the box\n4) not a sibling\n\n- a bullet\n  1. under it\n  1. next\n  1. third\n\n> 7. quoted\n";
    let json = check(
        "a.md",
        md.as_bytes(),
        &[
            "3. Unpack the box",
            "4) not a sibling",
            "a bullet",
            "  1. under it",
            "  2. next",
            "  3. third",
            "7. quoted",
        ],
    );
    let found = items(&json);
    assert_eq!(found[0], (Some("3.".into()), "Unpack the box".into()));
    assert_eq!(found[2], (None, "a bullet".into()));
    assert_eq!(found[5], (Some("3.".into()), "third".into()));
    // The markdown itself is the file.
    assert_eq!(
        chunks_rs::get_markdown(&file("a2.md", md.as_bytes())).unwrap(),
        md
    );
}

#[test]
fn html_counts_as_a_browser_does() {
    let html = r#"<h2>Lists</h2>
<ol><li>one<li>two</ol>
<ol START='3'><li>three</li><li value=10>ten</li><li>eleven</li></ol>
<ol reversed><li>c</li><li>b</li><li>a</li></ol>
<ol type="a" start="26"><li>zed</li><li>double</li><li type="I">upper roman</li></ol>
<ol type=i start=4><li>four</li></ol>
<ol start="-1"><li>minus</li><li>zero</li><li>plus</li></ol>
<ol type="a" start="0"><li>nothing</li></ol>
<ol style="list-style: none"><li>unmarked</li></ol>
<ol><li style="list-style-type:none">skipped</li><li>second</li></ol>
<ol style="list-style-type: upper-alpha" type=i><li>css wins</li></ol>
<ul><li>dot<ol><li>inner</li></ol>tail</li></ul>
<ol><li>outer<ul><li>bare</li></ul></li><li>after</li></ol>"#;
    let json = check(
        "b.html",
        html.as_bytes(),
        &[
            "1. one",
            "2. two",
            "3. three",
            "10. ten",
            "11. eleven",
            "3. c",
            "2. b",
            "1. a",
            "z. zed",
            "aa. double",
            "XXVIII. upper roman",
            "iv. four",
            "-1. minus",
            "0. zero",
            "1. plus",
            "0. nothing",
            "unmarked",
            "skipped",
            "2. second",
            "A. css wins",
            "dot",
            "  1. inner",
            "tail",
            "1. outer",
            "  bare",
            "2. after",
        ],
    );
    let found = items(&json);
    assert_eq!(found[0], (Some("1.".into()), "one".into()));
    assert!(found.contains(&(None, "bare".into())));

    let markdown = chunks_rs::get_markdown(&file("b2.html", html.as_bytes())).unwrap();
    for line in [
        "3. three",
        "10. ten",
        "26. zed",
        "27. double",
        "28. upper roman",
        "4. four",
        "   - bare",
        "- unmarked",
    ] {
        assert!(markdown.lines().any(|l| l == line), "{line:?}\n{markdown}");
    }
}

#[test]
fn a_document_without_markers_gets_no_numbers() {
    let path = file("c.html", b"<ol start=5><li>five</li></ol>");
    let json = chunks_rs::get_json(&path).unwrap();
    let old = json.replace("\"marker\":\"5.\",", "");
    assert_ne!(old, json);
    let chunks = chunks_rs::chunk_document(&old, "default", 3, 1, 3, 15).unwrap();
    assert_eq!(text(&chunks), "five");
}

#[test]
fn a_long_item_is_never_cut_after_its_number() {
    let long = "word ".repeat(235) + "end. Then more follows here.";
    let blob = "x".repeat(7000);
    for (name, data) in [
        ("d.html", format!("<ol><li>{long}</li><li>{blob}</li></ol>")),
        ("d.md", format!("1. {long}\n2. {blob}\n")),
    ] {
        let path = file(name, data.as_bytes());
        for mode in MODES {
            for c in chunks_rs::get_chunks(&path, mode, 3, 1, 3, 15).unwrap() {
                assert!(c.content.chars().count() <= 6000, "{name} {mode}");
                let last = c.content.lines().last().unwrap_or("").trim();
                assert!(
                    !["1.", "2."].contains(&last),
                    "{name} {mode}: {last:?} alone"
                );
            }
        }
    }
}

#[test]
fn the_formats_that_read_them() {
    let mail = b"Subject: s\nContent-Type: text/html\n\n<ol start=4><li>Pay the bill</li><li>File it</li></ol><ol type=a><li>first</li><li>second</li></ol>\n";
    let numbers = ["4. Pay the bill", "5. File it", "1. first", "2. second"];
    check("e.eml", mail, &numbers);
    let mbox = [&b"From a@b Thu Jan 1 00:00:00 2025\n"[..], mail].concat();
    check("e.mbox", &mbox, &numbers);
    let notebook = br##"{"nbformat":4,"nbformat_minor":5,"metadata":{},"cells":[{"cell_type":"markdown","metadata":{},"source":["1. Load\n","1. Train\n","\n","7. Ship"]}]}"##;
    check("f.ipynb", notebook, &["1. Load", "1. Train", "7. Ship"]);

    let mut epub = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let parts = [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="p.opf"/></rootfiles></container>"#,
        ),
        (
            "p.opf",
            r#"<package><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine></package>"#,
        ),
        (
            "a.xhtml",
            r#"<html><body><ol type="A" start="2"><li>Chapter two</li></ol></body></html>"#,
        ),
    ];
    for (name, body) in parts {
        epub.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        epub.write_all(body.as_bytes()).unwrap();
    }
    let epub = epub.finish().unwrap().into_inner();
    check("g.epub", &epub, &["B. Chapter two"]);
}

#[test]
fn huge_and_hostile_lists_are_quick() {
    let started = std::time::Instant::now();
    let closed = format!("<ol reversed>{}</ol>", "<li>x</li>".repeat(100_000));
    let open = format!("<ol>{}", "<li>x".repeat(100_000));
    let nested = "<ol><li>x".repeat(20_000);
    let hostile = "<ol start=2147483647><li>a<li>b</ol><ol start=-2147483648 reversed><li>c<li>d</ol>\
                   <ol start=99999999999999999999 type=a><li value=2147483647>e<li type=i>f</ol><li>loose";
    let lazy = "1. x\n".repeat(100_000);
    for (name, data, last) in [
        ("h.html", closed, "1. x"),
        ("i.html", open, "100000. x"),
        ("j.md", lazy, "100000. x"),
    ] {
        let path = file(name, data.as_bytes());
        for mode in ["default", "sentence", "sliding_window"] {
            let chunks = chunks_rs::get_chunks(&path, mode, 3, 1, 3, 15).unwrap();
            assert!(text(&chunks).lines().any(|l| l == last), "{name} {mode}");
        }
        chunks_rs::get_markdown(&path).unwrap();
    }
    for (name, data) in [("k.html", nested.as_str()), ("l.html", hostile)] {
        let path = file(name, data.as_bytes());
        chunks_rs::get_chunks(&path, "default", 3, 1, 3, 15).unwrap();
        chunks_rs::get_markdown(&path).unwrap();
    }
    assert!(started.elapsed().as_secs() < 30);
}

#[test]
fn a_second_paragraph_stays_in_its_numbered_item() {
    let html = "<ol><li><p>one</p><ul><li>dot</li></ul><p>more</p></li><li>two</li></ol>";
    let md = chunks_rs::get_markdown_from_bytes(html.as_bytes(), "a.html").unwrap();
    assert_eq!(md.trim(), "1. one\n   - dot\n\n   more\n2. two");
}
