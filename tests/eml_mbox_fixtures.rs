//! Dedicated fixture-driven tests for the email family (.eml / .mbox).
//!
//! Requires the workspace fixture corpus at ../test_files (not shipped with the
//! crate). Like tests/dispatch_smoke.rs, a missing/moved corpus fails loudly
//! via the fixture-count guards instead of silently testing nothing.

use std::path::PathBuf;

use chunks_rs::{get_chunks, get_chunks_from_bytes, get_markdown};

fn fixtures(dir: &str, ext: &str) -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("test_files")
        .join(dir);
    let mut out: Vec<PathBuf> = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case(ext))
                == Some(true)
                && std::fs::metadata(p)
                    .map(|m| m.len() < 10 * 1024 * 1024)
                    .unwrap_or(false)
        })
        .collect();
    out.sort();
    out
}

#[test]
fn eml_corpus_chunks_cleanly() {
    let files = fixtures("eml", "eml");
    // Guard: a missing corpus must fail loudly, not pass vacuously.
    assert!(
        files.len() >= 10,
        "expected >= 10 .eml fixtures, found {}",
        files.len()
    );

    let mut ok = 0;
    let mut total_chunks = 0;
    for path in &files {
        let p = path.to_str().unwrap();
        for mode in ["default", "semantic"] {
            match get_chunks(p, mode, 3, 1, 3, 15) {
                Ok(chunks) => {
                    if mode == "default" {
                        ok += 1;
                        total_chunks += chunks.len();
                    }
                    for c in &chunks {
                        assert!(!c.content_type.is_empty(), "empty content_type: {p}");
                        assert!(c.metadata.is_object(), "metadata not an object: {p}");
                    }
                }
                Err(e) => {
                    // Malformed fixtures (stalwart_malformed_*) may fail — cleanly.
                    assert!(!e.to_string().is_empty(), "empty error for {p}");
                }
            }
        }
    }
    // The corpus is mostly well-formed mail: parsing must actually work, not
    // just not-crash.
    assert!(
        ok * 2 >= files.len(),
        "only {ok}/{} .eml fixtures chunked Ok",
        files.len()
    );
    assert!(
        total_chunks > 0,
        "no chunks produced from the whole .eml corpus"
    );
}

#[test]
fn eml_markdown_and_bytes_roundtrip() {
    let files = fixtures("eml", "eml");
    assert!(
        files.len() >= 10,
        "expected >= 10 .eml fixtures, found {}",
        files.len()
    );

    let mut md_nonempty = 0;
    for path in files.iter().take(10) {
        let p = path.to_str().unwrap();
        if let Ok(md) = get_markdown(p) {
            if !md.trim().is_empty() {
                md_nonempty += 1;
            }
        }
        // Bytes API must agree with the path API (same routing, no temp file).
        let bytes = std::fs::read(p).unwrap();
        let via_path = get_chunks(p, "default", 3, 1, 3, 15);
        let via_bytes = get_chunks_from_bytes(&bytes, "x.eml", "default", 3, 1, 3, 15);
        match (via_path, via_bytes) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "bytes != path for {p}"),
            (Err(_), Err(_)) => {}
            (a, b) => panic!("path/bytes disagree on success for {p}: {a:?} vs {b:?}"),
        }
    }
    assert!(
        md_nonempty > 0,
        "no .eml fixture produced non-empty markdown"
    );
}

#[test]
fn mbox_corpus_chunks_cleanly() {
    let files = fixtures("mbox", "mbox");
    assert!(
        files.len() >= 5,
        "expected >= 5 .mbox fixtures, found {}",
        files.len()
    );

    let mut total_chunks = 0;
    for path in &files {
        let p = path.to_str().unwrap();
        match get_chunks(p, "default", 3, 1, 3, 15) {
            Ok(chunks) => {
                total_chunks += chunks.len();
                for c in &chunks {
                    assert!(!c.content_type.is_empty(), "empty content_type: {p}");
                    assert!(c.metadata.is_object(), "metadata not an object: {p}");
                }
            }
            Err(e) => assert!(!e.to_string().is_empty(), "empty error for {p}"),
        }
    }
    assert!(
        total_chunks > 0,
        "no chunks produced from the whole .mbox corpus"
    );
}

#[test]
fn an_address_header_keeps_its_brackets() {
    let eml = b"From: Ann <ann@example.com>\r\nTo: <bo@example.com>, Cy <cy@example.com>\r\nSubject: s\r\n\r\nhi\r\n";
    let p = std::env::temp_dir().join("address_brackets.eml");
    std::fs::write(&p, eml).unwrap();
    let path = p.to_str().unwrap();
    let chunks = chunks_rs::get_chunks(path, "default", 3, 1, 3, 15).unwrap();
    let md = chunks_rs::get_markdown(path).unwrap();
    let _ = std::fs::remove_file(&p);
    let text: String = chunks.iter().map(|c| c.content.clone()).collect();
    assert!(text.contains("From: Ann <ann@example.com>"), "{text}");
    assert!(text.contains("Cy <cy@example.com>"), "{text}");
    assert!(md.contains("**From:** Ann \\<ann@example.com>"), "{md}");
}

#[test]
fn a_part_read_as_the_body_is_not_also_an_attachment() {
    let markdown = |content: &str| {
        let raw = format!("From: a@b.c\nMIME-Version: 1.0\nContent-Type: {content}");
        chunks_rs::get_markdown_from_bytes(raw.as_bytes(), "a.eml").unwrap()
    };
    for (content, text) in [
        // A boundary no line matches, one never closed, and a body that
        // mail-parser files as an attachment.
        (
            "multipart/mixed; boundary=A\n\n--B\n\nkept\n--B--\n",
            "kept",
        ),
        ("multipart/mixed; boundary=A\n\n--A\n\nkept\n", "kept"),
        ("text/enriched\n\n<bold>kept</bold>\n", "kept"),
    ] {
        let got = markdown(content);
        assert_eq!(got.matches(text).count(), 1, "{got:?}");
        assert!(!got.contains("## Attachments"), "{got:?}");
    }
    // A named file stays an attachment, with its text once.
    let got = markdown("text/plain\nContent-Disposition: attachment; filename=a.txt\n\nkept\n");
    assert_eq!(got.matches("kept").count(), 1, "{got:?}");
    assert!(got.contains("- a.txt (text/plain)"), "{got:?}");
}
