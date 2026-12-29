//! Fixture-driven Markdown tests over `../test_files/md`, all modes.

use std::path::{Path, PathBuf};

use chunks_rs::document::{Block, Common};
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

/// The blocks of `.md` / `.txt` documents name their source lines.
#[test]
fn blocks_name_their_source_lines() {
    // BOM, front matter and blank lines count; CR LF, LF and lone CR each
    // end one line, a form feed none; rules belong to no block.
    let md =
        "\u{feff}---\r\ntitle: T\r\n---\r\n\r\nSetext\r---\ntwo\x0cpages\nstill two\n\n***\n\n\
              - a\n  wrapped\n- b\n\n```\ncode\n\n```\n\n---\n| h | i |\n|---|---|\n| 1 | 2 |\n";
    assert_eq!(
        lines(md.as_bytes(), "a.md"),
        [
            (5, 6),
            (7, 8),
            (12, 14),
            (12, 13),
            (14, 14),
            (16, 19),
            (22, 24)
        ]
    );
    let txt = "\r\n\r\nTITLE\r\n\r\none\rtwo\n\n- a\n- b\n\n\n";
    assert_eq!(
        lines(txt.as_bytes(), "a.txt"),
        [(3, 3), (5, 6), (8, 9), (8, 8), (9, 9)]
    );
    // Stale or nonsense values change nothing.
    let mut doc = md::to_document_from_bytes(md.as_bytes()).unwrap();
    let chunks = |d: &_| format!("{:?}", md::chunk_document(d, "default", 3, 1, 3, 15));
    let (before, markdown) = (chunks(&doc), md::markdown_from_document(&doc));
    for b in &mut doc.blocks {
        b.common_mut().location.line = Some(u32::MAX);
        b.common_mut().location.line_end = Some(0);
    }
    assert_eq!(chunks(&doc), before);
    assert_eq!(md::markdown_from_document(&doc), markdown);
}

/// `(line, line_end)` of every block, a list's items after the list.
fn lines(bytes: &[u8], name: &str) -> Vec<(u32, u32)> {
    let json = chunks_rs::get_json_from_bytes(bytes, name).unwrap();
    let doc: chunks_rs::Document = serde_json::from_str(&json).unwrap();
    let span = |c: &Common| {
        let a = c.location.line.expect("line");
        (a, c.location.line_end.unwrap_or(a))
    };
    let mut out = Vec::new();
    for b in &doc.blocks {
        out.push(span(b.common()));
        if let Block::List { items, .. } = b {
            out.extend(items.iter().map(|i| span(&i.common)));
        }
    }
    out
}

/// Over every fixture: a block's words are in its lines, and the top-level
/// ranges are in order without overlap.
#[test]
fn fixture_lines_hold_their_blocks() {
    // Letters and digits only: whitespace and Markdown marks aside.
    let ink = |s: &str| -> Vec<char> { s.chars().filter(|c| c.is_alphanumeric()).collect() };
    let within = |text: &str, lines: &[&str]| {
        let mut hay = ink(&lines.join("\n")).into_iter();
        ink(text).into_iter().all(|c| hay.any(|h| h == c))
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../test_files");
    let (mut checked, mut dirs) = (0, vec![root]);
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).unwrap().flatten() {
            let path = path.path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let ext = match path.extension().and_then(|e| e.to_str()) {
                Some(e @ ("md" | "txt")) => e,
                _ => continue,
            };
            let bytes = std::fs::read(&path).unwrap();
            let name = format!("a.{ext}");
            let source = chunks_rs::get_markdown_from_bytes(&bytes, "a.txt").unwrap(); // the whole file
            let source: Vec<&str> = source.split('\n').collect();
            let json = chunks_rs::get_json_from_bytes(&bytes, &name).unwrap();
            let doc: chunks_rs::Document = serde_json::from_str(&json).unwrap();
            let mut last = 0;
            for b in &doc.blocks {
                let at = &b.common().location;
                // A block of nothing but rules has no lines.
                let Some(a) = at.line else { continue };
                let z = at.line_end.unwrap_or(a);
                assert!(last < a && a <= z, "{path:?}: {a}-{z} after {last}");
                last = z;
                let range = &source[a as usize - 1..z as usize];
                let texts: Vec<&str> = match b {
                    Block::Heading { text, .. }
                    | Block::Paragraph { text, .. }
                    | Block::Code { text, .. } => vec![text],
                    Block::List { items, .. } => items.iter().map(|i| i.text.as_str()).collect(),
                    Block::Table { rows, .. } => rows
                        .iter()
                        .flat_map(|r| r.cells.iter().map(|c| c.text.as_str()))
                        .collect(),
                    _ => Vec::new(),
                };
                for t in texts {
                    assert!(
                        within(&t.replace("[Image: ", "").replace("[Image]", ""), range),
                        "{path:?}: {a}-{z} lacks {t:?}"
                    );
                }
                checked += 1;
            }
        }
    }
    assert!(checked > 1000, "{checked}");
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

/// Every part of a long fenced code block is a fenced block of its own.
#[test]
fn a_long_code_block_is_fenced_in_every_part() {
    let code: Vec<String> = (0..200)
        .map(|i| match i % 7 {
            0 => String::new(),
            _ => format!("let value_{i} = compute_something({i});"),
        })
        .collect();
    let text = format!(
        "# Title\n\nIntro.\n\n```rust\n{}\n```\n\nAfter.\n",
        code.join("\n")
    );
    for mode in MODES {
        let chunks = md::chunk_from_bytes(text.as_bytes(), mode, 9, 1, 3, 15).unwrap();
        let mut seen = 0;
        for c in chunks.iter().filter(|c| c.content.contains("let value_")) {
            let mut open = false;
            for line in c.content.lines() {
                if line.starts_with("```") {
                    assert_eq!(
                        line,
                        if open { "```" } else { "```rust" },
                        "{mode}: {}",
                        c.content
                    );
                    open = !open;
                } else if line.starts_with("let value_") {
                    assert!(open, "{mode}: code outside a fence: {}", c.content);
                    seen += 1;
                }
            }
            assert!(!open, "{mode}: unclosed fence: {}", c.content);
            assert!(c.content.chars().count() <= 6000);
        }
        // (sliding windows overlap)
        assert!(
            seen >= code.iter().filter(|l| !l.is_empty()).count(),
            "{mode}"
        );
    }
}

/// What another format's markdown escapes at a line start reads back here as
/// a plain paragraph with the original text.
#[test]
fn an_escaped_block_start_reads_back_as_a_paragraph() {
    for text in [
        "# not a heading",
        "1. not a list",
        "12) not a list",
        "> not a quote",
        "- not a list",
        "+ not a list",
        "* not a list",
        "| not | a table |",
        "```not a fence",
        "~~~not a fence",
        "---",
        "===",
        "-5 degrees, #hashtag, 3.5 kg",
    ] {
        // A `.docx` of one paragraph with that text.
        let md = {
            let json = serde_json::json!({
                "schema": "chunk-engine/document@1",
                "format": "docx",
                "metadata": {},
                "blocks": [{"type": "paragraph", "id": 0, "text": text}],
            });
            chunks_rs::render_markdown(&json.to_string()).unwrap()
        };
        let read: serde_json::Value =
            serde_json::from_str(&chunks_rs::get_json_from_bytes(md.as_bytes(), "a.md").unwrap())
                .unwrap();
        let blocks = read["blocks"].as_array().unwrap();
        assert_eq!(blocks.len(), 1, "{md:?}");
        assert_eq!(blocks[0]["type"], "paragraph", "{md:?}");
        assert_eq!(blocks[0]["text"], text, "{md:?}");
    }
}

#[test]
fn a_fence_closes_only_as_commonmark_says() {
    let source = "````md\n```\n# not a heading\n```\n````\n\n```a``` is inline\n\n# Real\n\n```\nx\n```py\ny\n```\n";
    let doc = md::to_document_from_bytes(source.as_bytes()).unwrap();
    let code: Vec<&str> = doc
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Code { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(code, ["```\n# not a heading\n```", "x\n```py\ny"]);
    assert!(doc
        .blocks
        .iter()
        .any(|b| matches!(b, Block::Heading { text, .. } if text == "Real")));
    let chunks = md::chunk_document(&doc, "default", 3, 1, 3, 15).unwrap();
    let from_file =
        chunks_rs::get_chunks_from_bytes(source.as_bytes(), "a.md", "default", 3, 1, 3, 15)
            .unwrap();
    assert_eq!(
        chunks.iter().map(|c| &c.content).collect::<Vec<_>>(),
        from_file.iter().map(|c| &c.content).collect::<Vec<_>>()
    );
}

#[test]
fn a_fence_inside_notebook_code_does_not_end_the_cell() {
    let nb = "{\"nbformat\":4,\"nbformat_minor\":5,\"metadata\":{},\"cells\":[{\"cell_type\":\"code\",\"metadata\":{},\"execution_count\":1,\"source\":[\"s = \\\"\\\"\\\"\\n\",\"```\\n\",\"# not a heading\\n\",\"\\\"\\\"\\\"\"],\"outputs\":[]}]}";
    let chunks =
        chunks_rs::get_chunks_from_bytes(nb.as_bytes(), "a.ipynb", "default", 3, 1, 3, 15).unwrap();
    assert_eq!(chunks.len(), 1, "{chunks:?}");
    assert!(chunks[0].content.contains("# not a heading\n\"\"\""));
}
