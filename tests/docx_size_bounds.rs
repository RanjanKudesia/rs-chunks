//! A 522,261-character single chunk is not a chunk (TECH_DEBT F5).
//!
//! Two unbounded sites in docx, both reachable only from pathological
//! documents — the largest table in an ordinary corpus file is 1,737 chars and
//! the largest window 3,552, against a 6,000 cap. The measurement gap between
//! those and the smallest affected fixture (39,673) is empty, which is what
//! makes this half of F5 safe to land without re-baselining ordinary output.
//!
//! Both bounds are hard since 0.7.0: a table is cut at its rows, each part with
//! the header rows, and a single row over the cap is cut between words.

use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("CARGO_MANIFEST_DIR has a parent")
        .join("test_files/docx")
        .join(name);
    assert!(p.is_file(), "required fixture missing: {}", p.display());
    p
}

fn max_chunk(name: &str, mode: &str) -> usize {
    let p = fixture(name);
    chunks_rs::formats::docx::chunk(p.to_str().unwrap(), mode, 3, 1, 3, 15)
        .unwrap_or_else(|e| panic!("{name} [{mode}]: {e}"))
        .iter()
        .map(|c| c.content.chars().count())
        .max()
        .unwrap_or(0)
}

/// The window bound is hard: nothing may exceed it, on any fixture.
#[test]
fn no_sliding_window_chunk_exceeds_the_cap() {
    for name in [
        "poi_bug65649.docx",
        "poi_bug59058.docx",
        "_stress_big_table.docx",
        "poi_drawing.docx",
    ] {
        let max = max_chunk(name, "sliding_window");
        assert!(
            max <= 6_000,
            "{name}: a sliding_window chunk is {max} chars, over the 6,000 cap"
        );
    }
}

/// One table of 522,261 characters, and one cell of 93,024.
#[test]
fn an_enormous_table_or_cell_is_split() {
    for name in ["poi_bug65649.docx", "poi_bug59058.docx"] {
        for mode in ["structural", "semantic", "sentence"] {
            let max = max_chunk(name, mode);
            assert!(max <= 6_000, "{name} [{mode}]: a chunk is {max} chars");
        }
    }
}

/// Ordinary documents must be untouched — this is what keeps the change inert.
#[test]
fn an_ordinary_document_is_unchanged() {
    let max = max_chunk("poi_drawing.docx", "structural");
    assert!(
        max < 6_000,
        "an ordinary document is near the cap ({max}); the headroom this change \
         relies on has gone"
    );
}
