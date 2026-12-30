//! `get_json` against real fixtures: every expectation here was read off the
//! fixture's own XML (vMerge runs, commentsExtended threading, numbering.xml),
//! not off the engine's output.

use std::path::PathBuf;

use serde_json::Value;

fn fixture(dir: &str, name: &str) -> PathBuf {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("CARGO_MANIFEST_DIR has a parent")
        .join("test_files")
        .join(dir)
        .join(name);
    assert!(p.is_file(), "required fixture missing: {}", p.display());
    p
}

fn doc(dir: &str, name: &str) -> Value {
    let json = chunks_rs::get_json(fixture(dir, name).to_str().unwrap()).unwrap();
    serde_json::from_str(&json).unwrap()
}

#[test]
fn vertical_merges_are_rowspans() {
    let d = doc("docx", "tables.docx");
    let spans: Vec<(String, u64)> = d["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["type"] == "table")
        .flat_map(|b| b["rows"].as_array().unwrap().iter())
        .flat_map(|r| r["cells"].as_array().unwrap().iter())
        .filter_map(|c| {
            c["rowspan"]
                .as_u64()
                .map(|n| (c["text"].as_str().unwrap().to_string(), n))
        })
        .collect();
    assert_eq!(
        spans,
        [("Engineering".to_string(), 3), ("Marketing".to_string(), 2)]
    );
}

#[test]
fn comment_replies_thread_to_their_parent() {
    let d = doc("docx", "corpus_comments.docx");
    let c = d["annotations"]["comments"].as_array().unwrap();
    assert_eq!(c.len(), 3);
    assert_eq!(c[1]["parent"], "1");
    assert_eq!(c[1]["resolved"], true);
    assert!(c[0].get("parent").is_none());
    assert_eq!(c[2]["blocks"], serde_json::json!([1]));
    // Each comment once, though the file marks both its range and its reference.
    assert_eq!(d["blocks"][0]["comments"], serde_json::json!(["1", "2"]));
    assert_eq!(d["blocks"][1]["comments"], serde_json::json!(["3"]));
}

#[test]
fn list_numbering_continues_across_interruptions_like_word() {
    // lists.docx: one List Number list (numId 5) runs 1-8, is interrupted by a
    // heading, and resumes at 9 - Word keeps counting a list across headings.
    let d = doc("docx", "lists.docx");
    let markers: Vec<&str> = d["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["type"] == "list" && b["ordered"] == true)
        .flat_map(|b| b["items"].as_array().unwrap().iter())
        .filter(|i| i["level"] == 0)
        .map(|i| i["marker"].as_str().unwrap())
        .collect();
    assert_eq!(
        &markers[..10],
        ["1.", "2.", "3.", "4.", "5.", "6.", "7.", "8.", "9.", "10."]
    );
}

#[test]
fn format_is_the_real_extension_and_schema_is_tagged() {
    let d = doc("docm", "tika_03_testWORD_macros.docm");
    assert_eq!(d["format"], "docm");
    assert_eq!(d["schema"], "chunk-engine/document@1");
}

#[test]
fn bytes_and_path_agree_and_output_is_deterministic() {
    let p = fixture("docx", "all_round.docx");
    let bytes = std::fs::read(&p).unwrap();
    let a = chunks_rs::get_json(p.to_str().unwrap()).unwrap();
    let b = chunks_rs::get_json_from_bytes(&bytes, "all_round.docx").unwrap();
    assert_eq!(a, b);
    assert_eq!(a, chunks_rs::get_json_from_bytes(&bytes, "x.docx").unwrap());
}

#[test]
fn unsupported_formats_say_so_instead_of_guessing() {
    let e = chunks_rs::get_json_from_bytes(b"a,b\n1,2\n", "t.xyz")
        .unwrap_err()
        .to_string();
    assert!(e.contains("get_json does not support '.xyz'"), "{e}");
    assert!(chunks_rs::get_json_from_bytes(b"not a zip", "t.docx").is_err());
}

/// Ids increase in reading order — a list before its items, a text box before
/// its contents, a table before the tables nested in its cells — so sorting by
/// id reproduces the document. Checked across every Word-family fixture.
#[test]
fn ids_increase_in_reading_order() {
    fn walk(blocks: &[Value], out: &mut Vec<u64>) {
        for b in blocks {
            out.push(b["id"].as_u64().unwrap());
            for i in b["items"].as_array().into_iter().flatten() {
                out.push(i["id"].as_u64().unwrap());
            }
            walk(b["blocks"].as_array().map_or(&[][..], |v| v), out);
            for r in b["rows"].as_array().into_iter().flatten() {
                for c in r["cells"].as_array().into_iter().flatten() {
                    walk(c["blocks"].as_array().map_or(&[][..], |v| v), out);
                }
            }
        }
    }
    let mut checked = 0;
    for dir in ["docx", "docm", "dotx", "dotm", "docx_synthetic"] {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../test_files")
            .join(dir);
        for e in std::fs::read_dir(root).unwrap().flatten() {
            let Ok(json) = chunks_rs::get_json(e.path().to_str().unwrap()) else {
                continue;
            };
            let d: Value = serde_json::from_str(&json).unwrap();
            let mut ids = Vec::new();
            walk(d["blocks"].as_array().unwrap(), &mut ids);
            assert!(
                ids.windows(2).all(|w| w[0] < w[1]),
                "{}: {ids:?}",
                e.path().display()
            );
            checked += 1;
        }
    }
    assert!(checked >= 60, "only {checked} fixtures checked");
}

#[test]
fn pages_follow_word_layout_when_word_saved_it() {
    // poi_02_45690.docm: Word's own count (docProps/app.xml) is 2; the old
    // per-paragraph rule said 1.
    let d = doc("docm", "poi_02_45690.docm");
    assert_eq!(
        d["pagination"],
        serde_json::json!({ "basis": "layout", "pages": 2, "estimated": true })
    );
}

#[test]
fn pages_are_estimated_without_a_saved_layout() {
    // large_document.docx: 21 explicit page breaks, no saved layout.
    let d = doc("docx", "large_document.docx");
    assert_eq!(d["pagination"]["basis"], "estimated");
    assert!(d["pagination"]["pages"].as_u64().unwrap() >= 22);
    // corpus_comments.docx: no break either, and a short file is one page.
    let d = doc("docx", "corpus_comments.docx");
    assert_eq!(d["pagination"]["basis"], "estimated");
    assert_eq!(d["blocks"][0]["location"]["page"], 1);
}

#[test]
fn every_block_knows_its_heading_path() {
    let d = doc("docx", "all_round.docx");
    let block = |id: u64| {
        d["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["id"] == id)
            .unwrap()
            .clone()
    };
    // #29 "Simple tables have…" sits under Sample Document > Tables > Simple Tables.
    assert_eq!(block(29)["heading_path"], serde_json::json!([0, 27, 28]));
    // A heading's path is its ancestors, not itself.
    assert_eq!(block(28)["heading_path"], serde_json::json!([0, 27]));
    assert!(block(0).get("heading_path").is_none());
    // The explicit page break after #23 starts page 2.
    assert_eq!(block(23)["location"]["page"], 1);
    assert_eq!(block(25)["location"]["page"], 2);
}

#[test]
fn binary_office_and_ods_report_document_properties() {
    for (dir, name, author) in [
        ("doc", "sample.doc", Some("yanqing")),
        ("ods", "phpspreadsheet_DefinedNames.ods", Some("Mark Baker")),
        ("excel", "poi_WithChart.xls", Some("Nick Burch")),
    ] {
        let meta = doc(dir, name)["metadata"].clone();
        assert!(meta["created"].is_string(), "{name}: {meta}");
        if let Some(author) = author {
            assert_eq!(meta["author"], author, "{name}");
        }
    }
}

fn creators(chunks: &[chunks_rs::Chunk]) -> Vec<Value> {
    assert!(!chunks.is_empty());
    chunks
        .iter()
        .map(|c| c.metadata["document_metadata"]["creator"].clone())
        .collect()
}

/// The chunks of a `get_json` document after `edit`, as `creator` values.
fn creators_from_json(d: &Value) -> Vec<Value> {
    let json = d.to_string();
    creators(&chunks_rs::chunk_document(&json, "default", 3, 1, 3, 15).unwrap())
}

#[test]
fn odt_author_is_the_initial_creator_and_chunks_keep_the_last_one() {
    let name = "odftoolkit_BigTable.odt";
    let d = doc("odt", name);
    assert_eq!(d["metadata"]["author"], "st");
    assert_eq!(d["metadata"]["last_modified_by"], "Svante Schubert");

    let path = fixture("odt", name);
    let file = chunks_rs::get_chunks(path.to_str().unwrap(), "default", 3, 1, 3, 15).unwrap();
    for c in creators(&file).into_iter().chain(creators_from_json(&d)) {
        assert_eq!(c, "Svante Schubert");
    }

    // A file that never says who saved it has no creator, whoever wrote it.
    let d = doc("odp", "odftoolkit_LibCon_Tokyo_with_Notes.odp");
    assert_eq!(d["metadata"]["author"], "Svante Schubert");
    assert!(creators_from_json(&d).iter().all(Value::is_null));
}

#[test]
fn odt_json_from_0_7_still_names_its_creator() {
    let mut d = doc("odt", "odftoolkit_BigTable.odt");
    d["metadata"] = serde_json::json!({
        "author": "Svante Schubert",
        "custom": {"source_type": "odt", "title": null, "creator": "Svante Schubert"},
    });
    assert!(creators_from_json(&d)
        .iter()
        .all(|c| c == "Svante Schubert"));
    // There `author` is the only typed name, so an edit to it is honoured.
    d["metadata"]["author"] = "Edited".into();
    assert!(creators_from_json(&d).iter().all(|c| c == "Edited"));
}
