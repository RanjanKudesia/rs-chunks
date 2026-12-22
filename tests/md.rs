//! Fixture-driven Markdown tests over `../test_files/md`, all modes.

use std::path::{Path, PathBuf};

use chunks_rs::formats::md;

fn md_fixtures() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("test_files")
        .join("md");
    let mut out: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
        .collect();
    out.sort();
    assert!(!out.is_empty(), "no .md fixtures in {}", dir.display());
    out
}

const MODES: &[&str] = &[
    "default",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

#[test]
fn all_modes_all_fixtures_well_formed() {
    for path in md_fixtures() {
        let p = path.to_str().unwrap();
        for mode in MODES {
            let chunks = md::chunk(p, mode, 3, 1, 3, 15)
                .unwrap_or_else(|e| panic!("md {mode} failed for {p}: {e}"));
            assert!(!chunks.is_empty(), "no chunks: {p} [{mode}]");
            for c in &chunks {
                assert!(!c.content_type.is_empty());
                assert!(
                    c.metadata.is_object(),
                    "metadata must be object: {p} [{mode}]"
                );
            }
        }
    }
}

#[test]
fn to_markdown_returns_source_text() {
    for path in md_fixtures() {
        let p = path.to_str().unwrap();
        let md_text = md::to_markdown(p).unwrap();
        assert!(!md_text.is_empty(), "empty markdown for {p}");
    }
}

#[test]
fn invalid_mode_and_extension_fail_cleanly() {
    let p = md_fixtures()[0].to_str().unwrap().to_string();
    assert!(md::chunk(&p, "nonsense", 3, 1, 3, 15).is_err());
    assert!(md::chunk("foo.pdf", "default", 3, 1, 3, 15).is_err());
}

#[test]
fn a_blank_line_inside_a_list_does_not_end_it() {
    use chunks_rs::document::Block;
    let chunks = |md: &str| -> Vec<String> {
        md::chunk_from_bytes(md.as_bytes(), "default", 3, 1, 3, 15)
            .unwrap()
            .into_iter()
            .map(|c| c.content)
            .collect()
    };
    let loose = "- one\n\n  more of one\n\n- two\n\n\n  - inside two\n\nAfter.\n";
    let doc = md::to_document_from_bytes(loose.as_bytes()).unwrap();
    let [Block::List { items, .. }, Block::Paragraph { common, .. }] = &doc.blocks[..] else {
        panic!("{:?}", doc.blocks);
    };
    let got: Vec<(u32, &str)> = items.iter().map(|i| (i.level, i.text.as_str())).collect();
    assert_eq!(got, [(0, "one more of one"), (0, "two"), (1, "inside two")]);
    assert_eq!(common.source.as_deref(), Some("After.\n"));
    let from_doc = md::chunk_document(&doc, "default", 3, 1, 3, 15).unwrap();
    assert_eq!(
        from_doc.into_iter().map(|c| c.content).collect::<Vec<_>>(),
        chunks(loose)
    );
    assert_eq!(md::markdown_from_document(&doc), loose);
    // A change of marker, a paragraph, a fence or a rule still ends it.
    for apart in [
        "- a\n\n* b\n",
        "- a\n\n1. b\n",
        "1. a\n\n1) b\n",
        "- a\n\n b\n",
        "- a\n\n      code\n",
        "- a\n\n  ```\n  x\n  ```\n",
        "- a\n\n* * *\n\n- b\n",
    ] {
        let doc = md::to_document_from_bytes(apart.as_bytes()).unwrap();
        let Block::List { items, .. } = &doc.blocks[0] else {
            panic!("{apart:?}");
        };
        assert!(doc.blocks.len() > 1 && items.len() == 1, "{apart:?}");
    }
}
