//! Word bodies that were read wrong: deep nesting, text boxes, encodings,
//! numbering switched off, empty nested tables, List Paragraph, drop caps.

use std::io::Write;

use chunks_rs::{chunk_document, get_chunks_from_bytes, get_json_from_bytes};
use chunks_rs::{get_markdown_from_bytes, render_markdown};

const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006""#;
const MODES: [&str; 7] = [
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

fn zip_of(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in parts {
        out.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(data).unwrap();
    }
    out.finish().unwrap().into_inner()
}

fn document(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {NS}><w:body>{body}<w:sectPr/></w:body></w:document>"#
    )
}

fn package(main: Vec<u8>, extra: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut parts = vec![("word/document.xml", main)];
    parts.extend(extra.iter().cloned());
    zip_of(&parts)
}

fn docx(body: &str) -> Vec<u8> {
    package(document(body).into_bytes(), &[])
}

fn with(body: &str, extra: &[(&str, String)]) -> Vec<u8> {
    let extra: Vec<_> = extra
        .iter()
        .map(|(n, x)| (*n, x.clone().into_bytes()))
        .collect();
    package(document(body).into_bytes(), &extra)
}

fn r(s: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{s}</w:t></w:r>"#)
}
fn p(inner: &str) -> String {
    format!("<w:p>{inner}</w:p>")
}
fn pp(ppr: &str, inner: &str) -> String {
    format!("<w:p><w:pPr>{ppr}</w:pPr>{inner}</w:p>")
}
fn cell(x: &str) -> String {
    format!("<w:tc><w:tcPr/>{x}</w:tc>")
}
fn tbl(x: &str) -> String {
    format!("<w:tbl><w:tblPr/><w:tblGrid><w:gridCol/></w:tblGrid><w:tr>{x}</w:tr></w:tbl>")
}
fn nest(mut x: String, depth: usize) -> String {
    for _ in 0..depth {
        x = tbl(&cell(&(x + "<w:p/>")));
    }
    x
}

/// Markdown and every mode's chunks, the same from the file and from its JSON.
/// Returns the Markdown.
fn agree(bytes: &[u8]) -> String {
    let md = get_markdown_from_bytes(bytes, "a.docx").unwrap();
    let json = get_json_from_bytes(bytes, "a.docx").unwrap();
    assert_eq!(render_markdown(&json).unwrap(), md, "markdown from JSON");
    for mode in MODES {
        let of_file = get_chunks_from_bytes(bytes, "a.docx", mode, 3, 1, 3, 15).unwrap();
        let of_json = chunk_document(&json, mode, 3, 1, 3, 15).unwrap();
        let text = |c: &[chunks_rs::Chunk]| {
            c.iter()
                .map(|c| (c.content.clone(), c.metadata.to_string()))
                .collect::<Vec<_>>()
        };
        assert_eq!(text(&of_json), text(&of_file), "{mode}");
    }
    md
}

fn all_text(bytes: &[u8]) -> String {
    let chunks = get_chunks_from_bytes(bytes, "a.docx", "default", 3, 1, 3, 15).unwrap();
    let c: Vec<_> = chunks.iter().map(|c| c.content.as_str()).collect();
    c.join("\n")
}

fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    let t = std::thread::Builder::new().stack_size(1024 * 1024);
    t.spawn(f).unwrap().join().unwrap();
}

#[test]
fn deeply_nested_tables_are_read_back_and_keep_their_text() {
    on_small_stack(|| {
        for depth in [1, 16, 17, 20, 40, 100, 20_000] {
            let started = std::time::Instant::now();
            let body = nest(p(&r("needle")), depth);
            let md = agree(&docx(&body));
            assert!(md.contains("needle"), "{depth}: {md}");
            assert!(started.elapsed().as_secs() < 60, "{depth}");
        }
        // Text at every level, a note and a picture below the limit.
        let mut body = p(&r("x0 |"));
        for i in 1..40 {
            body = tbl(&cell(&(p(&r(&format!("x{i}"))) + &body + &p(&r("after")))));
        }
        let bytes = docx(&body);
        let md = agree(&bytes);
        for i in 0..40 {
            assert!(md.contains(&format!("x{i}")), "{i}: {md}");
        }
        assert!(all_text(&bytes).contains("x0"));
    });
}

#[test]
fn deeply_nested_tables_in_other_formats_read_back() {
    on_small_stack(|| {
        for depth in [20, 40, 100, 20_000] {
            let mut html = "needle".to_string();
            for _ in 0..depth {
                html = format!("<table><tr><td>{html}</td></tr></table>");
            }
            let odt_body = "<table:table><table:table-row><table:table-cell>".repeat(depth)
                + "<text:p>needle</text:p>"
                + &"</table:table-cell></table:table-row></table:table>".repeat(depth);
            let odt = zip_of(&[(
                "content.xml",
                format!(r#"<office:document-content xmlns:office="o" xmlns:table="t" xmlns:text="x"><office:body><office:text>{odt_body}</office:text></office:body></office:document-content>"#).into_bytes(),
            )]);
            let rtf = format!(
                "{{\\rtf1 {}needle{}\\par}}",
                "\\trowd\\intbl\\itap2 ".repeat(depth),
                "\\nestcell\\nestrow ".repeat(depth)
            );
            for (name, bytes) in [
                ("a.html", html.into_bytes()),
                ("a.odt", odt),
                ("a.rtf", rtf.into_bytes()),
            ] {
                let md = get_markdown_from_bytes(&bytes, name).unwrap();
                let json = get_json_from_bytes(&bytes, name).unwrap();
                assert_eq!(render_markdown(&json).unwrap(), md, "{name} {depth}");
                assert!(md.contains("needle"), "{name} {depth}");
            }
        }
    });
}

fn vml(content: &str) -> String {
    format!(
        "<w:r><w:pict><v:shape><v:textbox><w:txbxContent>{content}</w:txbxContent></v:textbox></v:shape></w:pict></w:r>"
    )
}
fn wps(content: &str) -> String {
    format!(
        r#"<w:r><mc:AlternateContent><mc:Choice Requires="wps"><w:drawing><wp:inline><wp:docPr id="1" name="o"/><a:graphic><a:graphicData><wps:wsp><wps:txbx><w:txbxContent>{content}</w:txbxContent></wps:txbx></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></mc:Choice></mc:AlternateContent></w:r>"#
    )
}

#[test]
fn text_around_a_box_holding_a_table_is_kept() {
    let table = tbl(&cell(&p(&r("BOXCELL"))));
    for boxed in [vml as fn(&str) -> String, wps] {
        let one = boxed(&table);
        let mixed = boxed(&(table.clone() + &p(&r("BOXPARA"))));
        for body in [
            p(&(r("BEFORE ") + &one + &r("AFTER"))),
            p(&(r("BEFORE ") + &one + &r("MIDDLE ") + &mixed + &r("AFTER"))),
            tbl(&cell(&p(&(r("BEFORE ") + &one + &r("AFTER"))))),
            p(&(r("BEFORE ") + &boxed(&tbl(&cell(&p(&vml(&table))))) + &r("AFTER"))),
        ] {
            let md = agree(&docx(&body));
            let text = all_text(&docx(&body));
            for word in ["BEFORE", "AFTER", "BOXCELL"] {
                assert_eq!(md.matches(word).count(), body.matches(word).count(), "{md}");
                assert!(text.contains(word), "{word}: {text}");
            }
            if body.contains("MIDDLE") {
                assert!(md.contains("MIDDLE") && md.contains("BOXPARA"), "{md}");
            }
        }
    }
}

fn utf16(s: &str) -> Vec<u8> {
    let s = s.replace("UTF-8", "UTF-16");
    let mut out = vec![0xFF, 0xFE];
    out.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
    out
}

#[test]
fn a_utf16_or_damaged_package_is_read() {
    let body = document(&pp(
        r#"<w:pStyle w:val="H"/>"#,
        &(r("HELLO é 中") + r#"<w:r><w:footnoteReference w:id="1"/></w:r>"#),
    ));
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:styles {NS}><w:style w:styleId="H"><w:name w:val="heading 1"/></w:style></w:styles>"#
    );
    let notes = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:footnotes {NS}><w:footnote w:id="1">{}</w:footnote></w:footnotes>"#,
        p(&r("NOTE ü"))
    );
    let rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships><Relationship Id="f" Type="x/footnotes" Target="footnotes.xml"/><Relationship Id="s" Type="x/styles" Target="styles.xml"/></Relationships>"#;
    let be = |s: &str| -> Vec<u8> {
        let mut out = vec![0xFE, 0xFF];
        out.extend(s.encode_utf16().flat_map(u16::to_be_bytes));
        out
    };
    let bytes = package(
        utf16(&body),
        &[
            ("word/styles.xml", utf16(&styles)),
            ("word/footnotes.xml", be(&notes)),
            ("word/_rels/document.xml.rels", utf16(rels)),
        ],
    );
    let md = agree(&bytes);
    assert!(md.contains("# HELLO é 中"), "{md}");
    assert!(md.contains("NOTE ü"), "{md}");

    // One bad byte costs that byte.
    let mut bad = document(&(p(&r("one")) + &p(&r("tw@o")) + &p(&r("three")))).into_bytes();
    let at = bad.iter().position(|&b| b == b'@').unwrap();
    bad[at] = 0xFF;
    let md = agree(&package(bad, &[]));
    for word in ["one", "tw\u{fffd}o", "three"] {
        assert!(md.contains(word), "{md}");
    }

    // A declared 8-bit encoding.
    let latin = document(&p(&r("caf@"))).replace("UTF-8", "windows-1252");
    let mut latin = latin.into_bytes();
    let at = latin.iter().position(|&b| b == b'@').unwrap();
    latin[at] = 0xE9;
    assert!(agree(&package(latin, &[])).contains("café"));
}

#[test]
fn xml_nothing_could_be_read_of_is_an_error() {
    let whole = document(&p(&r("text")));
    for broken in [
        "".to_string(),
        "not xml at all".to_string(),
        "\u{0}\u{1}\u{2}garbage".to_string(),
        whole[..whole.find("<w:p>").unwrap() + 8].to_string(),
    ] {
        let bytes = package(broken.clone().into_bytes(), &[]);
        let e = get_chunks_from_bytes(&bytes, "a.docx", "default", 3, 1, 3, 15);
        assert!(e.is_err(), "{broken:?}");
        assert!(
            get_markdown_from_bytes(&bytes, "a.docx").is_err(),
            "{broken:?}"
        );
        assert!(get_json_from_bytes(&bytes, "a.docx").is_err(), "{broken:?}");
    }
    // Really empty.
    for empty in [
        document(""),
        format!("<w:document {NS}><w:body/></w:document>"),
    ] {
        assert_eq!(agree(&package(empty.into_bytes(), &[])), "");
    }
    // Read in part: cut after a whole paragraph.
    let cut = &whole[..whole.find("<w:sectPr").unwrap()];
    assert_eq!(agree(&package(cut.as_bytes().to_vec(), &[])), "text");
}

fn numbering() -> String {
    format!(
        r#"<w:numbering {NS}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
    )
}
fn num(id: u32) -> String {
    format!(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{id}"/></w:numPr>"#)
}
fn style(id: &str, name: &str, based: &str, ppr: &str) -> String {
    format!(
        r#"<w:style w:type="paragraph" w:styleId="{id}"><w:name w:val="{name}"/><w:basedOn w:val="{based}"/><w:pPr>{ppr}</w:pPr></w:style>"#
    )
}

#[test]
fn num_id_zero_switches_numbering_off() {
    let styles = format!(
        "<w:styles {NS}>{}{}{}{}</w:styles>",
        style("ListNumber", "List Number", "", &num(1)),
        style("Off", "List Number Off", "ListNumber", &num(0)),
        style("H", "heading 1", "", &num(1)),
        style("HOff", "Head Off", "H", &num(0)),
    );
    let styled = |s: &str| format!(r#"<w:pStyle w:val="{s}"/>"#);
    let body = pp(&styled("ListNumber"), &r("first"))
        + &pp(&(styled("ListNumber") + &num(0)), &r("direct"))
        + &pp(&num(0), &r("bare"))
        + &pp(&styled("Off"), &r("style"))
        + &tbl(&cell(&pp(&styled("Off"), &r("cell"))))
        + &pp(&(styled("H") + &num(0)), &r("plainhead"))
        + &pp(&styled("HOff"), &r("offhead"))
        + &pp(&styled("ListNumber"), &r("second"));
    let md = agree(&with(
        &body,
        &[
            ("word/styles.xml", styles),
            ("word/numbering.xml", numbering()),
        ],
    ));
    for line in [
        "1. first",
        "\n\ndirect",
        "\n\nbare",
        "\n\nstyle",
        "# plainhead",
        "# offhead",
        "2. second",
    ] {
        assert!(md.contains(line), "{line:?} in {md:?}");
    }
}

#[test]
fn list_paragraph_without_numbering_is_no_list() {
    let styles = format!(
        "<w:styles {NS}>{}{}{}</w:styles>",
        style(
            "ListParagraph",
            "List Paragraph",
            "",
            r#"<w:ind w:left="720"/>"#
        ),
        style("ListBullet", "List Bullet", "", ""),
        style(
            "Numbered",
            "List Paragraph Numbered",
            "ListParagraph",
            &num(1)
        ),
    );
    let styled = |s: &str| format!(r#"<w:pStyle w:val="{s}"/>"#);
    let body = pp(&styled("ListParagraph"), &r("indented"))
        + &pp(&styled("ListBullet"), &r("bullet"))
        + &pp(&(styled("ListParagraph") + &num(1)), &r("direct"))
        + &pp(&styled("Numbered"), &r("through"));
    let md = agree(&with(
        &body,
        &[
            ("word/styles.xml", styles),
            ("word/numbering.xml", numbering()),
        ],
    ));
    assert!(md.trim_start().starts_with("indented\n"), "{md:?}");
    for line in ["- bullet", "1. direct", "2. through"] {
        assert!(md.contains(line), "{line:?} in {md:?}");
    }
}

#[test]
fn an_empty_nested_table_writes_nothing() {
    let empty = |rows: usize, cols: usize| {
        let row = format!("<w:tr>{}</w:tr>", cell("<w:p/>").repeat(cols));
        format!("<w:tbl>{}</w:tbl>", row.repeat(rows))
    };
    let outer = |x: &str| tbl(&(cell(&(p(&r("a")) + x + "<w:p/>")) + &cell(&p(&r("b")))));
    let md = agree(&docx(&outer(&empty(2, 3))));
    assert!(md.trim_start().starts_with("| a | b |"), "{md:?}");
    let deeper = tbl(&cell(&(empty(2, 2) + "<w:p/>")));
    assert!(agree(&docx(&outer(&deeper)))
        .trim_start()
        .starts_with("| a | b |"));
    let some = format!(
        "<w:tbl><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr></w:tbl>",
        cell(&p(&r("x"))),
        cell("<w:p/>"),
        cell("<w:p/>"),
        cell("<w:p/>")
    );
    let md = agree(&docx(&outer(&some)));
    assert!(md.trim_start().starts_with("| a x \\| | b |"), "{md:?}");

    let odt_cell = |x: &str| format!("<table:table-cell>{x}</table:table-cell>");
    let odt_table =
        |x: &str| format!("<table:table><table:table-row>{x}</table:table-row></table:table>");
    let inner = odt_table(&(odt_cell("<text:p/>") + &odt_cell("<text:p/>")));
    let body = odt_table(
        &(odt_cell(&("<text:p>a</text:p>".to_string() + &inner)) + &odt_cell("<text:p>b</text:p>")),
    );
    let odt = zip_of(&[(
        "content.xml",
        format!(r#"<office:document-content xmlns:office="o" xmlns:table="t" xmlns:text="x"><office:body><office:text>{body}</office:text></office:body></office:document-content>"#).into_bytes(),
    )]);
    let md = get_markdown_from_bytes(&odt, "a.odt").unwrap();
    assert!(md.trim_start().starts_with("| a | b |"), "odt: {md:?}");

    let html =
        b"<table><tr><td>a<table><tr><td></td><td></td></tr></table></td><td>b</td></tr></table>";
    assert_eq!(
        get_markdown_from_bytes(html, "a.html").unwrap().trim(),
        "| a | b |\n| --- | --- |"
    );
}

#[test]
fn a_drop_cap_is_joined_to_its_paragraph() {
    let cap = |kind: &str, s: &str| {
        pp(
            &format!(r#"<w:framePr w:dropCap="{kind}" w:lines="3"/>"#),
            s,
        )
    };
    let bold = |s: &str| format!("<w:r><w:rPr><w:b/></w:rPr><w:t>{s}</w:t></w:r>");
    for kind in ["drop", "margin"] {
        let body = cap(kind, &r("L")) + &pp(r#"<w:jc w:val="both"/>"#, &r("orem ipsum"));
        assert_eq!(agree(&docx(&body)), "Lorem ipsum");
        let head = cap(kind, &bold("L")) + &pp(r#"<w:outlineLvl w:val="0"/>"#, &bold("orem"));
        assert_eq!(agree(&docx(&head)), "# **Lorem**");
        assert_eq!(
            agree(&docx(&tbl(&cell(&body)))),
            agree(&docx(&tbl(&cell(&p(&r("Lorem ipsum"))))))
        );
        // No next paragraph: its own.
        let end = p(&r("a")) + &cap(kind, &r("L"));
        assert_eq!(agree(&docx(&end)), "a\n\nL");
        let table = cap(kind, &r("L")) + &tbl(&cell(&p(&r("c")))) + &p(&r("orem"));
        let md = agree(&docx(&table));
        assert!(
            md.trim_start().starts_with("L\n\n|") && md.ends_with("orem"),
            "{md:?}"
        );
    }
    assert_eq!(
        agree(&docx(&(cap("none", &r("L")) + &p(&r("orem"))))),
        "L\n\norem"
    );
}
