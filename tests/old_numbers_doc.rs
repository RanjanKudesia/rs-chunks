//! The numbers of an old `.doc`'s lists and headings stand before their text in
//! every mode, from the file, from its JSON and in Markdown. The fixture is our
//! own `.docx` saved as `.doc` by LibreOffice, and what is expected here is what
//! LibreOffice shows for that `.doc`.

const MODES: [&str; 7] = [
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

const DOC: &[u8] = include_bytes!("fixtures_numbers/numbers.doc");

/// In reading order. The fifth item of the first list has no text, the sixth is
/// in a table cell: both count, neither shows its number.
const WANT: [&str; 29] = [
    "1 Scope of work",
    "1. first item",
    "2. second item",
    "a) letter child",
    "b) another child",
    "i. roman grandchild",
    "3. third item",
    "5. after the empty one",
    "1. shared list goes on",
    "1. restarted at one",
    "1. restart goes on",
    "1.1 Definitions",
    "1.2 Payment terms",
    "Article I. alpha article",
    "Section 1.01 alpha section",
    "Section 1.02 beta section",
    "Article II. beta article",
    "Section 2.01 gamma section",
    "(C) starts at C",
    "C.1 child one",
    "(D) next letter",
    "D.1 child keeps counting",
    "Step 1: styled step one",
    "Step 2: styled step two",
    "Step 3: styled step three",
    "7. item after the table",
    "2 Closing remarks",
    // No number: a bullet, and a style's list switched off.
    "a bullet here",
    "switched off step",
];

fn chunks(mode: &str) -> Vec<chunks_rs::chunk::Chunk> {
    let file = chunks_rs::get_chunks_from_bytes(DOC, "a.doc", mode, 50, 0, 3, 50).unwrap();
    let json = chunks_rs::get_json_from_bytes(DOC, "a.doc").unwrap();
    let doc = chunks_rs::chunk_document(&json, mode, 50, 0, 3, 50).unwrap();
    let images =
        chunks_rs::get_chunks_with_images_from_bytes(DOC, "a.doc", mode, 50, 0, 3, 50).unwrap();
    let all = |c: &[chunks_rs::chunk::Chunk]| serde_json::to_string(c).unwrap();
    assert_eq!(all(&file), all(&doc), "{mode}: JSON");
    assert_eq!(all(&file), all(&images.0), "{mode}: with images");
    file
}

#[test]
fn every_mode_and_path_has_the_numbers() {
    for mode in MODES {
        let text: Vec<String> = chunks(mode).into_iter().map(|c| c.content).collect();
        let text = text.join("\n");
        for want in WANT {
            assert!(text.contains(want), "{mode}: {want} in {text}");
        }
        assert!(!text.contains("• a bullet"), "{mode}: {text}");
    }
    let lines: Vec<String> = chunks("default")
        .iter()
        .flat_map(|c| c.content.lines().map(String::from))
        .filter(|l| WANT.contains(&l.as_str()))
        .collect();
    let mut want = WANT.to_vec();
    // In document order, where the two without a number come earlier.
    let bullet = want.remove(27);
    let off = want.remove(27);
    want.insert(22, bullet);
    want.insert(25, off);
    assert_eq!(lines, want);
}

#[test]
fn headings_stay_headings_and_name_their_number() {
    let section = chunks("section");
    let pay = section
        .iter()
        .find(|c| c.content.contains("alpha article"))
        .unwrap();
    assert_eq!(pay.metadata["section_heading"], "1.2 Payment terms");
    assert_eq!(
        pay.metadata["heading_path"],
        "1 Scope of work > 1.2 Payment terms"
    );
}

#[test]
fn json_and_markdown_have_the_numbers() {
    let json = chunks_rs::get_json_from_bytes(DOC, "a.doc").unwrap();
    let markdown = chunks_rs::get_markdown_from_bytes(DOC, "a.doc").unwrap();
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), markdown);
    assert!(markdown.contains("# 1 Scope of work\n"), "{markdown}");
    assert!(markdown.contains("## 1.2 Payment terms\n"), "{markdown}");
    assert!(json.contains(r#""numbering":"1.1""#), "{json}");
    assert!(json.contains(r#""marker":"Section 1.01""#), "{json}");
}
