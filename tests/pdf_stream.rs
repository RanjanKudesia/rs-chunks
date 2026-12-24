//! Streaming PDF must equal batch PDF, exactly.
//!
//! The two go through different code — batch returns a `Vec`, streaming pushes
//! through a channel from a worker thread — and nothing else would catch them
//! drifting. This is the same guarantee `xlsx_stream.rs` enforces for
//! spreadsheets, for the same reason.

use std::path::PathBuf;
use std::time::Instant;

use chunks_rs::formats::pdf;

const MODES: &[&str] = &[
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

fn corpus() -> Vec<PathBuf> {
    let dir: PathBuf = [env!("CARGO_MANIFEST_DIR"), "..", "test_files", "pdf"]
        .iter()
        .collect();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("fixtures")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("pdf"))
        .collect();
    files.sort();
    files
}

/// Skip the two fixtures whose size makes a 7-mode sweep take minutes; they are
/// covered on their own below.
fn is_huge(path: &PathBuf) -> bool {
    std::fs::metadata(path)
        .map(|m| m.len() > 8_000_000)
        .unwrap_or(false)
}

#[test]
fn stream_matches_batch_for_every_mode() {
    let mut compared = 0;
    for path in corpus().iter().filter(|p| !is_huge(p)) {
        let name = path.to_string_lossy().to_string();
        for mode in MODES {
            let batch = pdf::chunk(&name, mode, 3, 1, 3, 15);
            let streamed: Result<Vec<_>, _> = pdf::stream(&name, mode, 3, 1, 3, 15)
                .expect("construct")
                .collect();

            match (batch, streamed) {
                (Ok(batch), Ok(streamed)) => {
                    assert_eq!(batch.len(), streamed.len(), "{name} :: {mode}: chunk count");
                    for (i, (b, s)) in batch.iter().zip(&streamed).enumerate() {
                        assert_eq!(b.content, s.content, "{name} :: {mode}: content of chunk {i}");
                        assert_eq!(b.content_type, s.content_type, "{name} :: {mode}: type of chunk {i}");
                        // The one difference: `default` streams a page at a time,
                        // and the structured document's block ids depend on the
                        // whole document's type sizes, so its stream has none.
                        let mut b = b.metadata.clone();
                        if *mode == "default" {
                            let ids = b.as_object_mut().unwrap().remove("blocks");
                            assert!(ids.is_some(), "{name}: batch chunk {i} names no blocks");
                        }
                        assert_eq!(b, s.metadata, "{name} :: {mode}: metadata of chunk {i}");
                    }
                    compared += 1;
                }
                (Err(batch), Err(streamed)) => {
                    assert_eq!(
                        batch.to_string(),
                        streamed.to_string(),
                        "{name} :: {mode}: the two paths must fail the same way"
                    );
                    compared += 1;
                }
                (batch, streamed) => panic!(
                    "{name} :: {mode}: one path failed and the other did not — batch ok={}, stream ok={}",
                    batch.is_ok(),
                    streamed.is_ok()
                ),
            }
        }
    }
    assert!(
        compared >= 140,
        "only {compared} comparisons — the corpus shrank"
    );
}

/// [#55](TECH_DEBT.md): construction used to do the entire parse. On a
/// 5,000-page document that was over a second before the caller got anything
/// back, and the whole point of a stream is that it does not.
#[test]
fn construction_does_not_parse_the_document() {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "..",
        "test_files",
        "pdf",
        "sample-5000-page.pdf",
    ]
    .iter()
    .collect();
    if !path.exists() {
        return;
    }
    let name = path.to_string_lossy().to_string();

    let started = Instant::now();
    let stream = pdf::stream(&name, "default", 3, 1, 3, 15).expect("construct");
    let construction = started.elapsed();

    // Reading a 5 MB file is all construction may do. The full parse is ~1.5 s,
    // so this bound is loose enough not to be flaky and tight enough to fail if
    // the work moves back.
    assert!(
        construction.as_millis() < 200,
        "construction took {construction:?} — it is parsing again"
    );

    // And the stream still delivers: the worker is doing the work meanwhile.
    assert!(stream.take(3).count() == 3, "no chunks arrived");
}

/// A consumer that stops early must not leave the worker wedged.
#[test]
fn abandoning_a_stream_early_is_clean() {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "..",
        "test_files",
        "pdf",
        "sample-5000-page.pdf",
    ]
    .iter()
    .collect();
    if !path.exists() {
        return;
    }
    let name = path.to_string_lossy().to_string();
    let mut stream = pdf::stream(&name, "default", 3, 1, 3, 15).expect("construct");
    assert!(stream.next().is_some());
    drop(stream);
}

/// A failure reaches the caller whichever path it takes.
#[test]
fn a_text_less_pdf_reports_its_error_through_the_stream() {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "..",
        "test_files",
        "pdf",
        "large-doc.pdf",
    ]
    .iter()
    .collect();
    if !path.exists() {
        return;
    }
    let name = path.to_string_lossy().to_string();
    let first = pdf::stream(&name, "default", 3, 1, 3, 15)
        .expect("construct")
        .next();
    match first {
        Some(Err(error)) => assert!(error.to_string().contains("no extractable text"), "{error}"),
        other => panic!("expected an error, got {:?}", other.map(|r| r.is_ok())),
    }
}

/// A path that is not a PDF is a caller error and is refused up front, since
/// nothing about it needs parsing to discover.
#[test]
fn a_non_pdf_path_is_refused_at_construction() {
    assert!(pdf::stream("notes.txt", "default", 3, 1, 3, 15).is_err());
}

/// Every chunk of a PDF says which pages it holds, the same from the file, the
/// structured document and the stream.
#[test]
fn chunks_say_which_pages_they_hold() {
    let pages = [
        "Alpha is on the first page.",
        "Bravo is on the second page.",
    ];
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
    ];
    for (i, text) in pages.iter().enumerate() {
        let stream = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
             /Resources << /Font << /F1 7 0 R >> >> >>",
            4 + 2 * i
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
    }
    let xref = bytes.len();
    let size = objects.len() + 1;
    bytes.extend(format!("xref\n0 {size}\n0000000000 65535 f \n").bytes());
    for offset in offsets {
        bytes.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    bytes.extend(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF").bytes(),
    );

    let doc = pdf::to_document_from_bytes(&bytes).expect("document");
    for mode in MODES {
        let file = pdf::chunk_from_bytes(&bytes, mode, 3, 1, 3, 15).expect(mode);
        let json = pdf::chunk_document(&doc, mode, 3, 1, 3, 15).expect(mode);
        let streamed: Vec<_> = pdf::stream_from_bytes(bytes.clone(), mode, 3, 1, 3, 15)
            .collect::<Result<_, _>>()
            .expect(mode);
        for ((f, j), s) in file.iter().zip(&json).zip(&streamed) {
            let want = |word: &str, page: u64| f.content.contains(word).then_some(page);
            let start = want("Alpha", 1).or(want("Bravo", 2)).expect("text");
            let end = want("Bravo", 2).or(want("Alpha", 1)).expect("text");
            for c in [f, j, s] {
                assert_eq!(c.metadata["page_start"], start, "{mode}: {}", c.content);
                assert_eq!(c.metadata["page_end"], end, "{mode}: {}", c.content);
            }
        }
    }
}
