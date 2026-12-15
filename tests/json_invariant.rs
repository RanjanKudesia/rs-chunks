//! The JSON-first contract, on every Word-family, PDF and PowerPoint fixture:
//!   I1  chunk_document(get_json(f), m) == get_chunks(f, m)   for all 7 modes
//!   I2  render_markdown(get_json(f)) == get_markdown(f)
//! Byte-identical, compared as serialised JSON. A fixture neither path can
//! read (encrypted, malformed) must fail on both, never on one.

use std::path::{Path, PathBuf};

const MODES: &[&str] = &["default", "structural", "section", "semantic", "sentence", "page_aware", "sliding_window"];
const DIRS: &[&str] = &[
    "docx", "docm", "dotx", "dotm", "docx_synthetic", "pdf", "pptx", "potx", "potm", "ppsx", "ppsm", "excel", "xlsb", "xlsm",
    "xltx_xltm", "ods", "csv", "tsv", "html", "epub", "md", "txt", "eml", "mbox", "msg", "odt", "odp", "rtf", "ipynb", "json", "jsonl", "doc", "ppt",
];
const EXTS: &[&str] = &[
    "docx", "docm", "dotx", "dotm", "pdf", "pptx", "potx", "potm", "ppsx", "ppsm", "xlsx", "xls", "xlsm", "xlsb", "ods", "xltx",
    "xltm", "csv", "tsv", "html", "htm", "epub", "md", "txt", "eml", "mbox", "msg", "odt", "odp", "rtf", "ipynb", "json", "jsonl", "ndjson", "doc", "ppt",
];
const SHEET_MODES: &[&str] = &["default", "row", "table", "sheet", "semantic", "page_aware", "sliding_window"];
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
    // A table nested in a cell: the JSON keeps the cell's text and the nested
    // table, but not where in the text the table sat.
    ("docx/poi_drawing.docx", "*", "nested table position in a cell"),
    // Headings carrying direct list numbering are list items to the chunkers
    // (semantic prefixes "2."); the JSON records a numbered heading only.
    ("docx/poi_bug65649.docx", "semantic", "heading with direct numPr"),
    ("docx/poi_bug65649.docx", "sentence", "heading with direct numPr"),
    ("docx/poi_bug65649.docx", "page_aware", "heading with direct numPr"),
    ("docx/poi_bug65649.docx", "sliding_window", "heading with direct numPr"),
    // A list paragraph holding only a chart: default/structural drop it (no
    // text, not an image); the JSON has the chart as a drawing block.
    ("docx/poi_chartex.docx", "default", "chart-only list paragraph"),
    ("docx/poi_chartex.docx", "structural", "chart-only list paragraph"),
    // A text that is only whitespace has no blocks, so the JSON has nowhere to
    // keep the whitespace its markdown is (G44).
    ("txt/edge_whitespace_only.txt", "markdown", "whitespace-only text has no blocks"),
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
    KNOWN.iter().any(|(f, c, _)| *f == name && (*c == "*" || *c == check))
        || (check == "default" && name.strip_prefix("pdf/").is_some_and(|n| G38_PDF_DEFAULT.contains(&n)))
}

fn fixtures() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("test_files");
    let mut out: Vec<PathBuf> = DIRS
        .iter()
        .filter_map(|d| std::fs::read_dir(root.join(d)).ok())
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| EXTS.contains(&e.to_str().unwrap_or(""))))
        .collect();
    out.sort();
    assert!(out.len() >= 100, "fixtures missing: found {}", out.len());
    out
}

/// First line where two renderings differ, for the failure message.
fn first_diff(a: &str, b: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (a.split("},{").collect(), b.split("},{").collect());
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or("<none>"), b.get(i).copied().unwrap_or("<none>"));
        if x != y {
            let cut = |s: &str| s.chars().take(300).collect::<String>();
            return format!("#{i}\n    file: {}\n    json: {}", cut(x), cut(y));
        }
    }
    String::new()
}

#[test]
fn chunks_and_markdown_from_json_equal_the_file() {
    let mut failures: Vec<String> = Vec::new();
    let mut checked = 0;
    for f in fixtures() {
        let p = f.to_str().unwrap();
        let name = f.strip_prefix(f.parent().unwrap().parent().unwrap()).unwrap().display().to_string();
        let json = match chunks_rs::get_json(p) {
            Ok(j) => j,
            Err(e) => {
                if chunks_rs::get_chunks(p, "default", 3, 1, 3, 15).is_ok() {
                    failures.push(format!("{name}: get_json failed but get_chunks did not: {e}"));
                }
                continue;
            }
        };
        let md_file = chunks_rs::get_markdown(p).map_err(|e| e.to_string());
        let md_json = chunks_rs::render_markdown(&json).map_err(|e| e.to_string());
        checked += 1;
        if md_file != md_json && !known(&name, "markdown") {
            let (a, b) = (md_file.clone().unwrap_or_default(), md_json.clone().unwrap_or_else(|e| e));
            let at = a.lines().zip(b.lines()).position(|(x, y)| x != y).unwrap_or(a.lines().count().min(b.lines().count()));
            failures.push(format!(
                "{name} markdown: line {at}\n    file: {:?}\n    json: {:?}",
                a.lines().nth(at).unwrap_or("<end>"),
                b.lines().nth(at).unwrap_or("<end>")
            ));
        }
        if md_file == md_json && known(&name, "markdown") && !KNOWN.iter().any(|(f, c, _)| *f == name && *c == "*") {
            failures.push(format!("{name} markdown: listed as known but now equal"));
        }
        for m in modes_for(&name) {
            // An error is an outcome too: both paths must fail the same way.
            let a = chunks_rs::get_chunks(p, m, 3, 1, 3, 15).map(|c| serde_json::to_string(&c).unwrap()).map_err(|e| e.to_string());
            let b = chunks_rs::chunk_document(&json, m, 3, 1, 3, 15).map(|c| serde_json::to_string(&c).unwrap()).map_err(|e| e.to_string());
            let listed = KNOWN.iter().any(|(f, c, _)| *f == name && *c == *m)
                || (*m == "default" && name.strip_prefix("pdf/").is_some_and(|n| G38_PDF_DEFAULT.contains(&n)));
            match (a, b) {
                (a, b) if a == b && listed => failures.push(format!("{name} {m}: listed as known but now equal")),
                (a, b) if a == b => {}
                _ if known(&name, m) => {}
                (Ok(a), Ok(b)) => failures.push(format!("{name} {m}: {}", first_diff(&a, &b))),
                (a, b) => failures.push(format!("{name} {m}: file {:?} / json {:?}", a.err(), b.err())),
            }
        }
    }
    assert!(checked >= 60, "only {checked} fixtures produced JSON");
    assert!(failures.is_empty(), "{} of {} checks differ:\n{}", failures.len(), checked * 8, failures.join("\n"));
}

/// get_json -> from_json -> to_json is the identity: reading a document back
/// loses nothing the JSON says.
#[test]
fn documents_read_back_byte_identical() {
    for f in fixtures() {
        let Ok(json) = chunks_rs::get_json(f.to_str().unwrap()) else { continue };
        let doc = chunks_rs::Document::from_json(&json).unwrap();
        assert_eq!(doc.to_json(), json, "{}", f.display());
    }
}

#[test]
fn malformed_documents_are_refused_clearly() {
    let err = |j: &str| chunks_rs::chunk_document(j, "default", 3, 1, 3, 15).unwrap_err().to_string();
    assert!(err("{").contains("not a chunk-engine/document@1 document"));
    assert!(err(r#"{"schema":"chunk-engine/document@2","format":"docx","metadata":{},"blocks":[]}"#)
        .contains("unsupported schema 'chunk-engine/document@2'"));
    assert!(err(r#"{"schema":"chunk-engine/document@1","format":"docx","metadata":{},"blocks":[{"type":"poem","id":0}]}"#)
        .contains("unknown variant `poem`"));
    assert!(err(r#"{"schema":"chunk-engine/document@1","format":"docx","metadata":{},"blocks":[{"type":"paragraph","id":0}]}"#)
        .contains("missing field `text`"));
    assert!(err(r#"{"schema":"chunk-engine/document@1","format":"xyz","metadata":{},"blocks":[]}"#)
        .contains("chunking a 'xyz' document is not supported yet"));
    assert!(chunks_rs::render_markdown(r#"{"schema":"chunk-engine/document@1","format":"docx","metadata":{},"blocks":[]}"#)
        .unwrap()
        .is_empty());
}

fn word_fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("test_files/docx").join(name).to_str().unwrap().to_string()
}

/// Top-level paragraphs whose text occurs once in the document's markdown.
fn unique_paragraphs(doc: &serde_json::Value) -> Vec<usize> {
    let md = chunks_rs::render_markdown(&doc.to_string()).unwrap();
    let blocks = doc["blocks"].as_array().unwrap();
    (0..blocks.len())
        .filter(|&i| blocks[i]["type"] == "paragraph")
        .filter(|&i| blocks[i]["text"].as_str().is_some_and(|t| t.len() > 20 && md.matches(t).count() == 1))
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
    let (a, b) = (doc["blocks"][i]["text"].as_str().unwrap().to_string(), doc["blocks"][j]["text"].as_str().unwrap().to_string());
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
    let pic = blocks.iter().position(|b| b["type"] == "image" && b.get("paragraph").is_some()).unwrap();
    let owner = blocks[pic]["paragraph"].as_u64().unwrap();
    blocks.retain(|b| b["id"].as_u64() != Some(owner));
    let chunks = chunks_rs::chunk_document(&doc.to_string(), "default", 3, 1, 3, 15).unwrap();
    assert!(chunks.iter().any(|c| c.content.starts_with("[Image")), "{chunks:?}");
}

#[test]
fn a_pdf_edit_is_chunked_as_edited() {
    let pdf = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("test_files/pdf/arxiv_1706.03762_attention.pdf");
    let json = chunks_rs::get_json(pdf.to_str().unwrap()).unwrap();
    let mut doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let blocks = doc["blocks"].as_array_mut().unwrap();
    let i = blocks.iter().position(|b| b["type"] == "heading" && b["text"] == "Abstract").unwrap();
    blocks.remove(i);
    let md = chunks_rs::render_markdown(&doc.to_string()).unwrap();
    assert!(!md.contains("## Abstract"));
    assert!(chunks_rs::render_markdown(&json).unwrap().contains("## Abstract"));
    // Its section's text is still there, now under the previous heading.
    let chunks = chunks_rs::chunk_document(&doc.to_string(), "section", 3, 1, 3, 15).unwrap();
    assert!(chunks.iter().any(|c| c.content.contains("The dominant sequence transduction models")));
    assert!(chunks.iter().all(|c| c.metadata.get("section_heading").and_then(|h| h.as_str()) != Some("Abstract")));
}

fn pptx_fixtures() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("test_files");
    let mut out: Vec<PathBuf> = ["pptx", "potx", "potm", "ppsx", "ppsm"]
        .iter()
        .flat_map(|e| std::fs::read_dir(root.join(e)).unwrap().flatten().map(|d| d.path()).filter(move |p| p.extension().is_some_and(|x| x == *e)))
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
        let json = chunks_rs::get_json(f.to_str().unwrap()).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        assert_eq!(chunks_rs::Document::from_json(&json).unwrap().to_json(), json, "{}", f.display());
    }
    let doc = |name: &str| -> serde_json::Value {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("test_files/pptx").join(name);
        serde_json::from_str(&chunks_rs::get_json(p.to_str().unwrap()).unwrap()).unwrap()
    };
    let d = doc("poi_2411-Performance_Up.pptx");
    let hidden: Vec<u64> = d["annotations"]["slides"].as_array().unwrap().iter().filter(|s| s["hidden"] == true).map(|s| s["number"].as_u64().unwrap()).collect();
    assert_eq!(hidden, [13, 48]);
    let d = doc("corpus_sections.pptx");
    let sections: Vec<&str> = d["annotations"]["slides"].as_array().unwrap().iter().map(|s| s["section"].as_str().unwrap()).collect();
    assert_eq!(sections, ["Introduction", "Introduction", "Main Body", "Main Body"]);
    // Three rows whose last two cells are one merged cell: one cell, colspan 2.
    let d = doc("poi_shapes.pptx");
    let spans = d["blocks"].as_array().unwrap().iter().filter(|b| b["type"] == "table").flat_map(|b| b["rows"].as_array().unwrap()).filter(|r| r["cells"].as_array().unwrap().iter().any(|c| c["colspan"] == 2)).count();
    assert_eq!(spans, 3);
}

/// PowerPoint: a renamed title and a renamed section reach both outputs.
#[test]
fn a_pptx_edit_is_chunked_as_edited() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("test_files/pptx/corpus_sections.pptx");
    let mut doc: serde_json::Value = serde_json::from_str(&chunks_rs::get_json(p.to_str().unwrap()).unwrap()).unwrap();
    let h = doc["blocks"].as_array_mut().unwrap().iter_mut().find(|b| b["type"] == "heading" && b["text"] == "Body A").unwrap();
    h["text"] = "Body Renamed".into();
    for s in doc["annotations"]["slides"].as_array_mut().unwrap() {
        if s["section"] == "Main Body" {
            s["section"] = "Results".into();
        }
    }
    let json = doc.to_string();
    let md = chunks_rs::render_markdown(&json).unwrap();
    assert!(md.contains("## Slide 3: Body Renamed") && md.contains("# Results") && !md.contains("Main Body"), "{md}");
    let chunks = chunks_rs::chunk_document(&json, "section", 3, 1, 3, 15).unwrap();
    assert!(chunks.iter().any(|c| c.metadata["section_heading"] == "Results"));
    assert!(chunks.iter().all(|c| c.metadata["section_heading"] != "Main Body"));
}

/// Markdown and text: a block keeps its source as written; once a block is
/// edited and its `source` removed, it is rendered from its fields.
#[test]
fn a_markdown_edit_is_rendered_from_its_fields() {
    let json = chunks_rs::get_json_from_bytes(b"# Title\n\nHello   *world*.\n\n- a\n- b\n", "a.md").unwrap();
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), "# Title\n\nHello   *world*.\n\n- a\n- b\n");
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
