//! DOCX structure defects: section ordering, list grouping, image-adjacent text.
//!
//! All three reproduce on `all_round.docx`, an accessibility-demo document with
//! nested headings, a bulleted outline, and paragraphs that carry an inline
//! image alongside their body text — the three shapes TECH_DEBT #1, #3 and #2
//! each got wrong.

use std::path::{Path, PathBuf};

use chunks_rs::formats::docx;

fn fixture() -> PathBuf {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("test_files")
        .join("docx")
        .join("all_round.docx");
    assert!(p.is_file(), "missing fixture: {}", p.display());
    p
}

fn contents(mode: &str) -> Vec<String> {
    docx::chunk(fixture().to_str().unwrap(), mode, 3, 1, 3, 15)
        .unwrap_or_else(|e| panic!("{mode}: {e:?}"))
        .into_iter()
        .map(|c| c.content)
        .collect()
}

/// #1: `section` emitted chunks in the order sections *closed*, not the order
/// they appear.
///
/// Sections close inside-out — a subsection pops before its parent, and the
/// outermost not until EOF — so the document's own title came back seventh of
/// nine, and level-3 subsections preceded the level-2 heading they sit under.
/// The order here is read off `structural`, which walks the document linearly.
#[test]
fn section_chunks_follow_reading_order() {
    let structural = contents("structural");
    let section = contents("section");

    let first_line = |s: &String| s.lines().next().unwrap_or("").to_string();
    let doc_order: Vec<String> = structural.iter().map(first_line).collect();
    let section_order: Vec<String> = section.iter().map(first_line).collect();

    // Every section heading must appear in the same relative order as the
    // linear walk of the document.
    let positions: Vec<usize> = section_order
        .iter()
        .filter_map(|h| doc_order.iter().position(|d| d == h))
        .collect();
    assert!(
        positions.windows(2).all(|w| w[0] <= w[1]),
        "section order does not follow the document:\n  section:    {section_order:?}\n  structural: {doc_order:?}"
    );

    assert_eq!(
        section_order.first().map(String::as_str),
        Some("Sample Document"),
        "the document's own title must be the first section chunk, not the seventh"
    );
}

/// #3: `semantic` chopped a bulleted list into three-item pieces.
///
/// `can_short_merge` refuses to grow a chunk past three consecutive short
/// paragraphs — right for prose, wrong for a list, where every item is short by
/// construction. The eight-item outline in this fixture came back as three
/// chunks of 27–35 characters.
#[test]
fn semantic_keeps_a_bulleted_list_together() {
    let semantic = contents("semantic");

    let list_chunks: Vec<&String> = semantic
        .iter()
        .filter(|c| {
            c.lines()
                .filter(|l| l.trim_start().starts_with("- "))
                .count()
                >= 2
        })
        .collect();

    assert_eq!(
        list_chunks.len(),
        1,
        "the outline should be one chunk, got {}: {:?}",
        list_chunks.len(),
        list_chunks
    );

    let list = list_chunks[0];
    for item in ["Headings", "Lists", "Links", "Images", "Tables", "Columns"] {
        assert!(
            list.contains(item),
            "list chunk is missing {item:?}: {list:?}"
        );
    }
}

/// #2: `get_markdown` dropped the body text of any paragraph holding an inline
/// image, emitting only the `[Image: …]` marker.
///
/// `get_chunks` had the mirror-image bug — it kept the text and dropped the
/// marker — so the two representations of the same paragraph each lost
/// something different. Markdown must carry both.
#[test]
fn markdown_keeps_text_that_shares_a_paragraph_with_an_image() {
    let md = docx::to_markdown(fixture().to_str().unwrap()).expect("markdown");

    let sentence = "there is an image of the web accessibility symbol";
    assert!(
        md.contains(sentence),
        "markdown dropped the text of an image-bearing paragraph: {sentence:?}"
    );
    assert!(
        md.contains("[Image: Web Access Symbol]"),
        "markdown dropped the image marker it used to keep"
    );

    // The text must come before its image, in document order.
    let t = md.find(sentence).expect("text present");
    let i = md
        .find("[Image: Web Access Symbol]")
        .expect("marker present");
    assert!(t < i, "text should precede the image marker it introduces");

    // The second image-bearing paragraph too — one fix, not a special case.
    assert!(
        md.contains("Some images, such as charts or graphs, require long descriptions"),
        "markdown dropped the second image-bearing paragraph"
    );
}

/// The chunk text is what `get_chunks` always returned; #2's markdown fix must
/// not have disturbed it.
#[test]
fn image_adjacent_text_still_reaches_the_chunks() {
    let structural = contents("structural");
    assert!(
        structural
            .iter()
            .any(|c| c.contains("there is an image of the web accessibility symbol")),
        "image-adjacent body text vanished from the chunks"
    );
}

/// A one-part package holding `body`.
fn package(body: &str) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file(
        "word/document.xml",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    write!(zip, "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{body}</w:body></w:document>").unwrap();
    zip.finish().unwrap().into_inner()
}

fn p(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

/// The JSON of `body`, after checking that markdown and every chunk mode read
/// the same from it as from the file.
fn json_equal_to_file(body: &str) -> serde_json::Value {
    let data = package(body);
    let json = chunks_rs::get_json_from_bytes(&data, "a.docx").unwrap();
    assert_eq!(
        chunks_rs::get_markdown_from_bytes(&data, "a.docx").unwrap(),
        chunks_rs::render_markdown(&json).unwrap()
    );
    for mode in [
        "default",
        "structural",
        "section",
        "semantic",
        "sentence",
        "page_aware",
        "sliding_window",
    ] {
        let file = chunks_rs::get_chunks_from_bytes(&data, "a.docx", mode, 3, 1, 3, 15);
        let from_json = chunks_rs::chunk_document(&json, mode, 3, 1, 3, 15);
        assert_eq!(
            format!("{:?}", file.unwrap()),
            format!("{:?}", from_json.unwrap()),
            "{mode}"
        );
    }
    serde_json::from_str(&json).unwrap()
}

/// The JSON keeps where a nested table sat among its cell's lines.
#[test]
fn a_nested_table_keeps_its_place_in_the_cell() {
    let table = |cell: &str| format!("<w:tbl><w:tr><w:tc>{cell}</w:tc></w:tr></w:tbl>");
    let inner = table(&p("inner cell of the nested table."));
    for (cell, line) in [
        (
            format!("{inner}{}{}", p("Alpha sentence."), p("Beta sentence.")),
            Some(0),
        ),
        (
            format!("{}{inner}{}", p("Alpha sentence."), p("Beta sentence.")),
            Some(1),
        ),
        (
            format!("{}{}{inner}", p("Alpha sentence."), p("Beta sentence.")),
            None,
        ),
    ] {
        let doc = json_equal_to_file(&table(&cell));
        let nested = &doc["blocks"][0]["rows"][0]["cells"][0]["blocks"][0];
        assert_eq!(nested["cell_line"].as_u64(), line, "{nested}");
    }
}

/// Numbering written on the paragraph does not make a heading a list item.
#[test]
fn a_heading_with_direct_numbering_is_a_heading() {
    let body = format!(
        "<w:p><w:pPr><w:pStyle w:val=\"Heading1\"/><w:numPr><w:ilvl w:val=\"0\"/>\
         <w:numId w:val=\"1\"/></w:numPr></w:pPr><w:r><w:t>Scope of work</w:t></w:r></w:p>{}",
        p("The body text under the heading.")
    );
    json_equal_to_file(&body);
    let data = package(&body);
    let chunks = chunks_rs::get_chunks_from_bytes(&data, "a.docx", "semantic", 3, 1, 3, 15);
    let chunks = chunks.unwrap();
    assert!(
        chunks[0].content.starts_with("Scope of work"),
        "{:?}",
        chunks[0].content
    );
}

/// A heading that holds only a picture still opens its section from JSON.
#[test]
fn an_image_only_heading_keeps_its_section() {
    for level in [
        "<w:pStyle w:val=\"Heading1\"/>",
        "<w:pStyle w:val=\"Custom\"/><w:outlineLvl w:val=\"1\"/>",
    ] {
        let body = format!(
            "<w:p><w:pPr>{level}</w:pPr><w:r><w:drawing><a:blip r:embed=\"rId9\"/></w:drawing></w:r></w:p>{}",
            p("The body text under the heading.")
        );
        let doc = json_equal_to_file(&body);
        assert!(doc["blocks"][0]["heading_level"].is_u64(), "{doc}");
    }
}

/// Markdown keeps a heading's picture after the heading line.
#[test]
fn a_heading_with_text_and_a_picture_keeps_both_in_markdown() {
    let body =
        "<w:p><w:pPr><w:pStyle w:val=\"Heading1\"/></w:pPr><w:r><w:t>Scope of work</w:t></w:r>\
        <w:r><w:drawing><a:blip r:embed=\"rId9\"/></w:drawing></w:r></w:p>";
    json_equal_to_file(body);
    let data = package(body);
    for md in [
        chunks_rs::get_markdown_from_bytes(&data, "a.docx").unwrap(),
        chunks_rs::get_markdown_with_images_from_bytes(&data, "a.docx")
            .unwrap()
            .0,
    ] {
        assert_eq!(md, "# Scope of work\n\n[Image]");
    }
}

/// Word shows nothing of a vertically merged continuation cell, so neither
/// route reads its text or pictures. One that continues nothing is shown.
#[test]
fn a_merged_away_cell_gives_neither_text_nor_pictures() {
    let pic =
        |r: &str| format!("<w:p><w:r><w:drawing><a:blip r:embed=\"{r}\"/></w:drawing></w:r></w:p>");
    let tc = |m: &str, c: String| format!("<w:tc><w:tcPr>{m}</w:tcPr>{c}</w:tc>");
    let hidden = format!(
        "{}{}<w:tbl><w:tr><w:tc>{}{}</w:tc></w:tr></w:tbl>",
        p("HIDDEN"),
        pic("rIdH"),
        p("HIDDENNESTED"),
        pic("rIdN")
    );
    let table = |before: &str, after: String| {
        format!(
            "<w:tbl><w:tr>{}{}</w:tr><w:tr>{before}{}{}</w:tr></w:tbl>",
            tc("<w:vMerge w:val=\"restart\"/>", p("shown merged text")),
            tc("", format!("{}{}", p("right one"), pic("rIdS"))),
            tc("<w:vMerge/>", after),
            tc("", p("right two")),
        )
    };
    let doc = json_equal_to_file(&table("", hidden));
    assert!(!doc.to_string().contains("HIDDEN"), "{doc}");
    let data = package(&table("", pic("rIdH")));
    let md = chunks_rs::get_markdown_from_bytes(&data, "a.docx").unwrap();
    assert_eq!(md.matches("[Image]").count(), 1, "{md}");

    let orphan = format!(
        "<w:tbl><w:tr>{}</w:tr></w:tbl>",
        tc("<w:vMerge/>", format!("{}{}", p("kept text"), pic("rIdS")))
    );
    json_equal_to_file(&orphan);
    let md = chunks_rs::get_markdown_from_bytes(&package(&orphan), "a.docx").unwrap();
    assert!(md.contains("kept text") && md.contains("[Image]"), "{md}");
}
