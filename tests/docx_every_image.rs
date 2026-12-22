//! Every image in a paragraph survives every output (#13).
//!
//! poi_VariousPictures.docx holds five drawings in ONE paragraph: .wmf, .png,
//! .pict, .emf, .jpeg. The engine extracts the two web formats. Readers that
//! looked only at a paragraph's first drawing saw the .wmf, could not extract
//! it, and returned no image at all — markdown, section and semantic did.

use std::path::PathBuf;

fn bytes() -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../test_files/docx/poi_VariousPictures.docx");
    std::fs::read(&p).unwrap_or_else(|e| panic!("required fixture missing: {}: {e}", p.display()))
}

fn names(images: &[(String, Vec<u8>)]) -> Vec<String> {
    let mut v: Vec<String> = images.iter().map(|(n, _)| n.clone()).collect();
    v.sort();
    v
}

const EXPECTED: [&str; 2] = ["60d81dd28206006e.png", "81ae77be6f879c78.jpeg"];

#[test]
fn every_chunk_mode_extracts_both_web_images() {
    let data = bytes();
    for mode in [
        "default",
        "section",
        "semantic",
        "structural",
        "sentence",
        "page_aware",
        "sliding_window",
    ] {
        let (_, images) =
            chunks_rs::get_chunks_with_images_from_bytes(&data, "p.docx", mode, 3, 1, 3, 15)
                .unwrap();
        assert_eq!(names(&images), EXPECTED, "mode {mode}");
    }
}

#[test]
fn markdown_references_both_and_keeps_a_placeholder_for_each_other_drawing() {
    let data = bytes();
    let (md, images) = chunks_rs::get_markdown_with_images_from_bytes(&data, "p.docx").unwrap();
    assert_eq!(names(&images), EXPECTED);
    for n in EXPECTED {
        assert!(md.contains(&format!("![]({n})")), "{n} not referenced");
    }
    let text = chunks_rs::get_markdown_from_bytes(&data, "p.docx").unwrap();
    assert_eq!(
        text.matches("[Image").count(),
        5,
        "one placeholder per drawing:\n{text}"
    );
}
