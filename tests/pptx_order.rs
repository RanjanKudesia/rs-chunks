//! Slides are read in the order `p:sldIdLst` gives, none is left out, and
//! text is read however the XML writes it.

use std::io::Write;

use chunks_rs::formats::pptx;

fn zip(parts: &[(&str, String)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in parts {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

fn slide(body: &str) -> String {
    format!(
        r#"<p:sld xmlns:p="p" xmlns:a="a" xmlns:r="r"><p:cSld><p:spTree>{body}</p:spTree></p:cSld></p:sld>"#
    )
}

fn shape(text: &str) -> String {
    format!("<p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>")
}

/// `slide1.xml` is shown second; only it is in a section.
fn deck(first: &str) -> Vec<u8> {
    let presentation = r#"<p:presentation xmlns:p="p" xmlns:r="r"><p:sldIdLst><p:sldId id="256" r:id="rId2"/><p:sldId id="257" r:id="rId1"/></p:sldIdLst>
        <p:extLst><p14:sectionLst xmlns:p14="p14"><p14:section name="Ending"><p14:sldIdLst><p14:sldId id="257"/></p14:sldIdLst></p14:section></p14:sectionLst></p:extLst></p:presentation>"#;
    let rels = r#"<Relationships><Relationship Id="rId1" Target="slides/slide1.xml"/><Relationship Id="rId2" Target="/ppt/slides/slide2.xml"/></Relationships>"#;
    zip(&[
        ("ppt/presentation.xml", presentation.to_string()),
        ("ppt/_rels/presentation.xml.rels", rels.to_string()),
        ("ppt/slides/slide1.xml", slide(&shape("Shown last"))),
        ("ppt/slides/slide2.xml", slide(first)),
    ])
}

fn markdown(data: &[u8]) -> String {
    pptx::to_markdown_from_bytes(data).unwrap()
}

#[test]
fn slides_follow_the_id_list_and_section_mode_keeps_them_all() {
    let data = deck(&shape("Shown first"));
    let md = markdown(&data);
    assert!(md.find("Shown first") < md.find("Shown last"), "{md}");

    let chunks = pptx::chunk_from_bytes(&data, "section", 3, 1, 5, 3).unwrap();
    let text: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
    assert_eq!(text, ["Shown first", "Ending", "Shown last"]);
    assert_eq!(chunks[0].metadata["slide_range"], serde_json::json!([1, 1]));
    assert_eq!(chunks[2].metadata["slide_range"], serde_json::json!([2, 2]));
}

#[test]
fn one_branch_of_alternate_content_is_read() {
    let both = |choice: &str, fallback: &str| {
        deck(&format!(
            r#"<mc:AlternateContent xmlns:mc="mc"><mc:Choice Requires="x">{choice}</mc:Choice><mc:Fallback>{fallback}</mc:Fallback></mc:AlternateContent>"#
        ))
    };
    let md = markdown(&both(&shape("From choice"), &shape("From fallback")));
    assert!(
        md.contains("From choice") && !md.contains("From fallback"),
        "{md}"
    );
    let md = markdown(&both(
        "<p:contentPart r:id=\"rId9\"/>",
        &shape("From fallback"),
    ));
    assert!(md.contains("From fallback"), "{md}");
}

#[test]
fn smartart_cdata_is_read() {
    let diagram = r#"<dgm:dataModel xmlns:dgm="d" xmlns:a="a"><dgm:ptLst><dgm:pt><dgm:t><a:p><a:r><a:t><![CDATA[In <CDATA> box]]></a:t></a:r></a:p></dgm:t></dgm:pt></dgm:ptLst></dgm:dataModel>"#;
    let data = zip(&[
        (
            "ppt/slides/slide1.xml",
            slide(r#"<p:graphicFrame><dgm:relIds xmlns:dgm="d" r:dm="rId1"/></p:graphicFrame>"#),
        ),
        (
            "ppt/slides/_rels/slide1.xml.rels",
            r#"<Relationships><Relationship Id="rId1" Type="x/diagramData" Target="../diagrams/data1.xml"/></Relationships>"#.to_string(),
        ),
        ("ppt/diagrams/data1.xml", diagram.to_string()),
    ]);
    assert!(
        markdown(&data).contains("In <CDATA> box"),
        "{}",
        markdown(&data)
    );
}

#[test]
fn a_slide_in_no_section_takes_no_section_name() {
    let presentation = r#"<p:presentation xmlns:p="p" xmlns:r="r"><p:sldIdLst><p:sldId id="256" r:id="rId1"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst>
        <p:extLst><p14:sectionLst xmlns:p14="p14"><p14:section name="Opening"><p14:sldIdLst><p14:sldId id="256"/></p14:sldIdLst></p14:section></p14:sectionLst></p:extLst></p:presentation>"#;
    let rels = r#"<Relationships><Relationship Id="rId1" Target="slides/slide1.xml"/><Relationship Id="rId2" Target="slides/slide2.xml"/></Relationships>"#;
    let data = zip(&[
        ("ppt/presentation.xml", presentation.to_string()),
        ("ppt/_rels/presentation.xml.rels", rels.to_string()),
        ("ppt/slides/slide1.xml", slide(&shape("In the section"))),
        ("ppt/slides/slide2.xml", slide(&shape("In none"))),
    ]);
    let chunks = pptx::chunk_from_bytes(&data, "semantic", 3, 1, 5, 3).unwrap();
    let got: Vec<_> = chunks
        .iter()
        .map(|c| (c.content.as_str(), c.metadata["section_heading"].as_str()))
        .collect();
    assert_eq!(
        got,
        [("In the section", Some("Opening")), ("In none", None)]
    );
}

#[test]
fn the_table_prefix_stands_before_the_table() {
    let table = "<p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr><a:tc><a:txBody><a:p><a:r><a:t>cell</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>";
    let data = deck(&format!("{}{table}", shape("Prose first")));
    let chunks = pptx::chunk_from_bytes(&data, "default", 3, 1, 5, 3).unwrap();
    assert_eq!(chunks[0].content, "Prose first\nTable: cell");
    assert_eq!(chunks[0].content_type, "table");
    assert_eq!(chunks[0].metadata["blocks"], serde_json::json!([0, 2]));
}
