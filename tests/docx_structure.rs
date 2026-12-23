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

const MODES: [&str; 7] = [
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

/// A .docx around `body`, with `chart` (if any) as `word/charts/chart1.xml`
/// behind relationship `rId9`.
fn build(body: &str, chart: Option<&str>) -> Vec<u8> {
    use std::io::Write;
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let document =
        format!(r#"<w:document xmlns:w="{W}" xmlns:r="{R}"><w:body>{body}</w:body></w:document>"#);
    let rels = format!(
        r#"<Relationships><Relationship Id="rId9" Type="{R}/chart" Target="charts/chart1.xml"/></Relationships>"#
    );
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut parts = vec![
        ("word/document.xml", document.as_str()),
        ("word/_rels/document.xml.rels", rels.as_str()),
    ];
    parts.extend(chart.map(|c| ("word/charts/chart1.xml", c)));
    for (name, content) in parts {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// `(json, markdown, chunk texts per mode)`, having checked that chunking and
/// rendering the JSON gives what the file gives.
fn read(bytes: &[u8]) -> (String, String, Vec<Vec<String>>) {
    let json = chunks_rs::get_json_from_bytes(bytes, "t.docx").unwrap();
    let md = chunks_rs::get_markdown_from_bytes(bytes, "t.docx").unwrap();
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), md);
    let chunks = MODES
        .iter()
        .map(|m| {
            let a = chunks_rs::get_chunks_from_bytes(bytes, "t.docx", m, 3, 1, 3, 15).unwrap();
            let b = chunks_rs::chunk_document(&json, m, 3, 1, 3, 15).unwrap();
            assert_eq!(
                serde_json::to_string(&a).unwrap(),
                serde_json::to_string(&b).unwrap(),
                "{m}"
            );
            a.into_iter().map(|c| c.content).collect()
        })
        .collect();
    (json, md, chunks)
}

fn drawing(inner: &str) -> String {
    format!(r#"<w:r><w:drawing><wp:docPr id="1" name="Chart 1"/>{inner}</w:drawing></w:r>"#)
}

/// A chart's title and data reach the JSON, the markdown and every mode; a
/// chart with nothing to read, and an embedded object, keep the placeholder.
#[test]
fn charts_and_embedded_objects_are_in_every_output() {
    let chart = r#"<c:chartSpace xmlns:c="c" xmlns:a="a"><c:chart>
      <c:title><c:tx><c:rich><a:p><a:r><a:t>Revenue by quarter</a:t></a:r></a:p></c:rich></c:tx></c:title>
      <c:plotArea><c:barChart><c:ser>
      <c:tx><c:v>Sales</c:v></c:tx>
      <c:cat><c:strLit><c:pt idx="0"><c:v>Q1</c:v></c:pt></c:strLit></c:cat>
      <c:val><c:numLit><c:pt idx="0"><c:v>120</c:v></c:pt></c:numLit></c:val>
      </c:ser></c:barChart></c:plotArea></c:chart></c:chartSpace>"#;
    let body = format!(
        r#"<w:p>{}</w:p>
        <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Cell beside a chart</w:t></w:r></w:p><w:p>{}</w:p></w:tc></w:tr></w:tbl>
        <w:p><w:r><w:object><o:OLEObject ProgID="Excel.Sheet.12" r:id="rId1"/></w:object></w:r></w:p>"#,
        drawing(r#"<c:chart r:id="rId9"/>"#),
        drawing(r#"<c:chart r:id="rId9"/>"#),
    );
    let (json, md, chunks) = read(&build(&body, Some(chart)));
    let table = "Revenue by quarter\n\n| Category | Sales |\n| --- | --- |\n| Q1 | 120 |";
    assert_eq!(md.matches(table).count(), 2, "{md}");
    assert_eq!(md.matches("[Image]").count(), 1, "the object only: {md}");
    assert!(json.contains(r#""object":"Excel.Sheet.12""#), "{json}");
    for (mode, c) in MODES.iter().zip(&chunks) {
        // `sentence` and friends flatten a table onto one line.
        assert!(c.concat().contains("| Q1 | 120 |"), "{mode}: {c:?}");
    }

    let (json, md, _) = read(&build(&body, None));
    assert!(!json.contains("\"rows\":[{\"cells\":[{\"text\":\"Category\""));
    assert_eq!(md.matches("[Image]").count(), 2, "{md}");
}

/// A chart's point indices size its category list, so they are bounded.
#[test]
fn a_huge_chart_point_index_is_bounded() {
    let chart = r#"<c:chartSpace xmlns:c="c"><c:chart><c:plotArea><c:ser>
      <c:val><c:pt idx="4000000000"><c:v>1</c:v></c:pt></c:val>
      </c:ser></c:plotArea></c:chart></c:chartSpace>"#;
    let body = format!("<w:p>{}</w:p>", drawing(r#"<c:chart r:id="rId9"/>"#));
    let (_, md, _) = read(&build(&body, Some(chart)));
    assert!(md.lines().count() < 250, "{}", md.lines().count());
}

/// A list item (or heading) holding only a drawing keeps its placeholder in
/// every mode.
#[test]
fn a_drawing_with_no_words_survives_list_numbering() {
    let body = format!(
        r#"<w:p><w:r><w:t>Words before the list item.</w:t></w:r></w:p>
        <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>{}</w:p>
        <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr>{}</w:p>"#,
        drawing(r#"<a:blip r:embed="rId1"/>"#),
        drawing(r#"<a:blip r:embed="rId1"/>"#),
    );
    let (_, md, chunks) = read(&build(&body, None));
    assert_eq!(md.matches("[Image]").count(), 2, "{md}");
    // default, structural, section, semantic. (The others skip any text under
    // ten bytes, a bare placeholder included.)
    for (mode, c) in MODES.iter().zip(&chunks).take(4) {
        assert_eq!(c.concat().matches("[Image]").count(), 2, "{mode}: {c:?}");
    }
}

/// A ruby reading is on the base text's span, and in no text.
#[test]
fn a_ruby_reading_is_kept_on_its_base_span() {
    let ruby = |rt: &str, base: &str| {
        format!(
            "<w:r><w:ruby><w:rt><w:r><w:t>{rt}</w:t></w:r></w:rt>\
             <w:rubyBase><w:r><w:t>{base}</w:t></w:r></w:rubyBase></w:ruby></w:r>"
        )
    };
    let body = format!(
        "<w:p><w:r><w:t>Before </w:t></w:r>{}{}<w:r><w:t> after</w:t></w:r></w:p>",
        ruby("かん", "漢"),
        ruby("かん", "字"),
    );
    let (json, md, chunks) = read(&build(&body, None));
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let spans = &doc["blocks"][0]["spans"];
    assert_eq!(spans[1], serde_json::json!({"text": "漢", "ruby": "かん"}));
    assert_eq!(spans[2], serde_json::json!({"text": "字", "ruby": "かん"}));
    assert_eq!(md, "Before 漢字 after");
    assert!(!chunks.concat().concat().contains('か'));
}

/// Tracked changes are listed with their author and block; the text stays the
/// accepted view.
#[test]
fn tracked_changes_are_annotations_only() {
    let body = r#"<w:p><w:r><w:t xml:space="preserve">The price is </w:t></w:r>
        <w:del w:author="Ana" w:date="2024-01-02T00:00:00Z"><w:r><w:delText>ten</w:delText></w:r></w:del>
        <w:ins w:author="Bo"><w:r><w:t>twelve euros</w:t></w:r></w:ins></w:p>
        <w:p><w:pPr><w:rPr><w:del w:author="Ana"/></w:rPr></w:pPr>
        <w:del w:author="Ana"><w:r><w:delText>A paragraph nobody kept.</w:delText></w:r></w:del></w:p>
        <w:tbl><w:tr><w:tc><w:p><w:ins w:author="Cy"><w:r><w:t>Added in a cell</w:t></w:r></w:ins></w:p></w:tc></w:tr></w:tbl>"#;
    let (json, md, chunks) = read(&build(body, None));
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        doc["annotations"]["revisions"],
        serde_json::json!([
            {"kind": "deleted", "author": "Ana", "date": "2024-01-02T00:00:00Z", "text": "ten", "block": 0},
            {"kind": "inserted", "author": "Bo", "text": "twelve euros", "block": 0},
            {"kind": "deleted", "author": "Ana", "text": "A paragraph nobody kept."},
            {"kind": "inserted", "author": "Cy", "text": "Added in a cell", "block": 1},
        ])
    );
    for out in chunks.iter().flatten().chain([&md]) {
        assert!(!out.contains("nobody") && !out.contains("ten ") && !out.contains("Ana"));
    }
}

/// Moved text is in the document once, where it moved to; nothing inside a
/// deletion or a move's source reaches the text, its tabs and breaks included.
#[test]
fn moved_and_deleted_text_is_annotations_only() {
    let body = r#"<w:p><w:moveFrom w:author="Ana"><w:r><w:t>Moved words.</w:t><w:tab/><w:br/></w:r></w:moveFrom>
        <w:r><w:t>Kept</w:t></w:r><w:del w:author="Ana"><w:r><w:tab/><w:br/></w:r></w:del><w:r><w:t> words.</w:t></w:r></w:p>
        <w:p><w:moveTo w:author="Ana"><w:r><w:t>Moved words.</w:t></w:r></w:moveTo></w:p>"#;
    let (json, md, chunks) = read(&build(body, None));
    assert_eq!(md, "Kept words.\n\nMoved words.");
    for c in &chunks {
        assert_eq!(c.concat().matches("Moved words.").count(), 1, "{c:?}");
    }
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        doc["annotations"]["revisions"],
        serde_json::json!([
            {"kind": "moved_from", "author": "Ana", "text": "Moved words.\t\n", "block": 0},
            {"kind": "deleted", "author": "Ana", "text": "\t\n", "block": 0},
            {"kind": "moved_to", "author": "Ana", "text": "Moved words.", "block": 1},
        ])
    );
}

/// A span covers no more columns than the table has, and no more than Word's
/// 63 where the grid does not say.
#[test]
fn a_huge_grid_span_is_bounded() {
    let table = |grid: &str| {
        format!(
            r#"<w:tbl>{grid}<w:tr><w:trPr><w:gridBefore w:val="4000000000"/></w:trPr><w:tc><w:tcPr><w:gridSpan w:val="3000000"/></w:tcPr><w:p><w:r><w:t>Spanned cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#
        )
    };
    let grid = "<w:tblGrid><w:gridCol/><w:gridCol w:w=\"1\"></w:gridCol></w:tblGrid>";
    for (grid, columns) in [(grid, 2), ("", 63)] {
        let (json, md, chunks) = read(&build(&table(grid), None));
        assert_eq!(md.matches("Spanned cell").count(), columns, "{md}");
        assert!(chunks.iter().all(|c| c.concat().len() < 6000));
        assert!(json.contains(&format!("\"colspan\":{columns}")), "{json}");
    }
}

/// Merged cells repeat their text; all the copies together are bounded.
#[test]
fn repeated_cell_text_is_bounded() {
    let cell = |merge: &str, text: &str| {
        format!("<w:tc><w:tcPr>{merge}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>")
    };
    let mut body = format!(
        "<w:tbl><w:tr>{}</w:tr>",
        cell("<w:vMerge w:val=\"restart\"/>", &"word ".repeat(20_000))
    );
    body += &format!("<w:tr>{}</w:tr>", cell("<w:vMerge/>", "")).repeat(2_000);
    body += "</w:tbl>";
    let data = build(&body, None);
    let md = chunks_rs::get_markdown_from_bytes(&data, "a.docx").unwrap();
    assert!(md.len() < 20 << 20, "{}", md.len());
    let json = chunks_rs::get_json_from_bytes(&data, "a.docx").unwrap();
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), md);
}

/// A row that starts past the first grid column keeps its vertical merges in
/// their columns, from the file and from the JSON.
#[test]
fn a_merged_row_after_grid_before_reads_alike() {
    let tc = |merge: &str, text: &str| {
        format!("<w:tc><w:tcPr>{merge}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>")
    };
    let body = format!(
        "<w:tbl><w:tblGrid><w:gridCol/><w:gridCol/><w:gridCol/></w:tblGrid><w:tr>{}{}{}</w:tr>\
         <w:tr><w:trPr><w:gridBefore w:val=\"1\"/></w:trPr>{}{}</w:tr></w:tbl>",
        tc("", "Name"),
        tc("<w:vMerge w:val=\"restart\"/>", "Shared"),
        tc("", "Notes"),
        tc("<w:vMerge/>", ""),
        tc("", "Last"),
    );
    let (json, md, _) = read(&build(&body, None));
    assert_eq!(
        md.trim(),
        "| Name | Shared | Notes |\n| --- | --- | --- |\n|  | Shared | Last |"
    );
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(doc["blocks"][0]["rows"][1]["before"], 1);
}

/// An equation reads in linear form, not as its letters run together.
#[test]
fn equations_read_in_linear_form() {
    let r = |t: &str| format!("<m:r><m:t>{t}</m:t></m:r>");
    let part = |name: &str, body: &str| format!("<m:{name}>{body}</m:{name}>");
    let frac = |n: &str, d: &str| part("f", &(part("num", &r(n)) + &part("den", &r(d))));
    let math = [
        frac("p-v", "dg"),
        r(", "),
        part("sSup", &(part("e", &r("x")) + &part("sup", &r("2")))),
        r(", "),
        part("sSub", &(part("e", &r("a")) + &part("sub", &r("i+1")))),
        r(", "),
        part("rad", &(part("deg", "") + &part("e", &r("x")))),
        r(", "),
        part(
            "d",
            &(part("dPr", "<m:begChr m:val=\"[\"/><m:endChr m:val=\"]\"/>")
                + &part("e", &frac("1", "2"))),
        ),
        r(", "),
        part(
            "nary",
            &(part("naryPr", "<m:chr m:val=\"∑\"/>")
                + &part("sub", &r("i=1"))
                + &part("sup", &r("n"))
                + &part("e", &r("i"))),
        ),
    ]
    .concat();
    let text = "Cost (p-v)/dg, x^2, a_(i+1), √(x), [1/2], ∑_(i=1)^n i done";
    let body = format!(
        r#"<w:p><w:r><w:t xml:space="preserve">Cost </w:t></w:r><m:oMathPara><m:oMath>{math}</m:oMath></m:oMathPara><w:r><w:t xml:space="preserve"> done</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><m:oMath>{}</m:oMath></w:p></w:tc></w:tr></w:tbl>"#,
        frac("a", "b")
    );
    let (json, md, _) = read(&build(&body, None));
    assert!(md.starts_with(text), "{md}");
    assert!(md.contains("| a/b |"), "{md}");
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(doc["blocks"][0]["text"], text);
}

/// A shape shows nothing: no placeholder, and Word's automatic name is not alt
/// text. The JSON keeps its `drawing` block. A description is shown.
#[test]
fn a_bare_shape_gives_no_placeholder() {
    let shape = |attrs: &str| {
        format!(
            r#"<w:r><w:drawing><wp:inline><wp:docPr id="1" name="Rectangle 1" {attrs}/></wp:inline></w:drawing></w:r>"#
        )
    };
    let body = format!(
        r#"<w:p><w:r><w:t>Words beside a shape.</w:t></w:r>{}</w:p><w:p>{}</w:p><w:p>{}</w:p>"#,
        shape(""),
        shape(""),
        shape(r#"descr="Flow of work""#),
    );
    let (json, md, chunks) = read(&build(&body, None));
    assert_eq!(md, "Words beside a shape.\n\n[Image: Flow of work]");
    for c in &chunks {
        assert!(!c.concat().contains("Rectangle"), "{c:?}");
    }
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let shapes = doc["blocks"].as_array().unwrap().iter();
    let shapes: Vec<_> = shapes.filter(|b| b["shape"] == true).collect();
    assert_eq!(shapes.len(), 2, "{json}");
}
