//! Fixture-driven RTF tests over the real corpus in `../test_files/rtf`.
//!
//! Each assertion below pins a defect that was real: emphasis discarded (#59),
//! body headings never detected (#60), symbol-font bullets leaking U+FFFD/PUA
//! (#61), and `document_metadata.author` always null (#62).

use std::path::{Path, PathBuf};

use chunks_rs::formats::rtf;

const MODES: [&str; 7] = [
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("test_files")
        .join("rtf")
}

fn fixture(name: &str) -> PathBuf {
    fixtures_dir().join(name)
}

fn fixtures() -> Vec<PathBuf> {
    let dir = fixtures_dir();
    let mut out: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("rtf fixture dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("rtf"))
        })
        .collect();
    out.sort();
    assert!(
        out.len() >= 10,
        "expected a real fixture corpus, got {}",
        out.len()
    );
    out
}

fn markdown(name: &str) -> String {
    rtf::to_markdown(fixture(name).to_str().unwrap()).expect("markdown")
}

fn doc(name: &str) -> rtf::extract::RtfDoc {
    rtf::extract::extract(&std::fs::read(fixture(name)).expect("read fixture"))
}

// ── #59 — bold/italic survive as markdown emphasis ──────────────────────────

#[test]
fn bold_and_italic_become_markdown_emphasis() {
    let md = markdown("tika_testRTFBoldItalic.rtf");
    let lines: Vec<&str> = md.lines().collect();
    assert_eq!(lines[0], "**bold**");
    assert_eq!(lines[1], "**bold** ***italic***");
    assert_eq!(lines[3], "*italic*");
    assert_eq!(lines[4], "**bold then** ***italic then*** *not bold*");
}

#[test]
fn emphasis_tracks_the_run_it_belongs_to() {
    // Bytes buffer across group boundaries; flushing late once put the markers
    // around the wrong span, bolding a whole paragraph from one `\b` run.
    let md = markdown("tika_testRTFHyperlink.rtf");
    assert!(md.contains("**Type a question for help**"), "{md}");
    assert!(md.contains("**Contact Us**"), "{md}");
    assert!(
        md.contains("*to help you access, prioritize, and act on communications and information*"),
        "{md}"
    );
}

/// Emphasis runs on a line, as (byte offset, run length), in order.
fn emphasis_runs(line: &str) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut runs = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'*' {
                i += 1;
            }
            runs.push((start, i - start));
        } else {
            i += 1;
        }
    }
    runs
}

#[test]
fn emphasis_markers_never_wrap_whitespace_or_stand_empty() {
    // A marker that opens on a space, closes after one, or wraps nothing is not
    // emphasis to a markdown parser — it survives into the text as literal `*`.
    for path in fixtures() {
        let md = rtf::to_markdown(path.to_str().unwrap()).expect("markdown");
        let name = path.file_name().unwrap().to_string_lossy();
        for line in md.lines() {
            let runs = emphasis_runs(line);
            assert_eq!(runs.len() % 2, 0, "unbalanced emphasis in {name}: {line}");
            for pair in runs.chunks(2) {
                let (open, open_len) = pair[0];
                let (close, close_len) = pair[1];
                assert_eq!(open_len, close_len, "mismatched run in {name}: {line}");
                let inner = &line[open + open_len..close];
                assert!(!inner.is_empty(), "empty emphasis span in {name}: {line}");
                assert!(
                    !inner.starts_with(char::is_whitespace),
                    "emphasis opens on whitespace in {name}: {line}"
                );
                assert!(
                    !inner.ends_with(char::is_whitespace),
                    "emphasis closes after whitespace in {name}: {line}"
                );
            }
        }
    }
}

// ── #60 — body headings from paragraph styles ───────────────────────────────

#[test]
fn heading_styles_become_headings() {
    // LibreOffice keeps `heading 1/2/3` styles when converting the POI original.
    let md = markdown("conv_libreoffice_heading123.rtf");
    let lines: Vec<&str> = md.lines().collect();
    assert_eq!(lines[0], "# First paragraph");
    assert!(lines.contains(&"## Second paragraph"), "{md}");
    assert!(lines.contains(&"### Third paragraph"), "{md}");
}

#[test]
fn heading_marker_does_not_bleed_onto_the_next_paragraph() {
    let md = markdown("conv_libreoffice_heading123.rtf");
    for line in md.lines().filter(|l| l.starts_with('#')) {
        assert!(
            line.len() < 60,
            "a body paragraph was marked as a heading: {line}"
        );
    }
    assert_eq!(md.lines().filter(|l| l.starts_with('#')).count(), 3, "{md}");
}

#[test]
fn a_document_without_styles_gets_no_headings() {
    // Apple's `textutil` drops the style sheet entirely, so there is nothing to
    // detect — inventing a heading here would be worse than finding none.
    let md = markdown("conv_apple_heading123.rtf");
    assert!(md.starts_with("First paragraph"), "{md}");
    assert!(!md.contains('#'), "{md}");
}

// ── #61 — symbol-font bullets ───────────────────────────────────────────────

#[test]
fn list_markers_are_markdown_not_symbol_glyphs() {
    for name in [
        "tika_testRTFListLibreOffice.rtf",
        "tika_testRTFListMicrosoftWord.rtf",
    ] {
        let md = markdown(name);
        assert!(md.contains("- first"), "{name}: {md}");
        assert!(md.contains("1. one"), "{name}: {md}");
    }
    // Wingdings writes its bullet as the Private Use codepoint U+F0FC.
    let md = markdown("tika_testRTFJapanese.rtf");
    assert!(md.contains("- 太平洋戦争を前に"), "{md}");
}

#[test]
fn no_replacement_or_private_use_characters_reach_the_text() {
    for path in fixtures() {
        let md = rtf::to_markdown(path.to_str().unwrap()).expect("markdown");
        let name = path.file_name().unwrap().to_string_lossy();
        for ch in md.chars() {
            assert_ne!(ch, '\u{FFFD}', "replacement char in {name}");
            assert!(
                !('\u{E000}'..='\u{F8FF}').contains(&ch),
                "private use char {:?} in {name}",
                ch
            );
        }
    }
}

// ── #62 — document_metadata.author ──────────────────────────────────────────

#[test]
fn author_is_recovered_from_the_info_group() {
    assert_eq!(
        doc("tika_testRTFBoldItalic.rtf").author.as_deref(),
        Some("Michael McCandless")
    );
    // `\'f6` must decode in the document's own code page, not be dropped.
    assert_eq!(
        doc("tika_testRTFListLibreOffice.rtf").author.as_deref(),
        Some("Axel Dörfler")
    );
    // A `\upr` pair: the flat ANSI copy is the one this scan may safely read.
    assert_eq!(
        doc("conv_libreoffice_heading123.rtf").author.as_deref(),
        Some("Paolo Mottadelli")
    );
}

#[test]
fn a_document_without_an_info_group_has_no_author() {
    assert_eq!(doc("tika_testRTFHyperlink.rtf").author, None);
}

#[test]
fn author_reaches_document_metadata() {
    let (chunks, _) = rtf::chunk(
        fixture("tika_testRTFBoldItalic.rtf").to_str().unwrap(),
        "semantic",
        512,
        50,
        3,
        3,
    )
    .map(|c| (c, ()))
    .expect("chunk");
    let meta = &chunks[0].metadata["document_metadata"];
    assert_eq!(meta["author"], "Michael McCandless");
    assert_eq!(meta["source_type"], "rtf");
}

// ── the title pre-scan must not regress ─────────────────────────────────────

#[test]
fn a_nested_title_is_refused_rather_than_guessed() {
    // The Japanese fixture stores its title as a `\upr` pair whose ANSI copy is
    // `ゾ?ル?ゲ?`; returning nothing beats returning that.
    assert_eq!(doc("tika_testRTFJapanese.rtf").title, None);
    assert_eq!(
        doc("tika_testRTF-ms932.rtf").title.as_deref(),
        Some("タイトル")
    );
}

// ── every fixture still chunks in every mode ────────────────────────────────

#[test]
fn all_modes_all_fixtures_well_formed() {
    for path in fixtures() {
        let p = path.to_str().unwrap();
        for mode in MODES {
            let chunks = rtf::chunk(p, mode, 512, 50, 3, 3)
                .unwrap_or_else(|e| panic!("{p} [{mode}] failed: {e}"));
            for c in &chunks {
                assert!(
                    !c.content_type.is_empty(),
                    "{p} [{mode}] empty content_type"
                );
                assert!(
                    c.metadata.is_object(),
                    "{p} [{mode}] metadata not an object"
                );
            }
        }
    }
}

/// A file that is not RTF must fail, not return its bytes as text.
///
/// There was no `{\rtf` check at all, so the reader walked whatever it was
/// given. Measured: a PNG renamed `.rtf` produced **one chunk of binary noise,
/// reported as success**. Returning garbage that looks like content is worse
/// than failing — a caller can handle an error but cannot detect this.
#[test]
fn a_file_that_is_not_rtf_is_rejected() {
    let cases: &[(&str, &[u8])] = &[
        (
            "png",
            b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR binary data here",
        ),
        ("jpeg", b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01 more binary"),
        (
            "plain text",
            b"This is just prose, not a rich text document at all.",
        ),
        ("html", b"<html><body><p>not rtf</p></body></html>"),
        ("empty", b""),
    ];
    for (label, bytes) in cases {
        let got = chunks_rs::formats::rtf::to_markdown_from_bytes(bytes);
        let err = got.unwrap_or_else(|_| String::new());
        assert!(
            err.is_empty(),
            "{label}: non-RTF input must not yield text, got {:?}",
            &err[..err.len().min(60)]
        );
    }
}

/// Real RTF must be unaffected — including the leading BOM and whitespace the
/// check deliberately tolerates.
#[test]
fn real_rtf_still_parses_with_a_bom_or_leading_whitespace() {
    let body = br"{\rtf1\ansi\deff0{\fonttbl{\f0 Times;}}\f0 Hello there, body text.\par}";
    let plain =
        chunks_rs::formats::rtf::to_markdown_from_bytes(body).expect("plain rtf must parse");
    assert!(plain.contains("Hello there"), "lost the text: {plain:?}");

    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice(body);
    let with_bom =
        chunks_rs::formats::rtf::to_markdown_from_bytes(&bom).expect("a BOM must be tolerated");
    assert_eq!(with_bom, plain, "the BOM changed the result");

    let mut ws = b"\n\n   ".to_vec();
    ws.extend_from_slice(body);
    let with_ws = chunks_rs::formats::rtf::to_markdown_from_bytes(&ws)
        .expect("leading whitespace must be tolerated");
    assert_eq!(with_ws, plain, "leading whitespace changed the result");
}

/// `\binN` is followed by N **raw** bytes, which are neither text nor RTF.
///
/// They were walked as RTF, so a `{` or `}` among them pushed or popped the
/// group stack and corrupted nesting for the rest of the file. No corpus
/// fixture contains `\bin` — all picture data in the 16 real files is hex — so
/// this was a latent landmine that only a synthetic input can pin.
#[test]
fn binary_picture_data_does_not_corrupt_group_nesting() {
    // Two stray `{` inside the binary run: before the fix these opened groups
    // that never closed, and every paragraph after the picture was lost.
    let mut doc: Vec<u8> = Vec::new();
    doc.extend_from_slice(br"{\rtf1\ansi\deff0 BEFORE\par ");
    doc.extend_from_slice(br"{\pict\jpegblip\bin6 ");
    doc.extend_from_slice(&[0x00, 0x7B, 0x7B, 0x01, 0x7D, 0x02]); // { { and }
    doc.extend_from_slice(br"}");
    doc.extend_from_slice(br"AFTER\par MORE TEXT\par}");

    let md = chunks_rs::formats::rtf::to_markdown_from_bytes(&doc)
        .expect("a document with binary picture data must still parse");
    assert!(
        md.contains("BEFORE"),
        "lost text before the picture: {md:?}"
    );
    assert!(
        md.contains("AFTER") && md.contains("MORE TEXT"),
        "binary data corrupted nesting and ate the rest: {md:?}"
    );
    for stray in ['\u{0}', '\u{1}', '\u{2}'] {
        assert!(
            !md.contains(stray),
            "raw binary leaked into the text: {md:?}"
        );
    }
}

/// A `\bin` whose count overruns the buffer must clamp, not panic.
#[test]
fn an_overlong_bin_count_is_clamped() {
    let doc = br"{\rtf1\ansi\deff0 BEFORE\par {\pict\jpegblip\bin999999 \x00}AFTER\par}";
    let md = chunks_rs::formats::rtf::to_markdown_from_bytes(doc)
        .expect("an overlong \\bin must not panic");
    assert!(md.contains("BEFORE"), "lost the leading text: {md:?}");
}

/// A hyperlink's target lives only in `\fldinst`, which sat in the blanket
/// skip-destination list — so the anchor text survived and every URL was lost.
/// `tika_testRTFHyperlink.rtf` carries 14 of them.
#[test]
fn hyperlink_targets_survive() {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("test_files/rtf/tika_testRTFHyperlink.rtf");
    assert!(p.is_file(), "required fixture missing: {}", p.display());
    let md = chunks_rs::formats::rtf::to_markdown(p.to_str().unwrap()).expect("must parse");

    assert!(md.contains("http"), "no URL survived at all: {md:?}");
    assert!(
        md.contains("[frequently asked questions](http"),
        "the anchor text is not linked to its target: {md:?}"
    );
    // The label must not be swallowed along with the instruction.
    assert!(
        !md.contains("HYPERLINK"),
        "the field instruction leaked into the text: {md:?}"
    );
}

/// A field that is not a HYPERLINK must stay invisible, and an empty result
/// must not produce `[](url)`.
#[test]
fn other_field_types_stay_invisible() {
    let page = br#"{\rtf1\ansi\deff0 Page {\field{\*\fldinst{PAGE}}{\fldrslt 7}} of 9\par}"#;
    let md = chunks_rs::formats::rtf::to_markdown_from_bytes(page).expect("must parse");
    assert!(md.contains("Page"), "lost the surrounding text: {md:?}");
    assert!(!md.contains("PAGE"), "the instruction leaked: {md:?}");
    assert!(
        !md.contains("]("),
        "a non-hyperlink field became a link: {md:?}"
    );

    let empty = br#"{\rtf1\ansi\deff0 See {\field{\*\fldinst{HYPERLINK "http://example.com"}}{\fldrslt }} now\par}"#;
    let md2 = chunks_rs::formats::rtf::to_markdown_from_bytes(empty).expect("must parse");
    assert!(
        !md2.contains("[]("),
        "an empty result produced an empty label: {md2:?}"
    );
    assert!(
        md2.contains("http://example.com"),
        "the bare url should stand in for an empty label: {md2:?}"
    );
}

#[test]
fn a_line_break_in_a_heading_keeps_one_heading() {
    let rtf =
        br"{\rtf1\ansi{\stylesheet{\s1 heading 1;}}\pard\s1 Alpha\line Beta\par\pard Body.\par}";
    let md = chunks_rs::formats::rtf::to_markdown_from_bytes(rtf).unwrap();
    assert_eq!(md, "# Alpha Beta\nBody.");
}

#[test]
fn a_footnote_is_marked_in_the_text_and_defined_at_the_end() {
    let rtf = br"{\rtf1\ansi Body word{\super\chftn}{\footnote\pard{\super\chftn} Foot one.} and{\footnote\ftnalt End one.} more.\par}";
    let md = chunks_rs::formats::rtf::to_markdown_from_bytes(rtf).unwrap();
    assert_eq!(
        md,
        "Body word[^1] and[^e1] more.\n\n[^1]: Foot one.\n[^e1]: End one."
    );
    let chunks = chunks_rs::get_chunks_from_bytes(rtf, "a.rtf", "default", 3, 1, 3, 15).unwrap();
    let text: String = chunks.iter().map(|c| c.content.as_str()).collect();
    assert_eq!(text, "Body word and more.\nFoot one.\nEnd one.");
}

/// `\deleted` runs are tracked deletions: not part of the text.
#[test]
fn deleted_runs_are_left_out() {
    let rtf = br"{\rtf1\ansi Kept {\deleted gone\tab\u233? \'e9\line \emdash}text\deleted  and gone\deleted0  here.\par \deleted all gone\plain  Back.\par}";
    let md = chunks_rs::get_markdown_from_bytes(rtf, "a.rtf").unwrap();
    assert_eq!(md, "Kept text here.\nBack.", "{md:?}");
}

fn text(body: &str) -> String {
    let rtf = format!("{{\\rtf1\\ansi\\ansicpg1252 {body}}}");
    rtf::extract::extract(rtf.as_bytes())
        .text
        .trim()
        .to_string()
}

#[test]
fn a_star_that_opens_no_group_skips_nothing() {
    assert_eq!(
        text("Alpha \\* Bravo\\par Charlie"),
        "Alpha  Bravo\nCharlie"
    );
    assert_eq!(text("a{\\*\\unknown hidden}b{\r\n\\*\\x no}c"), "abc");
}

#[test]
fn a_unicode_fallback_is_one_character_and_stops_at_a_brace() {
    // A control word or symbol is the whole fallback character.
    assert_eq!(text("\\uc1 X\\u233\\tab Y"), "XéY");
    assert_eq!(text("\\uc1 X\\u233\\~Y"), "XéY");
    assert_eq!(text("\\uc3 X\\u233{\\i }YZ"), "XéYZ");
    assert_eq!(text("\\uc3 {X\\u233}YZ"), "XéYZ");
    assert_eq!(text("\\uc1 X\\u233\\bin3 {{{Y"), "XéY");
    assert_eq!(text("\\uc2 X\\u233\\'3f?Y"), "XéY");
}

#[test]
fn a_hyperlink_target_keeps_its_backslashes_and_not_its_switches() {
    let link = |inst: &str| {
        text(&format!(
            "{{\\field{{\\*\\fldinst {{HYPERLINK {inst}}}}}{{\\fldrslt t}}}}"
        ))
    };
    assert_eq!(link(r#""http://a/x" \\l "s2""#), "[t](http://a/x#s2)");
    assert_eq!(link(r#"\\o "a tip" "http://a/z""#), "[t](http://a/z)");
    assert_eq!(link(r#"\\l "s2""#), "t");
    assert_eq!(link(r#""C:\\dir\\f.txt""#), r"[t](C:\dir\f.txt)");
    assert_eq!(link(r#""C:\\\\dir\\\\f.txt""#), r"[t](C:\dir\f.txt)");
    assert_eq!(link(r#""\\\\server\\share\\f""#), r"[t](\\server\share\f)");
}

#[test]
fn a_link_without_a_result_is_not_given_to_the_next_field() {
    let got = text(
        "{\\field{\\*\\fldinst HYPERLINK \"http://a\"}}x {\\field{\\*\\fldinst PAGE}{\\fldrslt 7}}",
    );
    assert_eq!(got, "x 7");
}

/// The title and author read `\u` and its fallback as the body does: with the
/// `\uc` set outside `\info`, and a character written as a surrogate pair.
#[test]
fn info_text_reads_unicode_as_the_body_does() {
    let rtf = r"{\rtf1\ansi\uc2{\info{\title \u26085\'93\'fa\u-10179??\u-8704??}{\author A\u246??x}}Body.\par}";
    let chunks =
        chunks_rs::get_chunks_from_bytes(rtf.as_bytes(), "a.rtf", "default", 3, 1, 3, 15).unwrap();
    let meta = &chunks[0].metadata["document_metadata"];
    assert_eq!(meta["title"], "\u{65E5}\u{1F600}");
    assert_eq!(meta["author"], "A\u{F6}x");
}
