//! PDF parsing, against the real corpus.
//!
//! These pin the behaviour the owned parser was built for ([#57], [#74]): images
//! nested in Form XObjects, text recovered from fonts that carry their encoding
//! in the font program rather than the dictionary, and multi-column reading
//! order. Every assertion is measured against a fixture, not a count.

use std::path::PathBuf;

use chunks_rs::formats::pdf;

fn fixture(name: &str) -> String {
    let path: PathBuf = [env!("CARGO_MANIFEST_DIR"), "..", "test_files", "pdf", name]
        .iter()
        .collect();
    path.to_string_lossy().to_string()
}

fn markdown(name: &str) -> String {
    pdf::to_markdown(&fixture(name)).expect("markdown")
}

fn images(name: &str) -> Vec<(String, Vec<u8>)> {
    pdf::to_markdown_with_images(&fixture(name))
        .expect("images")
        .1
}

/// [#57]: the page's `/XObject` offers one *Form*, and the five images live in
/// the form's own resources. Walking the content stream is what finds them.
#[test]
fn images_nested_in_a_form_xobject_are_extracted() {
    let images = images("pdfjs_images.pdf");
    assert_eq!(
        images.len(),
        5,
        "{:?}",
        images.iter().map(|(n, _)| n).collect::<Vec<_>>()
    );
    for (name, bytes) in &images {
        assert!(name.starts_with("image_p1_"), "{name}");
        assert!(
            bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "{name} is not a PNG"
        );
    }
}

/// Every `![](…)` the markdown emits must name a file `list_images` returns —
/// the two entry points may not disagree about what a page holds.
#[test]
fn every_image_reference_resolves_to_an_extracted_image() {
    for name in [
        "pdfjs_images.pdf",
        "pdfjs_S2.pdf",
        "arxiv_1706.03762_attention.pdf",
        "sample-pdf.pdf",
    ] {
        let (markdown, images) = pdf::to_markdown_with_images(&fixture(name)).expect("parse");
        let keys: Vec<&str> = images.iter().map(|(n, _)| n.as_str()).collect();
        for reference in markdown.match_indices("![](").map(|(i, _)| {
            let rest = &markdown[i + 4..];
            &rest[..rest.find(')').unwrap_or(0)]
        }) {
            assert!(
                keys.contains(&reference),
                "{name}: markdown references {reference}, which is not extracted"
            );
        }
    }
}

/// A JPEG is passed through as the file it already is, rather than re-encoded.
#[test]
fn a_jpeg_image_is_returned_untouched() {
    let images = images("sample-pdf.pdf");
    let (name, bytes) = images
        .iter()
        .find(|(n, _)| n.ends_with(".jpg"))
        .expect("a jpeg");
    assert!(
        bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "{name} has no JPEG SOI"
    );
    assert!(bytes.ends_with(&[0xFF, 0xD9]), "{name} has no JPEG EOI");
}

/// TeX's maths fonts are symbolic, name no `/Encoding`, and carry no
/// `/ToUnicode`; their encoding is in the clear inside the font program. Reading
/// it recovers 28,000 characters on this fixture alone.
#[test]
fn text_is_recovered_from_a_font_programs_own_encoding() {
    let text = markdown("arxiv_2005.14165_gpt3.pdf");
    assert!(
        text.contains("Language Models are Few-Shot Learners"),
        "title missing"
    );
    assert!(text.len() > 150_000, "only {} characters", text.len());
}

/// A two-column page must read down each column. Sorting by baseline instead
/// welds each left-hand line to the right-hand line beside it.
#[test]
fn a_two_column_page_reads_down_its_columns() {
    let text = markdown("arxiv_1810.04805_bert.pdf");
    assert!(
        text.contains("we also use a “next sentence prediction” task that jointly pretrains text-pair representations"),
        "column text is interleaved"
    );
}

/// A ligature glyph must not leave the word unsearchable.
#[test]
fn ligatures_are_spelled_out() {
    let text = markdown("arxiv_1409.1556_vgg.pdf");
    assert!(text.contains("classification"), "ligature not expanded");
    assert!(!text.contains('\u{FB01}'), "a ﬁ ligature survived");
}

/// A hyperlink's target is in `/Annots` and nowhere in the content stream, so
/// without annotation support the URL is simply gone.
#[test]
fn link_annotations_become_markdown_links() {
    let text = markdown("arxiv_1810.04805_bert.pdf");
    assert!(
        text.contains("](https://github.com/google-research/bert)"),
        "link target missing"
    );
}

/// [#56]: a scanned PDF has no text to chunk, and says so.
#[test]
fn a_text_less_pdf_reports_that_it_has_no_text() {
    let error = pdf::to_markdown(&fixture("large-doc.pdf")).expect_err("should refuse");
    assert!(error.to_string().contains("no extractable text"), "{error}");
}

/// …but asking for images returns the page scans it does have.
#[test]
fn a_scanned_pdf_still_yields_its_page_images() {
    let images = images("large-doc.pdf");
    assert_eq!(images.len(), 100);
    assert!(images.iter().all(|(_, b)| b.len() > 1_000));
}

/// A page with nothing but vector art has no image to extract, so it is drawn.
#[cfg(feature = "pdf-native")]
#[test]
fn a_page_with_no_text_and_no_image_is_rendered() {
    let page = rendered_page("0 0 144 72");
    // 144 x 72 points at 150 DPI, black square on the left half.
    assert_eq!(page.dimensions(), (300, 150));
    assert_eq!(page.get_pixel(75, 75).0, [0, 0, 0, 255]);
    assert_eq!(page.get_pixel(225, 75).0, [255, 255, 255, 255]);
    // A page that claims to be huge is drawn smaller, not at 3.6 GB.
    let (w, h) = rendered_page("0 0 14400 14400").dimensions();
    assert!((40_000_000..=51_000_000).contains(&(w * h)), "{w} x {h}");
}

#[cfg(feature = "pdf-native")]
fn rendered_page(media_box: &str) -> image::RgbaImage {
    let content = "0 0 0 rg 0 0 72 72 re f";
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_string(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_string(),
        format!("<</Type/Page/Parent 2 0 R/MediaBox[{media_box}]/Contents 4 0 R>>"),
        format!("<</Length {}>>stream\n{content}\nendstream", content.len()),
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut xref = String::from("xref\n0 5\n0000000000 65535 f \n");
    for (i, object) in objects.iter().enumerate() {
        xref += &format!("{:010} 00000 n \n", bytes.len());
        bytes.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
    }
    let start = bytes.len();
    bytes.extend(
        format!("{xref}trailer\n<</Size 5/Root 1 0 R>>\nstartxref\n{start}\n%%EOF").bytes(),
    );

    let (_, images) = pdf::to_markdown_with_images_from_bytes(&bytes).expect("render");
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].0, "page_1.png");
    image::load_from_memory(&images[0].1)
        .expect("png")
        .to_rgba8()
}

/// The path and bytes entry points are the same code, and must stay so.
#[test]
fn reading_from_bytes_matches_reading_from_a_path() {
    let name = "arxiv_1706.03762_attention.pdf";
    let bytes = std::fs::read(fixture(name)).expect("read");
    assert_eq!(pdf::to_markdown_from_bytes(&bytes).unwrap(), markdown(name));
    assert_eq!(
        pdf::chunk_from_bytes(&bytes, "default", 3, 1, 3, 15)
            .unwrap()
            .len(),
        pdf::chunk(&fixture(name), "default", 3, 1, 3, 15)
            .unwrap()
            .len()
    );
}

/// [#84]: a CFF subset whose glyph names are bare indices (`/g18`) and which
/// carries no `/ToUnicode` says nothing about what its glyphs are. The font's
/// own `/Widths` array identifies it, and `cambria.rs` decodes the 24-page body
/// that used to come out empty — 7,921 alphabetic characters became 46,990.
///
/// The silence half of this test is kept, because it is still the contract for
/// every glyph the table does not cover: the two GIDs no context could identify
/// are dropped, not guessed at.
#[test]
fn a_subset_font_naming_glyphs_by_index_decodes_and_never_invents_letters() {
    let text = markdown("pdfjs_TAMReview.pdf");
    assert!(
        text.contains("Overview of the Technology Acceptance Model"),
        "decodable text missing"
    );
    assert!(
        text.contains("predicting system use became an area of interest for many researchers"),
        "the Cambria subset's body text did not decode"
    );
    // Punctuation, digits and the smart apostrophe all come from the table.
    assert!(
        text.contains("(Davis, 1985, p. 10)"),
        "punctuation did not decode"
    );
    assert!(
        text.contains("the 1970\u{2019}s"),
        "the quoteright did not decode"
    );
    let letters = text.chars().filter(|c| c.is_alphabetic()).count();
    assert!(
        letters > 45_000,
        "expected the body to decode, got {letters} letters"
    );
    let replacement = text.chars().filter(|c| *c == '\u{FFFD}').count();
    assert_eq!(
        replacement, 0,
        "replacement characters leaked into the output"
    );
}

/// The other half of [#84], and a different defect despite sharing the number:
/// a dvips Type 3 font names every glyph after the code it sits at (`/a65` at
/// code 65). That name states nothing, so overwriting the base encoding with it
/// deleted the text. No reference table is involved.
#[test]
fn a_type3_font_naming_glyphs_after_their_own_code_decodes() {
    let text = markdown("arxiv_2005.14165_gpt3.pdf");
    assert!(
        text.contains("After two days of intense debate, the United Methodist Church"),
        "the Type 3 bitmap font's text is still being discarded"
    );
    // A real ZapfDingbats `/a84` sits at code 116, so it must be untouched.
    let dingbats = markdown("pdfjs_freeculture.pdf");
    assert!(
        dingbats.contains("Free Culture"),
        "the dingbats fixture stopped decoding"
    );
}

/// [#54]: `default` and `structural` were byte-identical while the docs said
/// they differ. They now do — and the difference is heading classification and
/// nothing else, which is the only defensible shape for a "lighter" mode.
#[test]
fn default_and_structural_differ_only_in_heading_classification() {
    let mut differed = 0;
    for name in [
        "arxiv_1409.1556_vgg.pdf",
        "arxiv_1512.00567_inception.pdf",
        "arxiv_1706.03762_attention.pdf",
        "sample-pdf.pdf",
    ] {
        let fast = pdf::chunk(&fixture(name), "default", 3, 1, 3, 15).expect("default");
        let full = pdf::chunk(&fixture(name), "structural", 3, 1, 3, 15).expect("structural");
        if fast.len() != full.len() {
            differed += 1;
        }
        // The words are the same either way; only what is called a heading moves.
        let words = |chunks: &[chunks_rs::Chunk]| {
            chunks
                .iter()
                .flat_map(|c| {
                    c.content
                        .split_whitespace()
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .filter(|w| w.chars().any(char::is_alphanumeric))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            words(&fast),
            words(&full),
            "{name}: the two modes disagree about the text"
        );
    }
    assert!(
        differed > 0,
        "the modes are still identical — the fast path is not wired up"
    );
}

/// The fast path must find the document's title, which is exactly what ranking
/// sizes across a long document loses: a title's size covers 60 characters of
/// 200,000 and falls under the "used often enough to be structure" floor.
#[test]
fn the_fast_path_recovers_a_title_the_ranked_one_misses() {
    let headings = |mode: &str| -> Vec<String> {
        pdf::chunk(&fixture("arxiv_1409.1556_vgg.pdf"), mode, 3, 1, 3, 15)
            .expect("chunk")
            .into_iter()
            .filter(|c| c.content_type == "heading")
            .map(|c| c.content)
            .collect()
    };
    let fast = headings("default");
    // Compared without spaces: this title is set in small caps, and the gap
    // after each large capital still reads as a word break (TECH_DEBT #88).
    let squashed = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_uppercase()
    };
    assert!(
        fast.iter()
            .any(|h| squashed(h).contains("DEEPCONVOLUTIONALNETWORKS")),
        "the title is not a heading in default mode: {fast:?}"
    );
    assert!(fast.len() > headings("structural").len());
}

/// A margin stamp runs up the side of every arXiv paper and is the most
/// prominent thing in its own reading frame. It is not a heading — in either
/// mode — but its text must still survive as prose.
#[test]
fn sideways_text_is_never_a_heading() {
    for mode in ["default", "structural"] {
        let chunks = pdf::chunk(
            &fixture("arxiv_1706.03762_attention.pdf"),
            mode,
            3,
            1,
            3,
            15,
        )
        .expect("chunk");
        assert!(
            !chunks
                .iter()
                .any(|c| c.content_type == "heading" && c.content.contains("arXiv:")),
            "{mode}: the margin stamp was classified as a heading"
        );
        assert!(
            chunks
                .iter()
                .any(|c| c.content.contains("arXiv:1706.03762")),
            "{mode}: the margin stamp's text was lost"
        );
    }
}

/// Every fixture must parse or fail cleanly — never panic.
#[test]
fn the_whole_corpus_parses_without_panicking() {
    let dir: PathBuf = [env!("CARGO_MANIFEST_DIR"), "..", "test_files", "pdf"]
        .iter()
        .collect();
    let mut seen = 0;
    for entry in std::fs::read_dir(dir)
        .expect("fixtures")
        .filter_map(|e| e.ok())
    {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("pdf") {
            continue;
        }
        seen += 1;
        let _ = pdf::chunk(&path.to_string_lossy(), "default", 3, 1, 3, 15);
    }
    // Deliberate trip-wire: if the PDF corpus changes, someone must confirm the
    // change was intended rather than an accidental add/delete. Raised 24 -> 48
    // on 2026-08-14 when 24 permissively-licensed PDFs were added (Apache Tika,
    // pdfminer.six, pdfplumber, and US federal public-domain documents) to give
    // the format redistributable fixtures; see test_files/manifest.json
    // `url_status` / `license`.
    assert_eq!(seen, 48, "the PDF corpus changed size");
}

/// An image chunk says which page its picture is on.
#[test]
fn image_chunks_name_their_page() {
    let (chunks, _) = pdf::chunk_with_images(&fixture("pdfjs_images.pdf"), "default", 3, 1, 3, 15)
        .expect("chunk");
    let images: Vec<_> = chunks
        .iter()
        .filter(|c| c.content_type == "image")
        .collect();
    assert!(!images.is_empty());
    for c in images {
        // The name itself says the page: `image_p<page>_<n>.<ext>`.
        let named = c
            .content
            .strip_prefix("image_p")
            .and_then(|n| n.split('_').next());
        let page = named
            .and_then(|n| n.parse::<u64>().ok())
            .expect("page in name");
        assert_eq!(c.metadata["page_start"], page, "{}", c.content);
        assert_eq!(c.metadata["page_end"], page, "{}", c.content);
    }
}
