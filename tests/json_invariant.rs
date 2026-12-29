//! The JSON-first contract, on every Word-family, PDF and PowerPoint fixture:
//!   I1  chunk_document(get_json(f), m) == get_chunks(f, m)   for all 7 modes
//!   I2  render_markdown(get_json(f)) == get_markdown(f)
//! Byte-identical, compared as serialised JSON. A fixture neither path can
//! read (encrypted, malformed) must fail on both, never on one.

use std::path::{Path, PathBuf};

const MODES: &[&str] = &[
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];
const DIRS: &[&str] = &[
    "docx",
    "docm",
    "dotx",
    "dotm",
    "docx_synthetic",
    "pdf",
    "pptx",
    "potx",
    "potm",
    "ppsx",
    "ppsm",
    "excel",
    "xlsb",
    "xlsm",
    "xltx_xltm",
    "ods",
    "csv",
    "tsv",
    "html",
    "epub",
    "md",
    "txt",
    "eml",
    "mbox",
    "msg",
    "odt",
    "odp",
    "rtf",
    "ipynb",
    "json",
    "jsonl",
    "doc",
    "ppt",
];
const EXTS: &[&str] = &[
    "docx", "docm", "dotx", "dotm", "pdf", "pptx", "potx", "potm", "ppsx", "ppsm", "xlsx", "xls",
    "xlsm", "xlsb", "ods", "xltx", "xltm", "csv", "tsv", "html", "htm", "epub", "md", "txt", "eml",
    "mbox", "msg", "odt", "odp", "rtf", "ipynb", "json", "jsonl", "ndjson", "doc", "ppt",
];
const SHEET_MODES: &[&str] = &[
    "default",
    "row",
    "table",
    "sheet",
    "semantic",
    "page_aware",
    "sliding_window",
];
const DELIM_MODES: &[&str] = &["default", "row", "sliding_window", "page_aware"];

/// Each family is checked in its own modes.
fn modes_for(name: &str) -> &'static [&'static str] {
    match name.rsplit('.').next().unwrap_or("") {
        "xlsx" | "xls" | "xlsm" | "xlsb" | "ods" | "xltx" | "xltm" => SHEET_MODES,
        "csv" | "tsv" => DELIM_MODES,
        _ => MODES,
    }
}

/// Checks that differ for a reason the JSON cannot yet express, each tracked
/// in TECH_DEBT.md. Anything not listed here fails; so does a listed check
/// that starts passing (remove it from the list).
const KNOWN: &[(&str, &str, &str)] = &[
    // A text that is only whitespace has no blocks, so the JSON has nowhere to
    // keep the whitespace its markdown is (G44).
    (
        "txt/edge_whitespace_only.txt",
        "markdown",
        "whitespace-only text has no blocks",
    ),
];

/// G38: PDF `default` ranks heading sizes per page on the file path and
/// document-wide from the JSON; on these files the two rankings disagree.
/// Measured 2026-12-14: exactly the files whose per-page and ranked markdown
/// differ.
const G38_PDF_DEFAULT: &[&str] = &[
    "arxiv_1301.3781_word2vec.pdf",
    "arxiv_1406.2661_gan.pdf",
    "arxiv_1409.1556_vgg.pdf",
    "arxiv_1412.6980_adam.pdf",
    "arxiv_1502.03167_batchnorm.pdf",
    "arxiv_1506.02640_yolo.pdf",
    "arxiv_1512.00567_inception.pdf",
    "arxiv_1512.03385_resnet.pdf",
    "arxiv_1608.06993_densenet.pdf",
    "arxiv_1706.03762_attention.pdf",
    "arxiv_1810.04805_bert.pdf",
    "arxiv_2005.14165_gpt3.pdf",
    "crs_if12215.pdf",
    "crs_r43434_legislative_research.pdf",
    "federalregister_2020-17221.pdf",
    "irs_f1040nr.pdf",
    "irs_i1040nr.pdf",
    "nasa_sti_open_api_documentation.pdf",
    "pdfjs_TAMReview.pdf",
    "pdfjs_comments.pdf",
    "pdfjs_freeculture.pdf",
    "pdfjs_highlights.pdf",
    "sample-pdf.pdf",
];

fn known(name: &str, check: &str) -> bool {
    KNOWN
        .iter()
        .any(|(f, c, _)| *f == name && (*c == "*" || *c == check))
        || (check == "default"
            && name
                .strip_prefix("pdf/")
                .is_some_and(|n| G38_PDF_DEFAULT.contains(&n)))
}

fn fixtures() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("test_files");
    let mut out: Vec<PathBuf> = DIRS
        .iter()
        .filter_map(|d| std::fs::read_dir(root.join(d)).ok())
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|e| EXTS.contains(&e.to_str().unwrap_or("")))
        })
        .collect();
    out.sort();
    assert!(out.len() >= 100, "fixtures missing: found {}", out.len());
    out
}

/// First line where two renderings differ, for the failure message.
fn first_diff(a: &str, b: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (a.split("},{").collect(), b.split("},{").collect());
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or("<none>"),
            b.get(i).copied().unwrap_or("<none>"),
        );
        if x != y {
            let cut = |s: &str| s.chars().take(300).collect::<String>();
            return format!("#{i}\n    file: {}\n    json: {}", cut(x), cut(y));
        }
    }
    String::new()
}

/// `check` on every file, spread over the cores.
fn over<T: Send>(
    files: Vec<std::path::PathBuf>,
    check: impl Fn(&std::path::Path) -> T + Sync,
) -> Vec<T> {
    let queue = std::sync::Mutex::new(files.into_iter());
    let found = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) {
            s.spawn(|| {
                while let Some(f) = {
                    let next = queue.lock().unwrap().next();
                    next
                } {
                    let r = check(&f);
                    found.lock().unwrap().push(r);
                }
            });
        }
    });
    found.into_inner().unwrap()
}

#[test]
fn chunks_and_markdown_from_json_equal_the_file() {
    let results = over(fixtures(), equal_the_file);
    let checked = results.iter().filter(|(_, read)| *read).count();
    let mut failures: Vec<String> = results.into_iter().flat_map(|(f, _)| f).collect();
    failures.sort();
    assert!(checked >= 60, "only {checked} fixtures produced JSON");
    assert!(
        failures.is_empty(),
        "{} of {} checks differ:\n{}",
        failures.len(),
        checked * 8,
        failures.join("\n")
    );
}

/// One file's differences, and whether it has a JSON document at all.
fn equal_the_file(f: &std::path::Path) -> (Vec<String>, bool) {
    let mut failures: Vec<String> = Vec::new();
    {
        let p = f.to_str().unwrap();
        let name = f
            .strip_prefix(f.parent().unwrap().parent().unwrap())
            .unwrap()
            .display()
            .to_string();
        let json = match chunks_rs::get_json(p) {
            Ok(j) => j,
            Err(e) => {
                if chunks_rs::get_chunks(p, "default", 3, 1, 3, 15).is_ok() {
                    failures.push(format!(
                        "{name}: get_json failed but get_chunks did not: {e}"
                    ));
                }
                return (failures, false);
            }
        };
        let md_file = chunks_rs::get_markdown(p).map_err(|e| e.to_string());
        let md_json = chunks_rs::render_markdown(&json).map_err(|e| e.to_string());
        if md_file != md_json && !known(&name, "markdown") {
            let (a, b) = (
                md_file.clone().unwrap_or_default(),
                md_json.clone().unwrap_or_else(|e| e),
            );
            let at = a
                .lines()
                .zip(b.lines())
                .position(|(x, y)| x != y)
                .unwrap_or(a.lines().count().min(b.lines().count()));
            failures.push(format!(
                "{name} markdown: line {at}\n    file: {:?}\n    json: {:?}",
                a.lines().nth(at).unwrap_or("<end>"),
                b.lines().nth(at).unwrap_or("<end>")
            ));
        }
        if md_file == md_json
            && known(&name, "markdown")
            && !KNOWN.iter().any(|(f, c, _)| *f == name && *c == "*")
        {
            failures.push(format!("{name} markdown: listed as known but now equal"));
        }
        for m in modes_for(&name) {
            // An error is an outcome too: both paths must fail the same way.
            let a = chunks_rs::get_chunks(p, m, 3, 1, 3, 15)
                .map(|c| serde_json::to_string(&c).unwrap())
                .map_err(|e| e.to_string());
            let b = chunks_rs::chunk_document(&json, m, 3, 1, 3, 15)
                .map(|c| serde_json::to_string(&c).unwrap())
                .map_err(|e| e.to_string());
            let listed = KNOWN.iter().any(|(f, c, _)| *f == name && *c == *m)
                || (*m == "default"
                    && name
                        .strip_prefix("pdf/")
                        .is_some_and(|n| G38_PDF_DEFAULT.contains(&n)));
            match (a, b) {
                (a, b) if a == b && listed => {
                    failures.push(format!("{name} {m}: listed as known but now equal"))
                }
                (a, b) if a == b => {}
                _ if known(&name, m) => {}
                (Ok(a), Ok(b)) => failures.push(format!("{name} {m}: {}", first_diff(&a, &b))),
                (a, b) => failures.push(format!(
                    "{name} {m}: file {:?} / json {:?}",
                    a.err(),
                    b.err()
                )),
            }
        }
    }
    (failures, true)
}

/// get_json -> from_json -> to_json is the identity: reading a document back
/// loses nothing the JSON says.
#[test]
fn documents_read_back_byte_identical() {
    for f in fixtures() {
        let Ok(json) = chunks_rs::get_json(f.to_str().unwrap()) else {
            continue;
        };
        let doc = chunks_rs::Document::from_json(&json).unwrap();
        assert_eq!(doc.to_json(), json, "{}", f.display());
    }
}

#[test]
fn malformed_documents_are_refused_clearly() {
    let err = |j: &str| {
        chunks_rs::chunk_document(j, "default", 3, 1, 3, 15)
            .unwrap_err()
            .to_string()
    };
    assert!(err("{").contains("not a chunk-engine/document@1 document"));
    assert!(err(
        r#"{"schema":"chunk-engine/document@2","format":"docx","metadata":{},"blocks":[]}"#
    )
    .contains("unsupported schema 'chunk-engine/document@2'"));
    assert!(err(r#"{"schema":"chunk-engine/document@1","format":"docx","metadata":{},"blocks":[{"type":"poem","id":0}]}"#)
        .contains("unknown variant `poem`"));
    assert!(err(r#"{"schema":"chunk-engine/document@1","format":"docx","metadata":{},"blocks":[{"type":"paragraph","id":0}]}"#)
        .contains("missing field `text`"));
    assert!(err(
        r#"{"schema":"chunk-engine/document@1","format":"xyz","metadata":{},"blocks":[]}"#
    )
    .contains("chunking a 'xyz' document is not supported yet"));
    assert!(chunks_rs::render_markdown(
        r#"{"schema":"chunk-engine/document@1","format":"docx","metadata":{},"blocks":[]}"#
    )
    .unwrap()
    .is_empty());
}

fn word_fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("test_files/docx")
        .join(name)
        .to_str()
        .unwrap()
        .to_string()
}

/// Top-level paragraphs whose text occurs once in the document's markdown.
fn unique_paragraphs(doc: &serde_json::Value) -> Vec<usize> {
    let md = chunks_rs::render_markdown(&doc.to_string()).unwrap();
    let blocks = doc["blocks"].as_array().unwrap();
    (0..blocks.len())
        .filter(|&i| blocks[i]["type"] == "paragraph")
        .filter(|&i| {
            blocks[i]["text"]
                .as_str()
                .is_some_and(|t| t.len() > 20 && md.matches(t).count() == 1)
        })
        .collect()
}

#[test]
fn dropping_a_block_removes_exactly_its_text() {
    let json = chunks_rs::get_json(&word_fixture("tables.docx")).unwrap();
    let mut doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let before = chunks_rs::render_markdown(&json).unwrap();
    let i = unique_paragraphs(&doc)[1];
    let gone = doc["blocks"][i]["text"].as_str().unwrap().to_string();
    doc["blocks"].as_array_mut().unwrap().remove(i);
    let after = chunks_rs::render_markdown(&doc.to_string()).unwrap();
    let expected: Vec<&str> = before.lines().filter(|l| *l != gone).collect();
    let expected = expected.join("\n").replace("\n\n\n", "\n\n");
    assert_eq!(after, expected);
    let chunks = chunks_rs::chunk_document(&doc.to_string(), "default", 3, 1, 3, 15).unwrap();
    assert!(chunks.iter().all(|c| !c.content.contains(&gone)));
}

#[test]
fn reordering_blocks_reorders_the_output() {
    let json = chunks_rs::get_json(&word_fixture("tables.docx")).unwrap();
    let mut doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let p = unique_paragraphs(&doc);
    let (i, j) = (p[0], p[1]);
    let (a, b) = (
        doc["blocks"][i]["text"].as_str().unwrap().to_string(),
        doc["blocks"][j]["text"].as_str().unwrap().to_string(),
    );
    let md = chunks_rs::render_markdown(&json).unwrap();
    assert!(md.find(&a).unwrap() < md.find(&b).unwrap());
    doc["blocks"].as_array_mut().unwrap().swap(i, j);
    let md = chunks_rs::render_markdown(&doc.to_string()).unwrap();
    assert!(md.find(&b).unwrap() < md.find(&a).unwrap());
}

/// A picture whose paragraph an edit removed gets a paragraph of its own; it
/// is not attached to whatever text now precedes it.
#[test]
fn a_picture_outlives_its_deleted_paragraph() {
    let json = chunks_rs::get_json(&word_fixture("corpus_floating_image.docx")).unwrap();
    let mut doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let blocks = doc["blocks"].as_array_mut().unwrap();
    let pic = blocks
        .iter()
        .position(|b| b["type"] == "image" && b.get("paragraph").is_some())
        .unwrap();
    let owner = blocks[pic]["paragraph"].as_u64().unwrap();
    blocks.retain(|b| b["id"].as_u64() != Some(owner));
    let chunks = chunks_rs::chunk_document(&doc.to_string(), "default", 3, 1, 3, 15).unwrap();
    assert!(
        chunks.iter().any(|c| c.content.starts_with("[Image")),
        "{chunks:?}"
    );
}

#[test]
fn a_pdf_edit_is_chunked_as_edited() {
    let pdf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("test_files/pdf/arxiv_1706.03762_attention.pdf");
    let json = chunks_rs::get_json(pdf.to_str().unwrap()).unwrap();
    let mut doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let blocks = doc["blocks"].as_array_mut().unwrap();
    let i = blocks
        .iter()
        .position(|b| b["type"] == "heading" && b["text"] == "Abstract")
        .unwrap();
    blocks.remove(i);
    let md = chunks_rs::render_markdown(&doc.to_string()).unwrap();
    assert!(!md.contains("## Abstract"));
    assert!(chunks_rs::render_markdown(&json)
        .unwrap()
        .contains("## Abstract"));
    // Its section's text is still there, now under the previous heading.
    let chunks = chunks_rs::chunk_document(&doc.to_string(), "section", 3, 1, 3, 15).unwrap();
    assert!(chunks.iter().any(|c| c
        .content
        .contains("The dominant sequence transduction models")));
    assert!(chunks
        .iter()
        .all(|c| c.metadata.get("section_heading").and_then(|h| h.as_str()) != Some("Abstract")));
}

fn pptx_fixtures() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("test_files");
    let mut out: Vec<PathBuf> = ["pptx", "potx", "potm", "ppsx", "ppsm"]
        .iter()
        .flat_map(|e| {
            std::fs::read_dir(root.join(e))
                .unwrap()
                .flatten()
                .map(|d| d.path())
                .filter(move |p| p.extension().is_some_and(|x| x == *e))
        })
        .collect();
    out.sort();
    assert_eq!(out.len(), 64, "PowerPoint fixtures missing");
    out
}

/// PowerPoint: every deck reads back byte-identical, and the slide-level facts
/// the JSON adds (one record per slide, hidden, sections, merged cells) are
/// what the files say.
#[test]
fn pptx_documents_read_back_and_keep_slide_facts() {
    for f in pptx_fixtures() {
        let json = chunks_rs::get_json(f.to_str().unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        assert_eq!(
            chunks_rs::Document::from_json(&json).unwrap().to_json(),
            json,
            "{}",
            f.display()
        );
    }
    let doc = |name: &str| -> serde_json::Value {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("test_files/pptx")
            .join(name);
        serde_json::from_str(&chunks_rs::get_json(p.to_str().unwrap()).unwrap()).unwrap()
    };
    let d = doc("poi_2411-Performance_Up.pptx");
    let hidden: Vec<u64> = d["annotations"]["slides"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["hidden"] == true)
        .map(|s| s["number"].as_u64().unwrap())
        .collect();
    assert_eq!(hidden, [13, 48]);
    let d = doc("corpus_sections.pptx");
    let sections: Vec<&str> = d["annotations"]["slides"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["section"].as_str().unwrap())
        .collect();
    assert_eq!(
        sections,
        ["Introduction", "Introduction", "Main Body", "Main Body"]
    );
    // Three rows whose last two cells are one merged cell: one cell, colspan 2.
    let d = doc("poi_shapes.pptx");
    let spans = d["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["type"] == "table")
        .flat_map(|b| b["rows"].as_array().unwrap())
        .filter(|r| {
            r["cells"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["colspan"] == 2)
        })
        .count();
    assert_eq!(spans, 3);
}

/// PowerPoint: a renamed title and a renamed section reach both outputs.
#[test]
fn a_pptx_edit_is_chunked_as_edited() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("test_files/pptx/corpus_sections.pptx");
    let mut doc: serde_json::Value =
        serde_json::from_str(&chunks_rs::get_json(p.to_str().unwrap()).unwrap()).unwrap();
    let h = doc["blocks"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|b| b["type"] == "heading" && b["text"] == "Body A")
        .unwrap();
    h["text"] = "Body Renamed".into();
    for s in doc["annotations"]["slides"].as_array_mut().unwrap() {
        if s["section"] == "Main Body" {
            s["section"] = "Results".into();
        }
    }
    let json = doc.to_string();
    let md = chunks_rs::render_markdown(&json).unwrap();
    assert!(
        md.contains("## Slide 3: Body Renamed")
            && md.contains("# Results")
            && !md.contains("Main Body"),
        "{md}"
    );
    let chunks = chunks_rs::chunk_document(&json, "section", 3, 1, 3, 15).unwrap();
    assert!(chunks
        .iter()
        .any(|c| c.metadata["section_heading"] == "Results"));
    assert!(chunks
        .iter()
        .all(|c| c.metadata["section_heading"] != "Main Body"));
}

/// A spreadsheet edited to hold two tables on one sheet keeps both, in
/// order, and the rows added below a table's range.
#[test]
fn an_xlsx_edit_is_chunked_as_edited() {
    let table = |id: usize, range: &str, rows: &[[&str; 2]]| {
        let rows: Vec<_> = rows
            .iter()
            .map(|r| serde_json::json!({"cells": [{"text": r[0]}, {"text": r[1]}]}))
            .collect();
        serde_json::json!({"type": "table", "id": id,
            "location": {"sheet": "S", "range": range}, "rows": rows})
    };
    let doc = serde_json::json!({
        "schema": "chunk-engine/document@1", "format": "xlsx", "metadata": {},
        "blocks": [
            table(0, "A1:B2", &[["city", "country"], ["Paris", "France"], ["Lima", "Peru"]]),
            table(1, "A5:B6", &[["fruit", "colour"], ["plum", "purple"]]),
        ],
        "annotations": {"sheets": [{"name": "S",
            "tables": [{"name": "Cities", "range": "A1:B2", "columns": ["city", "country"]}]}]},
    })
    .to_string();
    for mode in [
        "default",
        "table",
        "sheet",
        "semantic",
        "page_aware",
        "sliding_window",
    ] {
        let chunks = chunks_rs::chunk_document(&doc, mode, 3, 1, 3, 15).unwrap();
        let with = |word: &str| -> Vec<serde_json::Value> {
            chunks
                .iter()
                .filter(|c| c.content.contains(word))
                .map(|c| c.metadata["blocks"].clone())
                .collect()
        };
        for (word, block) in [("Paris", 0), ("Lima", 0), ("plum", 1)] {
            let found = with(word);
            assert!(!found.is_empty(), "{mode}: {word} {chunks:?}");
            assert!(
                found.iter().all(|b| *b == serde_json::json!([block])),
                "{mode}: {word} {found:?}"
            );
        }
    }
    let md = chunks_rs::render_markdown(&doc).unwrap();
    let at = |w: &str| md.find(w).unwrap_or_else(|| panic!("{w} in {md}"));
    assert!(at("Paris") < at("Lima") && at("Lima") < at("plum"), "{md}");
}

/// The ranges in a document are the caller's: a whole-sheet one over two
/// cells costs two cells, in the grid and in the named things over it.
#[test]
fn an_xlsx_range_is_not_an_allocation_request() {
    let all = "A1:XFD1048576";
    let doc = serde_json::json!({
        "schema": "chunk-engine/document@1", "format": "xlsx", "metadata": {},
        "blocks": [{"type": "table", "id": 0, "location": {"sheet": "S", "range": all},
            "rows": [{"cells": [{"text": "city"}]}, {"cells": [{"text": "Lima"}]}]}],
        "annotations": {"sheets": [{"name": "S", "print_areas": [all],
            "tables": [{"name": "T", "range": all, "columns": ["city"]}],
            "named_ranges": [{"name": "N", "range": all}]}]},
    })
    .to_string();
    for mode in [
        "default",
        "table",
        "sheet",
        "semantic",
        "page_aware",
        "sliding_window",
    ] {
        let chunks = chunks_rs::chunk_document(&doc, mode, 3, 1, 3, 15).unwrap();
        assert!(chunks.iter().any(|c| c.content.contains("Lima")), "{mode}");
        assert!(chunks.iter().all(|c| c.content.len() < 100), "{mode}");
    }
    assert!(chunks_rs::render_markdown(&doc).unwrap().len() < 100);
}

/// A table that names no sheet is on the one of the table before it.
#[test]
fn an_xlsx_table_without_a_sheet_is_kept() {
    let table = |id: usize, sheet: Option<&str>, word: &str| {
        serde_json::json!({"type": "table", "id": id, "location": {"sheet": sheet},
            "rows": [{"cells": [{"text": "word"}]}, {"cells": [{"text": word}]}]})
    };
    let doc = serde_json::json!({
        "schema": "chunk-engine/document@1", "format": "xlsx", "metadata": {},
        "blocks": [table(0, None, "first"), table(1, Some("B"), "second"),
            table(2, None, "third")],
        "annotations": {"sheets": [{"name": "A"}, {"name": "B"}]},
    })
    .to_string();
    let chunks = chunks_rs::chunk_document(&doc, "default", 3, 1, 3, 15).unwrap();
    let got: Vec<_> = chunks
        .iter()
        .map(|c| (c.content.as_str(), c.metadata["sheet_name"].as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("word: first", Some("A")),
            ("word: second", Some("B")),
            ("word: third", Some("B"))
        ]
    );
}

/// A CSV document edited to hold two tables: each chunk names the one its
/// rows came from.
#[test]
fn a_csv_edit_is_chunked_as_edited() {
    let table = |id: usize, rows: &[&str]| {
        let rows: Vec<_> = rows
            .iter()
            .map(|r| serde_json::json!({"cells": [{"text": r}]}))
            .collect();
        serde_json::json!({"type": "table", "id": id, "location": {}, "rows": rows})
    };
    let doc = serde_json::json!({
        "schema": "chunk-engine/document@1", "format": "csv", "metadata": {},
        "blocks": [table(4, &["name", "", "Paris", "Lima"]), table(7, &["Cairo", "Quito"])],
    })
    .to_string();
    for (mode, expected) in [
        ("default", [vec![4], vec![4], vec![7], vec![7]]),
        ("sliding_window", [vec![4], vec![4], vec![7], vec![7]]),
    ] {
        let chunks = chunks_rs::chunk_document(&doc, mode, 1, 0, 1, 15).unwrap();
        let got: Vec<_> = chunks
            .iter()
            .map(|c| c.metadata["blocks"].clone())
            .collect();
        assert_eq!(got, expected.map(|b| serde_json::json!(b)), "{mode}");
    }
    let chunks = chunks_rs::chunk_document(&doc, "default", 3, 1, 10, 15).unwrap();
    assert_eq!(chunks[0].metadata["blocks"], serde_json::json!([4, 7]));
}

/// Markdown and text: a block keeps its source as written; once a block is
/// edited and its `source` removed, it is rendered from its fields.
#[test]
fn a_markdown_edit_is_rendered_from_its_fields() {
    let json = chunks_rs::get_json_from_bytes(b"# Title\n\nHello   *world*.\n\n- a\n- b\n", "a.md")
        .unwrap();
    assert_eq!(
        chunks_rs::render_markdown(&json).unwrap(),
        "# Title\n\nHello   *world*.\n\n- a\n- b\n"
    );
    let mut doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(doc["blocks"][1]["text"], "Hello   world.");
    let h = &mut doc["blocks"][0];
    h["text"] = "Renamed".into();
    h.as_object_mut().unwrap().remove("source");
    let md = chunks_rs::render_markdown(&doc.to_string()).unwrap();
    assert_eq!(md, "# Renamed\n\nHello   *world*.\n\n- a\n- b\n");
    let chunks = chunks_rs::chunk_document(&doc.to_string(), "section", 3, 1, 3, 15).unwrap();
    assert!(chunks.iter().any(|c| c.content.contains("Renamed")));
}

/// Words a block or chunk holds: lowercase alphanumeric runs of 3+ chars,
/// or of any length when they are not ASCII (`八月` is a word).
/// Every alphanumeric run, however short: a sentence window can hold just
/// "St." of the next paragraph.
fn all_words(s: &str) -> std::collections::HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

fn words(s: &str) -> std::collections::HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3 || !w.is_ascii())
        .map(|w| w.to_lowercase())
        .collect()
}

/// An edited document keeps its own ids, whatever the edit does to the
/// text's structure: drop the first block, or every third one (which merges
/// lists and paragraphs around it), or renumber and reverse-thin them, and
/// each chunk must still name the edited document's blocks by those ids.
fn edits(
    name: &str,
    doc: &serde_json::Value,
    by_id: &std::collections::HashMap<u64, &serde_json::Value>,
    strangers: &dyn Fn(u64, &Seen) -> bool,
    failures: &mut Vec<String>,
) {
    let total = doc["blocks"].as_array().unwrap().len();
    if !(2..5000).contains(&total) {
        return;
    }
    let edits: [(&str, &dyn Fn(usize) -> bool); 3] = [
        ("drop first", &|i| i != 0),
        ("drop thirds", &|i| i % 3 != 1),
        ("last half", &|i| i >= total / 2),
    ];
    for (what, keep) in edits {
        let mut edited = doc.clone();
        let mut i = 0;
        edited["blocks"].as_array_mut().unwrap().retain(|_| {
            i += 1;
            keep(i - 1)
        });
        let left: std::collections::HashSet<u64> = edited["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["id"].as_u64().unwrap())
            .collect();
        let json = edited.to_string();
        for m in modes_for(name) {
            let Ok(chunks) = chunks_rs::chunk_document(&json, m, 3, 1, 3, 15) else {
                continue;
            };
            for (i, c) in chunks.iter().enumerate() {
                let seen = Seen::of(&c.content);
                for id in c
                    .metadata
                    .get("blocks")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_u64())
                {
                    if !left.contains(&id) {
                        failures.push(format!("{name} edited ({what}) {m} #{i}: id {id} is not a block of the edited document"));
                    } else if by_id.contains_key(&id)
                        && strangers(id, &seen)
                        && !only_labels(&c.content)
                        && !(*m == "sentence" && c.metadata["blocks"].as_array().unwrap().len() > 1)
                        && !(by_id[&id]["type"] == "table" && c.content.contains('|'))
                    {
                        // (Or a table's part that holds only empty cells.)
                        // (Paragraphs an edit runs together are one to the
                        // sentence mode, which then names them all.)
                        failures.push(format!("{name} edited ({what}) {m} #{i}: block {id} shares no word with the chunk"));
                    }
                }
            }
        }
    }
}

/// Whether a chunk that shares no whole word with a block still holds a piece
/// of it: the block's end opens the chunk, its start closes it, or one is
/// inside the other (`_.`, `*/*`, half a word cut at a size limit).
fn edges_meet(block: &str, chunk: &str) -> bool {
    let meet = |a: &str, z: &str| {
        z.char_indices()
            .map(|(i, ch)| i + ch.len_utf8())
            .take(200)
            .any(|n| a.ends_with(&z[..n]))
    };
    !block.is_empty()
        && (block.contains(chunk)
            || chunk.contains(block)
            || meet(block, chunk)
            || meet(chunk, block))
}

/// Text without whitespace or the marks markdown adds.
fn bare(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '*' | '|' | '\\'))
        .collect()
}

/// A long spreadsheet row can be cut where only empty cells follow: the part
/// is `Column 395:  | Column 396: `, and labels are not the block's text. The
/// cut may fall inside the first label, leaving `395: `.
fn only_labels(content: &str) -> bool {
    content.split(" | ").enumerate().all(|(i, cell)| {
        let cell = cell.trim_start_matches(['|', ' ']).trim_end();
        let number = |n: &str| n.parse::<usize>().is_ok();
        cell.strip_suffix(':')
            .is_some_and(|label| label.starts_with("Column ") || (i == 0 && number(label)))
    })
}

/// The same of a block, and of its source.
struct BlockText {
    words: std::collections::HashSet<String>,
    all: std::collections::HashSet<String>,
    bare: String,
    source: String,
    blank: bool,
}

impl BlockText {
    fn of(b: &serde_json::Value) -> BlockText {
        let text = block_text(b, true);
        BlockText {
            words: words(&text),
            all: all_words(&text),
            bare: bare(&text),
            source: bare(b["source"].as_str().unwrap_or("")),
            blank: text.trim().is_empty(),
        }
    }
}

/// A chunk's text, read once however many blocks it names.
struct Seen {
    words: std::collections::HashSet<String>,
    all: std::collections::HashSet<String>,
    bare: String,
}

impl Seen {
    fn of(content: &str) -> Seen {
        Seen {
            words: words(content),
            all: all_words(content),
            bare: bare(content),
        }
    }
}

/// All the text a top-level block holds, its items, cells and children
/// included; with `marks`, also what chunks write for a picture or drawing.
fn block_text(b: &serde_json::Value, marks: bool) -> String {
    let mut out = String::new();
    // How chunk text marks a drawing or a picture: "Chart", "[Image: alt]".
    if marks && matches!(b["type"].as_str(), Some("drawing" | "image")) {
        out.push_str("Chart Image ");
        out.push_str(b["alt"].as_str().unwrap_or(""));
        out.push(' ');
    }
    if let Some(t) = b["text"].as_str() {
        out.push_str(t);
        out.push(' ');
    }
    for it in b["items"].as_array().into_iter().flatten() {
        out.push_str(it["text"].as_str().unwrap_or(""));
        out.push(' ');
    }
    for r in b["rows"].as_array().into_iter().flatten() {
        for c in r["cells"].as_array().into_iter().flatten() {
            out.push_str(c["text"].as_str().unwrap_or(""));
            out.push(' ');
            for nested in c["blocks"].as_array().into_iter().flatten() {
                out.push_str(&block_text(nested, marks));
            }
        }
    }
    for c in b["blocks"].as_array().into_iter().flatten() {
        out.push_str(&block_text(c, marks));
    }
    out
}

/// Chunk → block provenance (`metadata.blocks`, phase 5.1), on every fixture
/// of every family that emits it:
/// - every listed id is a top-level block of the file's JSON;
/// - every listed block shares a word with its chunk;
/// - in `default` mode every block with words is in some chunk's `blocks`.
#[test]
fn chunk_provenance_points_at_the_right_blocks() {
    // `PROV_FILTER=excel/` checks one family while it is being built;
    // `PROV_MAX_MB=20` leaves out the giants.
    let only = std::env::var("PROV_FILTER").unwrap_or_default();
    let max: u64 = std::env::var("PROV_MAX_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(u64::MAX >> 20);
    let mut files = fixtures();
    files.retain(|f| std::fs::metadata(f).is_ok_and(|m| m.len() >> 20 < max));
    let mut without = std::collections::BTreeSet::new();
    let mut failures = Vec::new();
    for (f, w) in over(files, |f| provenance_of(f, &only)) {
        failures.extend(f);
        without.extend(w);
    }
    failures.sort();
    eprintln!("formats without provenance yet: {without:?}");
    assert!(
        failures.is_empty(),
        "{} provenance failures:\n{}",
        failures.len(),
        failures
            .iter()
            .take(400)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// One file's failures, and its extension if a chunk of it has no `blocks`.
fn provenance_of(f: &std::path::Path, only: &str) -> (Vec<String>, Option<String>) {
    let mut failures: Vec<String> = Vec::new();
    let mut without = None;
    {
        let p = f.to_str().unwrap();
        let name = f
            .strip_prefix(f.parent().unwrap().parent().unwrap())
            .unwrap()
            .display()
            .to_string();
        if !name.contains(only) {
            return (failures, without);
        }
        let Ok(json) = chunks_rs::get_json(p) else {
            return (failures, without);
        };
        let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
        let by_id: std::collections::HashMap<u64, &serde_json::Value> = doc["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| (b["id"].as_u64().unwrap(), b))
            .collect();
        // Once per block: a sheet's table is named by thousands of chunks.
        let text_of: std::collections::HashMap<u64, BlockText> = by_id
            .iter()
            .map(|(id, b)| (*id, BlockText::of(b)))
            .collect();
        // No word in common, long or short; nothing to compare is not a miss.
        let strangers = |id: u64, chunk: &Seen| {
            let block = &text_of[&id];
            !block.words.is_empty()
                && !chunk.words.is_empty()
                && block.words.is_disjoint(&chunk.words)
                && block.all.is_disjoint(&chunk.all)
                && !edges_meet(&block.bare, &chunk.bare)
                && !edges_meet(&block.source, &chunk.bare)
        };
        let check_mode = |m: &&str| {
            let mut failures = Vec::new();
            let mut without = None;
            let Ok(chunks) = chunks_rs::get_chunks(p, m, 3, 1, 3, 15) else {
                return (failures, without);
            };
            let mut covered = std::collections::HashSet::new();
            // These modes read straight through, so chunks' blocks do too.
            if name.starts_with("pdf/") && matches!(*m, "default" | "structural" | "section") {
                let ends = |c: &chunks_rs::Chunk| {
                    let ids = c.metadata["blocks"].as_array().unwrap();
                    Some((ids.first()?.as_u64()?, ids.last()?.as_u64()?))
                };
                let spans: Vec<(u64, u64)> = chunks.iter().filter_map(ends).collect();
                if let Some(w) = spans.windows(2).find(|w| w[1].0 < w[0].1) {
                    failures.push(format!("{name} {m}: names no block in order: {w:?}"));
                }
            }
            // Word chunks name their blocks in document order (windows may
            // overlap, so only the ends are compared between chunks).
            if name.ends_with(".docx") {
                let mut last = (0, 0);
                for (i, c) in chunks.iter().enumerate() {
                    if c.content_type == "image" {
                        continue;
                    }
                    let ids: Vec<u64> = c.metadata["blocks"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_u64())
                        .collect();
                    let Some((&a, &z)) = ids.first().zip(ids.last()) else {
                        continue;
                    };
                    if !ids.is_sorted() || a < last.0 || z < last.1 {
                        failures.push(format!("{name} {m} #{i}: blocks out of order: {ids:?}"));
                        break;
                    }
                    last = (a, z);
                }
            }
            for (i, c) in chunks.iter().enumerate() {
                let Some(ids) = c.metadata.get("blocks").and_then(|v| v.as_array()) else {
                    without = Some(name.rsplit('.').next().unwrap_or("").to_string());
                    continue;
                };
                // PowerPoint only: speaker notes are annotations, and a named
                // section's heading is its name.
                let no_block = c.content.contains("[Notes]")
                    || (*m == "section"
                        && c.metadata.get("slide_range").is_some()
                        && c.metadata["section_heading"] == c.content.as_str());
                if ids.is_empty() && !no_block && c.content.chars().any(char::is_alphanumeric) {
                    failures.push(format!(
                        "{name} {m} #{i}: names no block: {:?}",
                        c.content.chars().take(60).collect::<String>()
                    ));
                }
                let seen = Seen::of(&c.content);
                for id in ids.iter().filter_map(|v| v.as_u64()) {
                    covered.insert(id);
                    match by_id.get(&id) {
                        None => failures
                            .push(format!("{name} {m} #{i}: id {id} is not a top-level block")),
                        Some(b)
                            if matches!(
                                b["type"].as_str(),
                                Some("heading" | "paragraph" | "list")
                            ) && text_of[&id].blank =>
                        {
                            failures.push(format!("{name} {m} #{i}: block {id} has no text"));
                        }
                        Some(_) => {
                            if strangers(id, &seen) && !only_labels(&c.content) {
                                failures.push(format!(
                                    "{name} {m} #{i}: block {id} shares no word with the chunk"
                                ));
                            }
                        }
                    }
                }
            }
            if *m == "default"
                && !chunks.is_empty()
                && chunks.iter().all(|c| c.metadata.get("blocks").is_some())
            {
                for (id, b) in &by_id {
                    if !words(&block_text(b, false)).is_empty() && !covered.contains(id) {
                        failures.push(format!(
                            "{name} default: block {id} ({}) is in no chunk",
                            b["type"]
                        ));
                    }
                }
            }
            if *m == "default" {
                edits(&name, &doc, &by_id, &strangers, &mut failures);
            }
            (failures, without)
        };
        // A thread per mode: each re-reads the file, which takes the engine
        // half a minute on the largest.
        std::thread::scope(|s| {
            let running: Vec<_> = modes_for(&name)
                .iter()
                .map(|m| s.spawn(|| check_mode(m)))
                .collect();
            for mode in running {
                let (found, none) = mode.join().unwrap();
                failures.extend(found);
                without = none.or(without.take());
            }
        });
    }
    (failures, without)
}
