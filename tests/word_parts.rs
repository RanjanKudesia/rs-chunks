//! Text kept in parts beside the body: SmartArt, chart titles, headers.

use std::io::Write;

const MODES: [&str; 7] = [
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

const NS: &str = concat!(
    r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
    r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
    r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
    r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" "#,
    r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" "#,
    r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" "#,
    r#"xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" "#,
    r#"xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram""#
);
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn zip_of(parts: &[(&str, String)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in parts {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

/// `(id, type, target)`.
fn rels(items: &[(&str, &str, &str)]) -> String {
    let all: String = items
        .iter()
        .map(|(i, t, g)| format!(r#"<Relationship Id="{i}" Type="{REL}/{t}" Target="{g}"/>"#))
        .collect();
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{all}</Relationships>"#
    )
}

fn p(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

fn drawing(data: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:inline><wp:docPr id="1" name="o"/><a:graphic><a:graphicData>{data}</a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
    )
}

fn docx(body: &str, doc_rels: &[(&str, &str, &str)], extra: &[(&str, String)]) -> Vec<u8> {
    let mut parts = vec![
        (
            "_rels/.rels",
            rels(&[("rId1", "officeDocument", "word/document.xml")]),
        ),
        (
            "word/document.xml",
            format!("<w:document {NS}><w:body>{body}</w:body></w:document>"),
        ),
        ("word/_rels/document.xml.rels", rels(doc_rels)),
    ];
    parts.extend(extra.iter().cloned());
    zip_of(&parts)
}

fn diagram(texts: &[&str]) -> String {
    let pts: String = texts
        .iter()
        .map(|t| format!("<dgm:pt><dgm:t><a:p><a:r><a:t>{t}</a:t></a:r></a:p></dgm:t></dgm:pt>"))
        .collect();
    format!("<dgm:dataModel {NS}><dgm:ptLst>{pts}</dgm:ptLst></dgm:dataModel>")
}

fn rich(tag: &str, text: &str) -> String {
    format!(
        "<c:{tag}><c:tx><c:rich><a:p><a:r><a:t>{text}</a:t></a:r></a:p></c:rich></c:tx></c:{tag}>"
    )
}

/// A chart part: title, axis titles, and one point when `data`.
fn chart(title: &str, axes: &[&str], data: bool) -> String {
    let title = if title.is_empty() {
        String::new()
    } else {
        rich("title", title)
    };
    let ser = if data {
        "<c:barChart><c:ser><c:tx><c:v>Sales</c:v></c:tx><c:cat><c:strLit><c:pt idx=\"0\"><c:v>Q1</c:v></c:pt></c:strLit></c:cat><c:val><c:numLit><c:pt idx=\"0\"><c:v>5</c:v></c:pt></c:numLit></c:val></c:ser></c:barChart>"
    } else {
        ""
    };
    let axes: String = axes
        .iter()
        .map(|a| format!("<c:valAx>{}</c:valAx>", rich("title", a)))
        .collect();
    format!("<c:chartSpace {NS}><c:chart>{title}<c:plotArea>{ser}{axes}</c:plotArea></c:chart></c:chartSpace>")
}

fn count(hay: &str, needle: &str) -> usize {
    hay.matches(needle).count()
}

/// Each word once in JSON, Markdown and every chunk mode, in this order, and
/// the JSON reads back to the same Markdown and chunks.
fn everywhere(data: &[u8], name: &str, words: &[&str]) {
    let json = chunks_rs::get_json_from_bytes(data, name).unwrap();
    let md = chunks_rs::get_markdown_from_bytes(data, name).unwrap();
    assert_eq!(chunks_rs::render_markdown(&json).unwrap(), md);
    let check = |out: &str, what: &str| {
        let mut at = 0;
        for w in words {
            assert_eq!(count(out, w), 1, "{what}: {w}\n{out}");
            let found = out.find(w).unwrap();
            assert!(found >= at, "{what}: order of {w}\n{out}");
            at = found;
        }
    };
    check(&md, "markdown");
    check(&json, "json");
    for mode in MODES {
        let chunks = chunks_rs::get_chunks_from_bytes(data, name, mode, 3, 0, 50, 2000).unwrap();
        let text: String = chunks
            .iter()
            .map(|c| c.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        check(&text, mode);
        let again = chunks_rs::chunk_document(&json, mode, 3, 0, 50, 2000).unwrap();
        assert_eq!(
            serde_json::to_string(&again).unwrap(),
            serde_json::to_string(&chunks).unwrap(),
            "{mode}"
        );
    }
}

#[test]
fn smartart_text_is_read_where_the_diagram_stands() {
    let dm = |id| drawing(&format!(r#"<dgm:relIds r:dm="{id}"/>"#));
    // Once beside an mc:Fallback copy, once in a table cell.
    let body = format!(
        "{}<w:p><mc:AlternateContent><mc:Choice Requires=\"dgm\">{}</mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent></w:p>\
         <w:tbl><w:tr><w:tc><w:p><w:r><w:t>cellword</w:t></w:r>{}</w:p></w:tc></w:tr></w:tbl>{}",
        p("before the diagram"),
        dm("d1"),
        dm("d1"),
        dm("d2"),
        p("after the diagram")
    );
    let data = docx(
        &body,
        &[
            ("d1", "diagramData", "diagrams/data1.xml"),
            ("d2", "diagramData", "diagrams/data2.xml"),
        ],
        &[
            (
                "word/diagrams/data1.xml",
                diagram(&["Alpha step", "Beta step"]),
            ),
            ("word/diagrams/data2.xml", diagram(&["Gamma step"])),
        ],
    );
    everywhere(
        &data,
        "x.docx",
        &[
            "before the diagram",
            "Alpha step",
            "Beta step",
            "cellword",
            "Gamma step",
            "after the diagram",
        ],
    );
}

fn charted(part: String) -> Vec<u8> {
    let body = format!(
        "{}<w:p>{}</w:p>{}",
        p("before the chart"),
        drawing(r#"<c:chart r:id="c1"/>"#),
        p("after the chart")
    );
    docx(
        &body,
        &[("c1", "chart", "charts/chart1.xml")],
        &[("word/charts/chart1.xml", part)],
    )
}

#[test]
fn chart_titles_are_kept_with_and_without_data() {
    for data in [false, true] {
        let file = charted(chart(
            "Revenue by quarter",
            &["Fiscal axis", "Euro axis"],
            data,
        ));
        everywhere(
            &file,
            "x.docx",
            &[
                "before the chart",
                "Revenue by quarter",
                "Fiscal axis",
                "Euro axis",
                "after the chart",
            ],
        );
    }
    // Axis titles alone.
    everywhere(
        &charted(chart("", &["Lonely axis"], false)),
        "x.docx",
        &["before the chart", "Lonely axis", "after the chart"],
    );
    // No text at all: the placeholder, as before.
    let md = chunks_rs::get_markdown_from_bytes(&charted(chart("", &[], false)), "x.docx").unwrap();
    assert_eq!(count(&md, "[Image]"), 1, "{md}");
}

#[test]
fn pptx_chart_titles_are_kept_with_and_without_data() {
    for data in [false, true] {
        let slide = format!(
            r#"<p:sld {NS}><p:cSld><p:spTree><p:graphicFrame><a:graphic><a:graphicData><c:chart r:id="c1"/></a:graphicData></a:graphic></p:graphicFrame></p:spTree></p:cSld></p:sld>"#
        );
        let file = zip_of(&[
            ("ppt/slides/slide1.xml", slide),
            (
                "ppt/slides/_rels/slide1.xml.rels",
                rels(&[("c1", "chart", "../charts/chart1.xml")]),
            ),
            (
                "ppt/charts/chart1.xml",
                chart("Revenue by quarter", &["Fiscal axis", "Euro axis"], data),
            ),
        ]);
        everywhere(
            &file,
            "x.pptx",
            &["Revenue by quarter", "Fiscal axis", "Euro axis"],
        );
    }
}

#[test]
fn a_text_box_in_a_header_or_note_is_read_once() {
    let boxed = |t: &str| {
        let body = format!("<w:txbxContent>{}</w:txbxContent>", p(t));
        format!(
            "<w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"wps\">{body}</mc:Choice><mc:Fallback>{body}</mc:Fallback></mc:AlternateContent></w:r></w:p>"
        )
    };
    // Nested: a box in a box, each with its own copy.
    let inner =
        boxed("inner words").replacen("<w:p>", "<w:p><w:r><w:t>outer words </w:t></w:r>", 1);
    let nested = format!(
        "<mc:AlternateContent><mc:Choice Requires=\"wps\"><w:txbxContent>{inner}</w:txbxContent></mc:Choice><mc:Fallback><w:txbxContent>{inner}</w:txbxContent></mc:Fallback></mc:AlternateContent>"
    );
    let body = "<w:p><w:r><w:t>body</w:t></w:r><w:r><w:footnoteReference w:id=\"1\"/></w:r></w:p><w:sectPr><w:headerReference w:type=\"default\" r:id=\"h\"/></w:sectPr>";
    let data = docx(
        body,
        &[("h", "header", "header1.xml")],
        &[
            (
                "word/header1.xml",
                format!("<w:hdr {NS}>{}{nested}</w:hdr>", boxed("head words")),
            ),
            (
                "word/footnotes.xml",
                format!(
                    "<w:footnotes {NS}><w:footnote w:id=\"1\">{}</w:footnote></w:footnotes>",
                    boxed("note words")
                ),
            ),
        ],
    );
    let json = chunks_rs::get_json_from_bytes(&data, "x.docx").unwrap();
    for w in ["head words", "outer words", "inner words", "note words"] {
        assert_eq!(count(&json, w), 1, "{w}\n{json}");
    }
}

#[test]
fn a_hostile_header_reads_in_linear_time() {
    let unit = "<mc:AlternateContent><mc:Choice><w:p><w:r><w:t>x</w:t></w:r></w:p></mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent>";
    for header in [
        unit.repeat(20_000),
        "<mc:AlternateContent><mc:Choice>".repeat(200_000),
        "<mc:Fallback".repeat(200_000),
        "<mc:Choice x".repeat(200_000) + ">",
        "<w:del ".repeat(200_000) + "/>",
    ] {
        let data = docx(
            &format!(
                "{}<w:sectPr><w:headerReference w:type=\"default\" r:id=\"h\"/></w:sectPr>",
                p("body")
            ),
            &[("h", "header", "header1.xml")],
            &[("word/header1.xml", format!("<w:hdr {NS}>{header}</w:hdr>"))],
        );
        let started = std::time::Instant::now();
        chunks_rs::get_json_from_bytes(&data, "x.docx").unwrap();
        assert!(started.elapsed().as_secs() < 10);
    }
}

/// A PDF of one page for each content stream; `""` is a blank page.
fn pdf(pages: &[&str]) -> Vec<u8> {
    let kids: String = (0..pages.len())
        .map(|i| format!("{} 0 R ", 3 + 2 * i))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
    ];
    for (i, content) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R >>",
            4 + 2 * i
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut at = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        at.push(out.len());
        out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).bytes());
    for a in at {
        out.extend(format!("{a:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );
    out
}

/// What each PDF entry point answers: `Ok(true)` for an empty result.
fn every_entry_point(data: &[u8]) -> Vec<Result<bool, String>> {
    let text = |e: chunks_rs::ChunkError| e.to_string();
    let mut out = Vec::new();
    for mode in MODES {
        out.push(
            chunks_rs::get_chunks_from_bytes(data, "x.pdf", mode, 3, 0, 50, 2000)
                .map(|c| c.is_empty())
                .map_err(text),
        );
        let path = std::env::temp_dir().join(format!(
            "blank-{}-{}-{mode}.pdf",
            std::process::id(),
            data.len()
        ));
        std::fs::write(&path, data).unwrap();
        let streamed: Result<Vec<_>, _> =
            chunks_rs::formats::pdf::stream(path.to_str().unwrap(), mode, 3, 0, 50, 2000)
                .and_then(|s| s.collect());
        std::fs::remove_file(path).unwrap();
        out.push(streamed.map(|c| c.is_empty()).map_err(text));
    }
    out.push(
        chunks_rs::get_markdown_from_bytes(data, "x.pdf")
            .map(|m| m.is_empty())
            .map_err(text),
    );
    out.push(
        chunks_rs::get_json_from_bytes(data, "x.pdf")
            .map(|j| {
                assert_eq!(chunks_rs::render_markdown(&j).unwrap(), "");
                for mode in MODES {
                    assert!(chunks_rs::chunk_document(&j, mode, 3, 0, 50, 2000)
                        .unwrap()
                        .is_empty());
                }
                true
            })
            .map_err(text),
    );
    out
}

#[test]
fn a_blank_pdf_page_is_not_a_scan() {
    // White space, and state with nothing painted.
    for pages in [&[""][..], &["", " q 1 0 0 1 0 0 cm 0 0 10 10 re n Q "][..]] {
        for answer in every_entry_point(&pdf(pages)) {
            assert_eq!(answer, Ok(true), "{pages:?}");
        }
        let (chunks, images) = chunks_rs::get_chunks_with_images_from_bytes(
            &pdf(pages),
            "x.pdf",
            "default",
            3,
            0,
            50,
            2000,
        )
        .unwrap();
        assert!(chunks.is_empty() && images.is_empty());
        let (md, images) =
            chunks_rs::get_markdown_with_images_from_bytes(&pdf(pages), "x.pdf").unwrap();
        assert!(md.is_empty() && images.is_empty());
    }
}

#[test]
fn a_page_of_shapes_is_an_error_that_says_so() {
    for answer in every_entry_point(&pdf(&["", "0 0 100 100 re f"])) {
        let message = answer.unwrap_err();
        assert!(message.contains("only drawn shapes"), "{message}");
        assert!(!message.contains("scanned"), "{message}");
    }
}

#[test]
fn a_page_with_an_image_or_damage_is_still_a_scan() {
    let inline = "BI /W 1 /H 1 /IM true ID x EI";
    for page in [
        inline,
        "BT (lost) Tj ET",
        "/Missing Do",
        "\u{1}\u{2}garbage",
    ] {
        for answer in every_entry_point(&pdf(&["", page])) {
            let message = answer.expect_err(page);
            assert!(
                message.contains("scanned or image-only"),
                "{page}: {message}"
            );
        }
    }
}
