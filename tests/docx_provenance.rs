//! `metadata.blocks` for Word is computed from the plain walk while the JSON
//! is built from the rich one, so the two must count ids alike — including
//! where no fixture goes: content hidden under a merged cell, paragraphs of
//! nothing but formatted spaces, text boxes, lists cut by pictures' breaks.

use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;

fn docx(body: &str) -> Vec<u8> {
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>{body}</w:body></w:document>"#
    );
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let d = SimpleFileOptions::default();
    zw.start_file("_rels/.rels", d).unwrap();
    zw.write_all(br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#).unwrap();
    zw.start_file("word/document.xml", d).unwrap();
    zw.write_all(doc.as_bytes()).unwrap();
    zw.finish().unwrap().into_inner()
}

fn p(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

fn item(text: &str, style: &str) -> String {
    format!(r#"<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#)
}

/// Every block's text, by id, and every mode's chunks name exactly the
/// blocks whose (unique) words they contain.
fn check(body: &str) {
    let bytes = docx(body);
    let doc = chunks_rs::formats::docx::to_document_from_bytes(&bytes).unwrap();
    let json: serde_json::Value = serde_json::from_str(&doc.to_json()).unwrap();
    let words = |b: &serde_json::Value| -> Vec<String> {
        b.to_string()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.starts_with("zz"))
            .map(String::from)
            .collect()
    };
    for mode in [
        "default",
        "structural",
        "section",
        "semantic",
        "sentence",
        "page_aware",
        "sliding_window",
    ] {
        let chunks = chunks_rs::formats::docx::chunk_from_bytes(&bytes, mode, 2, 1, 2, 3).unwrap();
        assert!(!chunks.is_empty(), "{mode}: no chunks");
        for c in &chunks {
            let want: Vec<u64> = json["blocks"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| words(b).iter().any(|w| c.content.contains(w.as_str())))
                .map(|b| b["id"].as_u64().unwrap())
                .collect();
            let got: Vec<u64> = c.metadata["blocks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            assert_eq!(got, want, "{mode}: {:?}", c.content);
        }
    }
}

#[test]
fn a_table_under_a_merged_cell_does_not_shift_what_follows() {
    let nested = format!("<w:tbl><w:tr><w:tc>{}</w:tc></w:tr></w:tbl>", p("hidden"));
    let cell = |props: &str, inner: &str| format!("<w:tc><w:tcPr>{props}</w:tcPr>{inner}</w:tc>");
    let table = format!(
        "<w:tbl><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr></w:tbl>",
        cell(r#"<w:vMerge w:val="restart"/>"#, &p("zztop cell")),
        cell("", &p("zzright cell")),
        cell("<w:vMerge/>", &format!("{nested}{}", p(""))),
        cell("", &format!("{nested}{}", p("zzlow cell"))),
    );
    check(&format!(
        "{}{table}{}{}",
        p("zzbefore the table stands a paragraph"),
        p("zzafter the table comes this paragraph"),
        p("zzlast of all is this paragraph")
    ));
}

#[test]
fn spaces_in_mixed_formats_are_no_block() {
    let run = |props: &str| {
        format!(r#"<w:r><w:rPr>{props}</w:rPr><w:t xml:space="preserve"> </w:t></w:r>"#)
    };
    let blank = format!(
        "<w:p>{}{}{}</w:p>",
        run("<w:b/>"),
        run("<w:i/>"),
        run("<w:b/>")
    );
    check(&format!(
        "{}{blank}{}",
        p("zzfirst paragraph has some words"),
        p("zzsecond paragraph has some words")
    ));
}

#[test]
fn lists_and_text_boxes_count_as_one_block() {
    let boxed = format!(
        r#"<w:p><w:r><w:t>zzanchor paragraph of the text box</w:t></w:r><w:r><w:pict><w:textbox><w:txbxContent>{}{}</w:txbxContent></w:textbox></w:pict></w:r></w:p>"#,
        p("zzinside the box one"),
        item("zzinside the box two", "ListBullet"),
    );
    check(
        &[
            item("zzone bullet of the first list", "ListBullet"),
            p(""),
            item("zztwo bullet of the first list", "ListBullet"),
            item("zzthree is a numbered item instead", "ListNumber"),
            r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#.into(),
            item("zzfour is numbered in a new list", "ListNumber"),
            boxed,
            p("zzend of the document is here"),
        ]
        .concat(),
    );
}

/// Short and long blocks mixed: every mode returns every block's text, once,
/// in document order.
#[test]
fn every_mode_returns_every_block_in_order() {
    let caption = item("Fig 9", "Caption");
    let table = format!("<w:tbl><w:tr><w:tc>{}</w:tc></w:tr></w:tbl>", p("qz"));
    let body = [
        item("Service", "Heading1"),
        p("Warning: gas"),
        p("Close the main valve before you start."),
        p("Oil"),
        item("Nut", "ListBullet"),
        p("The second long sentence follows the list item here."),
        caption,
        p("ok"),
        table,
        item("Ends", "Heading2"),
        p("yes"),
    ]
    .concat();
    let want = [
        "Service",
        "Warning: gas",
        "Close the main valve",
        "Oil",
        "Nut",
        "The second long sentence",
        "Fig 9",
        "ok",
        "qz",
        "Ends",
        "yes",
    ];
    let bytes = docx(&body);
    for mode in [
        "default",
        "structural",
        "section",
        "semantic",
        "sentence",
        "page_aware",
        "sliding_window",
    ] {
        use chunks_rs::formats::docx;
        let plain = docx::chunk_from_bytes(&bytes, mode, 3, 0, 2, 3).unwrap();
        let (with_images, _) =
            docx::chunk_with_images_from_bytes(&bytes, mode, 3, 0, 2, 3).unwrap();
        for chunks in [plain, with_images] {
            let all: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
            let all = all.join("\n");
            let mut at = 0;
            for w in want {
                assert_eq!(all.matches(w).count(), 1, "{mode}: {w:?} in {all:?}");
                let i = all.find(w).unwrap();
                assert!(i >= at, "{mode}: {w:?} out of order in {all:?}");
                at = i;
            }
        }
    }
}

fn body_words(s: &str) -> Vec<String> {
    s.replace(['*', '\\', '~'], "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// A block's words in reading order. A cell's text already holds its nested
/// blocks'.
fn block_words(b: &serde_json::Value, out: &mut Vec<String>) {
    let list = |k: &str| b[k].as_array().into_iter().flatten();
    out.extend(body_words(b["text"].as_str().unwrap_or("")));
    list("items").for_each(|i| block_words(i, out));
    for cell in list("rows").flat_map(|r| r["cells"].as_array().into_iter().flatten()) {
        match cell["text"].as_str() {
            Some(t) if !t.is_empty() => out.extend(body_words(t)),
            _ => cell["blocks"]
                .as_array()
                .into_iter()
                .flatten()
                .for_each(|n| block_words(n, out)),
        }
    }
    list("blocks").for_each(|n| block_words(n, out));
}

/// Over every Word fixture: the words of the document's body are all in each
/// mode's chunks, in document order, with and without pictures listed.
#[test]
fn chunks_hold_the_body_words_in_order() {
    use chunks_rs::formats::docx;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../test_files");
    let files: Vec<_> = ["docx", "docx_synthetic", "docm", "dotx", "dotm"]
        .iter()
        .flat_map(|d| std::fs::read_dir(root.join(d)).into_iter().flatten())
        .flatten()
        .map(|e| e.path())
        .collect();
    let mut failures = Vec::new();
    for path in files {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(json) = docx::to_json_from_bytes(&bytes) else {
            continue;
        };
        let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
        let mut want = Vec::new();
        for b in doc["blocks"].as_array().unwrap() {
            block_words(b, &mut want);
        }
        for mode in [
            "default",
            "section",
            "semantic",
            "sentence",
            "page_aware",
            "sliding_window",
        ] {
            let plain = docx::chunk_from_bytes(&bytes, mode, 3, 1, 3, 15);
            let images = docx::chunk_with_images_from_bytes(&bytes, mode, 3, 1, 3, 15);
            for (what, chunks) in [("", plain.ok()), (" with images", images.ok().map(|c| c.0))] {
                let Some(chunks) = chunks else { continue };
                let mut got = chunks
                    .iter()
                    .filter(|c| c.metadata.get("image_name").is_none())
                    .flat_map(|c| body_words(&c.content));
                if let Some(w) = want.iter().find(|w| !got.any(|g| g == **w)) {
                    failures.push(format!(
                        "{} {mode}{what}: {w:?} lost or out of order",
                        path.display()
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Without a saved layout the pages are estimated, and every mode and the
/// structured document give the same numbers.
#[test]
fn a_file_with_no_saved_layout_has_one_page_estimate() {
    // Headings make `default` cut often enough to see several pages.
    let body: String = (0..40)
        .map(|i| {
            if i % 10 == 0 {
                item(&format!("Heading zz{i:02} of this part"), "Heading1")
            } else {
                p(&format!("Paragraph zz{i:02} has words of its own."))
            }
        })
        .collect();
    let bytes = docx(&body);
    use chunks_rs::formats::docx;
    let doc = docx::to_document_from_bytes(&bytes).unwrap();
    let json: serde_json::Value = serde_json::from_str(&doc.to_json()).unwrap();
    assert_eq!(
        json["pagination"],
        serde_json::json!({ "basis": "estimated", "pages": 3, "estimated": true })
    );
    let pages: Vec<u64> = json["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["location"]["page"].as_u64().unwrap())
        .collect();
    assert_eq!((pages[0], pages[14], pages[15], pages[39]), (1, 1, 2, 3));

    for mode in ["default", "page_aware"] {
        let file = docx::chunk_from_bytes(&bytes, mode, 3, 1, 3, 15).unwrap();
        let from_json = docx::chunk_document(&doc, mode, 3, 1, 3, 15).unwrap();
        assert_eq!(file, from_json, "{mode}");
        for c in &file {
            let first = c.metadata["blocks"][0].as_u64().unwrap() as usize;
            assert_eq!(c.metadata["page_number"], pages[first], "{mode}");
            assert_eq!(c.metadata["page_break_type"], "estimated", "{mode}");
        }
        assert_eq!(file.last().unwrap().metadata["page_number"], 3, "{mode}");
    }
    // Another page size renumbers `page_aware`, from either route.
    let file = docx::chunk_from_bytes(&bytes, "page_aware", 3, 1, 3, 10).unwrap();
    assert_eq!(file.len(), 4);
    assert_eq!(file[3].metadata["page_number"], 4);
    assert_eq!(
        file,
        docx::chunk_document(&doc, "page_aware", 3, 1, 3, 10).unwrap()
    );
}
