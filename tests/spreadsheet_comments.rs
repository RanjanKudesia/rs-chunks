//! Cell comments are in the structured document and in Markdown, not in the
//! chunks.

use std::io::Write;

use chunks_rs::formats::xlsx;

fn zipped(parts: &[(&str, String)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, body) in parts {
        z.start_file(*name, options).unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

const TYPES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn rels(of: &[(&str, &str)]) -> String {
    let all: String = of
        .iter()
        .enumerate()
        .map(|(i, (kind, target))| {
            format!(
                r#"<Relationship Id="rId{}" Type="{TYPES}/{kind}" Target="{target}"/>"#,
                i + 1
            )
        })
        .collect();
    format!("<Relationships>{all}</Relationships>")
}

/// A sheet `S` with one cell and these comment parts, and an empty sheet `E`
/// sharing its classic part.
fn workbook(comments: String, threaded: Option<String>) -> Vec<u8> {
    let mut sheet_rels = vec![("comments", "../comments1.xml")];
    if threaded.is_some() {
        sheet_rels.push(("threadedComment", "../threadedComments/t.xml"));
    }
    let sheet = |rows: &str| format!("<worksheet><sheetData>{rows}</sheetData></worksheet>");
    zipped(&[
        ("[Content_Types].xml", "<Types/>".into()),
        ("_rels/.rels", rels(&[("officeDocument", "xl/workbook.xml")])),
        ("xl/workbook.xml", r#"<workbook xmlns:r="r"><sheets><sheet name="S" sheetId="1" r:id="rId1"/><sheet name="E" sheetId="2" r:id="rId2"/></sheets></workbook>"#.into()),
        ("xl/_rels/workbook.xml.rels", rels(&[("worksheet", "worksheets/sheet1.xml"), ("worksheet", "worksheets/sheet2.xml"), ("person", "persons/p.xml")])),
        ("xl/worksheets/sheet1.xml", sheet(r#"<row r="1"><c r="A1" t="inlineStr"><is><t>cell</t></is></c></row>"#)),
        ("xl/worksheets/sheet2.xml", sheet("")),
        ("xl/worksheets/_rels/sheet1.xml.rels", rels(&sheet_rels)),
        ("xl/worksheets/_rels/sheet2.xml.rels", rels(&[("comments", "../comments2.xml")])),
        ("xl/comments1.xml", comments),
        ("xl/comments2.xml", r#"<comments><authors><author>Bo</author></authors><commentList><comment ref="C3" authorId="0"><text><r><t>on an </t></r><r><t>empty &amp; bare sheet</t></r><rPh><t>no</t></rPh></text></comment></commentList></comments>"#.into()),
        ("xl/persons/p.xml", r#"<personList><person displayName="Ann" id="{1}"/></personList>"#.into()),
        ("xl/threadedComments/t.xml", threaded.unwrap_or_default()),
    ])
}

fn classic(cells: &[(&str, &str)]) -> String {
    let all: String = cells
        .iter()
        .map(|(at, t)| {
            format!(r#"<comment ref="{at}" authorId="0"><text><t>{t}</t></text></comment>"#)
        })
        .collect();
    format!("<comments><authors><author><![CDATA[Ed]]></author></authors><commentList>{all}</commentList></comments>")
}

fn chunks(data: &[u8]) -> Vec<String> {
    xlsx::chunk_from_bytes(data, "xlsx", "row", 1, 3, 1, true, Vec::new(), true, 2000)
        .unwrap()
        .into_iter()
        .map(|c| c.content)
        .collect()
}

fn markdown_agrees(data: &[u8], ext: &str) -> String {
    let markdown = xlsx::to_markdown_from_bytes(data, ext).unwrap();
    let doc = xlsx::to_document_from_bytes(data, ext).unwrap();
    assert_eq!(markdown, xlsx::markdown_from_document(&doc).unwrap());
    markdown
}

#[test]
fn threads_replace_their_placeholders() {
    let threaded = r#"<ThreadedComments><threadedComment ref="B2" dT="2024-01-02T03:04:05.00" personId="{1}" id="{a}" done="1"><text>Why?</text></threadedComment><threadedComment ref="B2" personId="{1}" parentId="{a}"><text><![CDATA[Because.]]></text></threadedComment></ThreadedComments>"#;
    let data = workbook(
        classic(&[
            ("B2", "[Threaded comment] placeholder"),
            ("A1", "plain note"),
        ]),
        Some(threaded.into()),
    );
    assert_eq!(chunks(&data), ["cell: cell"]);
    assert_eq!(
        markdown_agrees(&data, "xlsx"),
        "## S\n\n| cell |\n| --- |\n\n> **Comment by Ed (A1):** plain note\n\n> **Comment by Ann (B2):** Why?\n\n> **Comment by Ann (B2):** Because.\n\n---\n\n## E\n\n> **Comment by Bo (C3):** on an empty & bare sheet"
    );
    let doc = xlsx::to_document_from_bytes(&data, "xlsx").unwrap();
    let got = serde_json::to_value(&doc.annotations.comments).unwrap();
    assert_eq!(
        got[1],
        serde_json::json!({"id": "1", "author": "Ann", "date": "2024-01-02T03:04:05.00",
            "text": "Why?", "blocks": [0], "resolved": true, "sheet": "S", "cell": "B2"})
    );
    assert_eq!(got[2]["parent"], "1");
    assert_eq!(got[3].get("blocks"), None);
    assert_eq!(
        serde_json::to_value(&doc.blocks[0]).unwrap()["comments"],
        serde_json::json!(["0", "1", "2"])
    );
}

#[test]
fn a_part_that_unpacks_to_far_too_much_is_cut() {
    // 80 MB in one comment, a few hundred kB zipped; then one never reached.
    let huge = "x".repeat(80 << 20);
    let data = workbook(
        classic(&[("A1", "first"), ("A2", &huge), ("A3", "late")]),
        None,
    );
    let doc = xlsx::to_document_from_bytes(&data, "xlsx").unwrap();
    let texts: Vec<&str> = doc
        .annotations
        .comments
        .iter()
        .map(|c| c.text.as_str())
        .collect();
    assert_eq!(texts, ["first"]);
}

#[test]
fn comments_are_counted_and_cut() {
    let long = "y".repeat(100_000);
    let mut cells = vec![("A1", long.as_str())];
    cells.resize(10_100, ("B1", "n"));
    let doc = xlsx::to_document_from_bytes(&workbook(classic(&cells), None), "xlsx").unwrap();
    assert_eq!(doc.annotations.comments.len(), 10_000);
    assert_eq!(doc.annotations.comments[0].text.len(), 32 << 10);
}

#[test]
fn ods_annotations_are_comments_not_cell_text() {
    let ns = "urn:oasis:names:tc:opendocument:xmlns";
    let data = zipped(&[
        (
            "mimetype",
            "application/vnd.oasis.opendocument.spreadsheet".into(),
        ),
        ("META-INF/manifest.xml", "<manifest:manifest/>".into()),
        (
            "content.xml",
            format!(
                r#"<office:document-content xmlns:office="{ns}:office:1.0" xmlns:table="{ns}:table:1.0" xmlns:text="{ns}:text:1.0" xmlns:dc="dc"><office:body><office:spreadsheet><table:table table:name="S"><table:table-row><table:table-cell table:number-columns-repeated="2"/><table:table-cell office:value-type="string"><office:annotation><dc:creator>Ann</dc:creator><dc:date>2024-05-06T07:08:09</dc:date><text:p><text:span>Check</text:span> this<text:s text:c="2"/>&lt;now&gt;</text:p><text:p>Please.</text:p></office:annotation><text:p>value</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#
            ),
        ),
    ]);
    let doc = xlsx::to_document_from_bytes(&data, "ods").unwrap();
    let comment = &doc.annotations.comments[0];
    assert_eq!(comment.cell.as_deref(), Some("C1"));
    assert_eq!(comment.author.as_deref(), Some("Ann"));
    assert_eq!(comment.date.as_deref(), Some("2024-05-06T07:08:09"));
    assert_eq!(comment.text, "Check this  <now>\nPlease.");
    let markdown = markdown_agrees(&data, "ods");
    assert!(
        markdown.ends_with("\n\n> **Comment by Ann (C1):** Check this <now> Please."),
        "{markdown}"
    );
    assert!(markdown.contains("| value |"), "{markdown}");
}

/// The binary containers, from the corpus: `NOTE` and `TXO` records, and
/// `BrtComment` ones.
#[test]
fn binary_comments_are_read() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../test_files/");
    for (file, ext, count, line) in [
        (
            "excel/poi_SimpleWithComments.xls",
            "xls",
            3,
            "> **Comment by Yegor Kozlov (B1):** Yegor Kozlov: first cell",
        ),
        (
            "xlsb/poi_comments.xlsb",
            "xlsb",
            4,
            "> **Comment by Sven Nissel (A1):** comment top row1 (index0)",
        ),
    ] {
        let Ok(data) = std::fs::read(format!("{root}{file}")) else {
            continue;
        };
        let doc = xlsx::to_document_from_bytes(&data, ext).unwrap();
        assert_eq!(doc.annotations.comments.len(), count, "{file}");
        let markdown = markdown_agrees(&data, ext);
        assert!(markdown.contains(line), "{file}: {markdown}");
    }
}

/// An edited document: comments that name only a block, over many sheets.
#[test]
fn many_sheets_and_comments_are_shared_out_once() {
    let mut doc =
        xlsx::to_document_from_bytes(&workbook(classic(&[("A1", "n")]), None), "xlsx").unwrap();
    let (block, sheet) = (doc.blocks[0].clone(), doc.annotations.sheets[0].clone());
    let mut comment = doc.annotations.comments[0].clone();
    comment.sheet = None;
    doc.blocks.clear();
    doc.annotations.sheets.clear();
    doc.annotations.comments.clear();
    // Walking every comment and block for every sheet would take minutes.
    for i in 0..3000 {
        let mut b = block.clone();
        b.common_mut().id = i;
        b.common_mut().location.sheet = Some(format!("S{i}"));
        doc.blocks.push(b);
        let mut s = sheet.clone();
        s.name = format!("S{i}");
        doc.annotations.sheets.push(s);
        comment.blocks = vec![i];
        comment.text = format!("note {i}");
        doc.annotations.comments.push(comment.clone());
    }
    let started = std::time::Instant::now();
    let markdown = xlsx::markdown_from_document(&doc).unwrap();
    assert!(started.elapsed().as_secs() < 20);
    assert!(
        markdown.contains("## S2999\n\n| cell |\n| --- |\n\n> **Comment by Ed (A1):** note 2999")
    );
}

/// BIFF5 keeps a note's text in its `NOTE` records, in the workbook's code
/// page, a long one in several.
#[test]
fn biff5_notes_are_read() {
    fn record(out: &mut Vec<u8>, id: u16, body: &[u8]) {
        out.extend(id.to_le_bytes());
        out.extend((body.len() as u16).to_le_bytes());
        out.extend(body);
    }
    let words = |all: &[u16]| {
        all.iter()
            .flat_map(|n| n.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    let mut stream = Vec::new();
    record(&mut stream, 0x0809, &words(&[0x0500, 5, 0, 0]));
    record(&mut stream, 0x0042, &words(&[1251]));
    // BoundSheet and EOF are 12 and 4 bytes.
    let start = stream.len() as u32 + 16;
    let mut bound = start.to_le_bytes().to_vec();
    bound.extend([0, 0, 1, b'S']);
    record(&mut stream, 0x0085, &bound);
    record(&mut stream, 0x000A, &[]);
    record(&mut stream, 0x0809, &words(&[0x0500, 0x10, 0, 0]));
    let mut label = words(&[0, 0, 0, 4]);
    label.extend(b"cell");
    record(&mut stream, 0x0204, &label);
    // Six bytes of Cyrillic in two records, at B3.
    let mut note = words(&[2, 1, 6]);
    note.extend([0xCF, 0xF0, 0xE8]);
    record(&mut stream, 0x001C, &note);
    let mut more = words(&[0xFFFF, 0, 3]);
    more.extend([0xE2, 0xE5, 0xF2]);
    record(&mut stream, 0x001C, &more);
    record(&mut stream, 0x000A, &[]);

    let mut file = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).unwrap();
    file.create_stream("Book")
        .unwrap()
        .write_all(&stream)
        .unwrap();
    file.flush().unwrap();
    let data = file.into_inner().into_inner();

    let markdown = markdown_agrees(&data, "xls");
    assert!(
        markdown.contains("> **Comment (B3):** Привет"),
        "{markdown}"
    );
}
