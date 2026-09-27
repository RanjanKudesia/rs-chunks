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
        .filter_map(|c| c["rowspan"].as_u64().map(|n| (c["text"].as_str().unwrap().to_string(), n)))
        .collect();
    assert_eq!(spans, [("Engineering".to_string(), 3), ("Marketing".to_string(), 2)]);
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
    assert_eq!(&markers[..10], ["1.", "2.", "3.", "4.", "5.", "6.", "7.", "8.", "9.", "10."]);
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
    let e = chunks_rs::get_json_from_bytes(b"a,b\n1,2\n", "t.csv").unwrap_err().to_string();
    assert!(e.contains("get_json does not support '.csv'"), "{e}");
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
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../test_files").join(dir);
        for e in std::fs::read_dir(root).unwrap().flatten() {
            let Ok(json) = chunks_rs::get_json(e.path().to_str().unwrap()) else { continue };
            let d: Value = serde_json::from_str(&json).unwrap();
            let mut ids = Vec::new();
            walk(d["blocks"].as_array().unwrap(), &mut ids);
            assert!(ids.windows(2).all(|w| w[0] < w[1]), "{}: {ids:?}", e.path().display());
            checked += 1;
        }
    }
    assert!(checked >= 60, "only {checked} fixtures checked");
}
