//! No chunk is over 6,000 characters, whatever the file holds, and cutting
//! one loses no text (TECH_DEBT F5).

use std::collections::HashSet;
use std::io::Write;

const LIMIT: usize = 6000;
const WORDS: usize = 4000;

/// `n` distinct words with `sep` after every `every`th, else a space.
fn words(every: usize, sep: &str) -> String {
    (0..WORDS).fold(String::new(), |mut s, i| {
        s.push_str(&format!("w{i:05}"));
        s.push_str(if (i + 1) % every == 0 { sep } else { " " });
        s
    })
}

fn zip(parts: &[(&str, String)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in parts {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

fn docx(body: &str) -> Vec<u8> {
    zip(&[(
        "word/document.xml",
        format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
        ),
    )])
}

fn pptx(paragraphs: &str) -> Vec<u8> {
    zip(&[(
        "ppt/slides/slide1.xml",
        format!(
            r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody>{paragraphs}</p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
        ),
    )])
}

fn xlsx(cell: &str) -> Vec<u8> {
    let rels = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let row = |r: usize, a: &str, b: &str| {
        format!(
            r#"<row r="{r}"><c r="A{r}" t="inlineStr"><is><t>{a}</t></is></c><c r="B{r}" t="inlineStr"><is><t>{b}</t></is></c></row>"#
        )
    };
    zip(&[
        ("[Content_Types].xml", r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/></Types>"#.into()),
        ("xl/workbook.xml", format!(r#"<workbook xmlns="{main}" xmlns:r="{rels}"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#)),
        ("xl/_rels/workbook.xml.rels", format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rels}/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#)),
        ("xl/worksheets/sheet1.xml", format!(r#"<worksheet xmlns="{main}"><sheetData>{}{}{}</sheetData></worksheet>"#, row(1, "id", "text"), row(2, "1", cell), row(3, "2", "short"))),
    ])
}

fn files() -> Vec<(&'static str, &'static str, Vec<u8>)> {
    let line = words(usize::MAX, "");
    let lines = words(8, "\n");
    let rows = words(4, " |\n| ");
    let w = |t: &str| format!("<w:p><w:r><w:t>{t}</w:t></w:r></w:p>");
    let table = |rows: &str| format!("<w:tbl>{rows}</w:tbl>");
    let tr = |t: &str| format!("<w:tr><w:tc>{}</w:tc></w:tr>", w(t));
    let many = |f: &dyn Fn(&str) -> String| lines.lines().map(f).collect::<String>();
    let a = |t: &str| format!("<a:p><a:r><a:t>{t}</a:t></a:r></a:p>");
    let md_table = format!("| head |\n| --- |\n| {rows}end |\n");
    let mut out: Vec<(&str, &str, Vec<u8>)> = vec![
        ("one line", "txt", line.clone().into()),
        ("lines", "txt", lines.clone().into()),
        ("table", "txt", md_table.clone().into()),
        ("paragraphs", "txt", words(30, "\n\n").into()),
        ("one-line code", "md", format!("```\n{line}\n```\n").into()),
        ("code", "md", format!("```\n{lines}\n```\n").into()),
        ("table", "md", md_table.into()),
        (
            "one-row table",
            "md",
            format!("| head |\n| --- |\n| {line} |\n").into(),
        ),
        (
            "huge table header",
            "md",
            format!("| {line} |\n| --- |\n| a |\n| b |\n").into(),
        ),
        ("pre", "html", format!("<pre>{line}</pre>").into()),
        ("pre lines", "html", format!("<pre>{lines}</pre>").into()),
        (
            "table",
            "html",
            format!(
                "<table><tr><th>head</th></tr>{}</table>",
                many(&|t| format!("<tr><td>{t}</td></tr>"))
            )
            .into(),
        ),
        (
            "one cell",
            "html",
            format!("<table><tr><td>{line}</td></tr></table>").into(),
        ),
        ("paragraphs", "html", words(30, "</p><p>").into()),
        (
            "one row",
            "csv",
            format!("id,text\n1,{line}\n2,short\n").into(),
        ),
        (
            "one row",
            "tsv",
            format!("id\ttext\n1\t{line}\n2\tshort\n").into(),
        ),
        ("one string", "json", format!("{{\"a\":\"{line}\"}}").into()),
        ("body", "eml", format!("Subject: s\n\n{line}\n").into()),
        ("one cell", "xlsx", xlsx(&line)),
        ("one paragraph", "docx", docx(&w(&line))),
        ("paragraphs", "docx", docx(&many(&w))),
        ("table", "docx", docx(&table(&many(&tr)))),
        ("one cell", "docx", docx(&table(&tr(&line)))),
        ("one paragraph", "pptx", pptx(&a(&line))),
        ("paragraphs", "pptx", pptx(&many(&a))),
    ];
    let cell = |src: &str| {
        format!(
            r#"{{"nbformat":4,"nbformat_minor":5,"metadata":{{}},"cells":[{{"cell_type":"code","id":"a","metadata":{{}},"outputs":[],"execution_count":1,"source":["{src}"]}}]}}"#
        )
    };
    out.push(("one-line code", "ipynb", cell(&line).into()));
    out
}

const MODES: [&str; 6] = [
    "default",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

#[test]
fn no_chunk_is_over_the_limit_and_no_word_is_lost() {
    let all: Vec<String> = (0..WORDS).map(|i| format!("w{i:05}")).collect();
    let mut wrong = Vec::new();
    for (what, ext, data) in files() {
        let name = format!("f.{ext}");
        let json = chunks_rs::get_json_from_bytes(&data, &name).unwrap();
        for mode in MODES {
            // The usual sizes, and ones that ask for everything in one chunk.
            for (window, sentences, page) in [(3, 3, 15), (100_000, 100_000, 100_000)] {
                let Ok(chunks) = chunks_rs::get_chunks_from_bytes(
                    &data, &name, mode, window, 1, sentences, page,
                ) else {
                    continue; // csv has no semantic mode, and so on
                };
                let at = format!("{ext} {what} {mode} {window}");
                let longest = chunks.iter().map(|c| c.content.chars().count()).max();
                if longest.unwrap_or(0) > LIMIT {
                    wrong.push(format!("{at}: a chunk of {longest:?}"));
                }
                let text: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
                let text = text.join("\n");
                let held: HashSet<&str> =
                    text.split(|c: char| !c.is_ascii_alphanumeric()).collect();
                let lost = all.iter().filter(|w| !held.contains(w.as_str())).count();
                if lost > 0 {
                    wrong.push(format!("{at}: {lost} words lost"));
                }
                if chunks
                    .iter()
                    .any(|c| c.metadata["blocks"].as_array().is_none_or(Vec::is_empty))
                {
                    wrong.push(format!("{at}: a part names no block"));
                }
                let from_json =
                    chunks_rs::chunk_document(&json, mode, window, 1, sentences, page).unwrap();
                if from_json != chunks {
                    wrong.push(format!("{at}: the JSON route differs"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The parts of a cut table row stay in step between the two ways to read it.
#[test]
fn streaming_cuts_a_long_row_as_batch_does() {
    let dir = std::env::temp_dir();
    for (what, ext, data) in files() {
        if !matches!(ext, "csv" | "tsv" | "xlsx") {
            continue;
        }
        let path = dir.join(format!("chunk_size_limit_{}.{ext}", std::process::id()));
        std::fs::write(&path, &data).unwrap();
        let p = path.to_str().unwrap();
        for mode in ["row", "sliding_window", "page_aware"] {
            let (batch, stream): (Vec<_>, Vec<_>) = if ext == "xlsx" {
                use chunks_rs::formats::xlsx;
                (
                    xlsx::chunk(p, mode, 1, 3, 1, true, vec![], true, 2000).unwrap(),
                    xlsx::stream(p, mode, 1, 3, 1, true, vec![], true, 2000)
                        .unwrap()
                        .map(Result::unwrap)
                        .collect(),
                )
            } else {
                use chunks_rs::formats::csv;
                (
                    csv::chunk(p, mode, 1, 3, 1, true, None, "utf-8", true).unwrap(),
                    csv::stream(p, mode, 1, 3, 1, true, None, "utf-8", true)
                        .unwrap()
                        .map(Result::unwrap)
                        .collect(),
                )
            };
            assert_eq!(batch, stream, "{ext} {what} {mode}");
            assert!(batch.len() > 4, "{ext} {mode}");
            for (i, c) in batch.iter().enumerate() {
                assert_eq!(c.metadata["chunk_index"], i, "{ext} {mode}");
            }
        }
        std::fs::remove_file(&path).unwrap();
    }
}
