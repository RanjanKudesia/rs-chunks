//! Many small documents put together from the pieces that have told the file
//! and its JSON apart: `render_markdown(get_json(f)) == get_markdown(f)`, and
//! the same chunks.

use std::io::{Cursor, Write};

use chunks_rs::formats::docx;

const NS: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
    xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
    xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" \
    xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
    xmlns:v=\"urn:schemas-microsoft-com:vml\" \
    xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" \
    xmlns:dgm=\"http://schemas.openxmlformats.org/drawingml/2006/diagram\"";

/// A small fixed generator: the same documents on every run.
/// The state, the notes given out, and whether in a nested table.
struct Rng(u64, usize, bool);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn of<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

const WORDS: &[&str] = &[
    "a",
    "b c",
    " lead",
    "trail ",
    "  ",
    "",
    "\u{a0}",
    "\u{a0}x\u{a0}",
    "#",
    "## x",
    "1.",
    "2) y",
    "- z",
    "+",
    "*",
    "**",
    "_u_",
    "`",
    "```",
    "|",
    "[x]",
    "](",
    "&lt;b&gt;",
    "&amp;",
    "\\",
    "here",
    "i.",
    "---",
    "===",
    "&gt; q",
    "![",
    "[^1]",
    "http://e.com/a_b",
];

const PICTURE: &str = "<w:r><w:drawing><wp:inline><wp:docPr id=\"1\" name=\"o\" descr=\"cat\"/>\
    <a:graphic><a:graphicData/></a:graphic></wp:inline></w:drawing></w:r>";

fn run(rng: &mut Rng) -> String {
    let props = rng.of(&[
        "",
        "",
        "",
        "<w:b/>",
        "<w:i/>",
        "<w:b/><w:i/>",
        "<w:vanish/>",
    ]);
    let body: String = (0..1 + rng.below(2))
        .map(|_| match rng.below(14) {
            0 => "<w:tab/>".into(),
            1 => "<w:br/>".into(),
            2 => "<w:noBreakHyphen/>".into(),
            3 => "<w:cr/>".into(),
            _ => format!("<w:t xml:space=\"preserve\">{}</w:t>", rng.of(WORDS)),
        })
        .collect();
    format!("<w:r><w:rPr>{props}</w:rPr>{body}</w:r>")
}

fn drawing(graphic: &str) -> String {
    format!("<w:r><w:drawing><wp:inline><wp:docPr id=\"2\" name=\"g\"/><a:graphic><a:graphicData>{graphic}</a:graphicData></a:graphic></wp:inline></w:drawing></w:r>")
}

fn inline(rng: &mut Rng) -> String {
    rng.1 += 1;
    let note = rng.1;
    // A nested table's cell holding nothing but notes is the flattening's
    // matter too.
    match rng.below(16) {
        1 | 2 if rng.2 => run(rng),
        0 => {
            let id = rng.of(&["a", "b"]);
            let runs: String = (0..1 + rng.below(3)).map(|_| run(rng)).collect();
            // Two links side by side to one place are one in the JSON: apart.
            format!("<w:hyperlink r:id=\"{id}\">{runs}</w:hyperlink><w:r><w:t>,</w:t></w:r>")
        }
        1 => format!("<w:r><w:footnoteReference w:id=\"{note}\"/></w:r>"),
        2 => format!("<w:r><w:endnoteReference w:id=\"{note}\"/></w:r>"),
        3 => format!(
            "<w:fldSimple w:instr=\"{}\">{}</w:fldSimple>",
            rng.of(&["PAGE", "HYPERLINK &quot;http://f.com&quot;", "REF x"]),
            run(rng)
        ),
        4 if rng.one_in(3) => PICTURE.into(),
        // SmartArt, and a chart with nothing but its title.
        5 if rng.one_in(4) => {
            drawing(rng.of(&["<dgm:relIds r:dm=\"d\"/>", "<c:chart r:id=\"c\"/>"]))
        }
        // A text box holding a table.
        6 if !rng.2 && rng.one_in(3) => {
            rng.2 = true;
            let held = table(rng, 1);
            rng.2 = false;
            format!("<w:r><w:pict><v:shape><v:textbox><w:txbxContent>{held}</w:txbxContent></v:textbox></v:shape></w:pict></w:r>")
        }
        _ => run(rng),
    }
}

fn paragraph(rng: &mut Rng) -> String {
    let mut props = String::new();
    if rng.one_in(12) {
        props += "<w:framePr w:dropCap=\"drop\" w:lines=\"3\"/>";
    }
    match rng.below(13) {
        0 => props += "<w:pStyle w:val=\"Heading1\"/>",
        1 => props += "<w:pStyle w:val=\"Heading2\"/>",
        2 => props += "<w:pStyle w:val=\"Title\"/>",
        3 => props += &format!("<w:outlineLvl w:val=\"{}\"/>", rng.below(4)),
        4 => {
            props += rng.of(&[
                "<w:pStyle w:val=\"ListBullet2\"/>",
                "<w:pStyle w:val=\"ListNumber\"/>",
                "<w:pStyle w:val=\"Code\"/>",
            ])
        }
        // Ids that are not their names, as Word writes in most languages.
        5 => {
            let id = rng.of(&["Off", "a1", "a3", "Char", "Sub", "Kod", "Out"]);
            props += &format!("<w:pStyle w:val=\"{id}\"/>");
        }
        _ => {}
    }
    if rng.one_in(3) {
        props += &format!(
            "<w:numPr><w:ilvl w:val=\"{}\"/><w:numId w:val=\"{}\"/></w:numPr>",
            rng.below(3),
            rng.below(5)
        );
    }
    let content: String = (0..rng.below(4)).map(|_| inline(rng)).collect();
    format!("<w:p><w:pPr>{props}</w:pPr>{content}</w:p>")
}

fn table(rng: &mut Rng, depth: usize) -> String {
    let columns = 1 + rng.below(3);
    let rows: String = (0..1 + rng.below(3))
        .map(|_| {
            // Every row fills the grid, as Word's do.
            let mut col = 0;
            let cells: String = std::iter::from_fn(|| {
                (col < columns).then(|| {
                    let mut props = rng.of(&[
                        "",
                        "",
                        "",
                        "<w:gridSpan w:val=\"2\"/>",
                        "<w:vMerge w:val=\"restart\"/>",
                        "<w:vMerge/>",
                    ]);
                    if props.contains("gridSpan") && col + 2 > columns {
                        props = "";
                    }
                    col += 1 + usize::from(props.contains("gridSpan"));
                    let mut inner: String = (0..rng.below(3)).map(|_| paragraph(rng)).collect();
                    // Not beside text of the cell's own: how the two are
                    // joined is the flattening's matter.
                    if depth < 2 && rng.one_in(8) {
                        let outer = std::mem::replace(&mut rng.2, true);
                        inner = table(rng, depth + 1);
                        rng.2 = outer;
                    }
                    // A note after a text box's table in a cell, with no more
                    // words of the cell's own, has no offset in the JSON that
                    // says so: left out.
                    if inner.contains("txbxContent") {
                        // And the JSON trims a tab or a no-break space at an
                        // end of the cell's own text, mid-cell in the file.
                        inner = inner
                            .replace("noteReference", "noteGone")
                            .replace('\u{a0}', " ")
                            .replace("<w:tab/>", "");
                    }
                    format!("<w:tc><w:tcPr>{props}</w:tcPr>{inner}<w:p/></w:tc>")
                })
            })
            .collect();
            format!("<w:tr>{cells}</w:tr>")
        })
        .collect();
    format!("<w:tbl>{rows}</w:tbl>")
}

fn numbering(rng: &mut Rng) -> String {
    let lists: String = (0..4)
        .map(|list| {
            let levels: String = (0..3)
                .map(|level| {
                    let format = rng.of(&[
                        "decimal",
                        "decimal",
                        "lowerLetter",
                        "upperRoman",
                        "bullet",
                        "none",
                    ]);
                    let text = rng.of(&[
                        "%1.",
                        "%2)",
                        "%1.%2.",
                        "(%3)",
                        "%1-4711.",
                        "%1 (2019)",
                        "Article %1.",
                        "Step",
                        "v",
                        "o",
                        "",
                        "# %1",
                        "*",
                    ]);
                    let start = rng.of(&["0", "1", "1", "9", "27", "1000000000"]);
                    format!("<w:lvl w:ilvl=\"{level}\"><w:start w:val=\"{start}\"/><w:numFmt w:val=\"{format}\"/><w:lvlText w:val=\"{text}\"/></w:lvl>")
                })
                .collect();
            format!("<w:abstractNum w:abstractNumId=\"{list}\">{levels}</w:abstractNum><w:num w:numId=\"{}\"><w:abstractNumId w:val=\"{list}\"/></w:num>", list + 1)
        })
        .collect();
    format!("<w:numbering {NS}>{lists}</w:numbering>")
}

fn document(rng: &mut Rng) -> (String, Vec<u8>) {
    let body: String = (0..1 + rng.below(7))
        .map(|_| match rng.below(6) {
            0 if rng.one_in(20) => {
                // Deeper than any table is read as one.
                let start = paragraph(rng);
                (0..18).fold(start, |held, _| {
                    format!("<w:tbl><w:tr><w:tc>{held}<w:p/></w:tc></w:tr></w:tbl>")
                })
            }
            0 => table(rng, 0),
            _ => paragraph(rng),
        })
        .collect();
    let notes = |tag: &str| {
        let all: String = (1..200)
            .map(|id| format!("<w:{tag} w:id=\"{id}\"><w:p><w:r><w:t>Note {id} *x*.</w:t></w:r></w:p></w:{tag}>"))
            .collect();
        format!("<w:{tag}s {NS}>{all}</w:{tag}s>")
    };
    let styles: String = [
        ("Off", "heading 1 off", ""),
        ("a1", "heading 2", ""),
        ("a3", "List Bullet", ""),
        ("Char", "Heading Char", ""),
        ("Sub", "Titre de section", ""),
        ("Kod", "heading code", ""),
        ("Out", "Plain", "<w:pPr><w:outlineLvl w:val=\"2\"/></w:pPr>"),
        ("Heading1", "Kapitel", ""),
        ("Heading2", "heading 3", ""),
    ]
    .iter()
    .map(|(id, name, props)| {
        format!("<w:style w:type=\"paragraph\" w:styleId=\"{id}\"><w:name w:val=\"{name}\"/>{props}</w:style>")
    })
    .collect();
    let styles = match rng.one_in(2) {
        true => styles,
        false => String::new(),
    };
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink";
    let mut links: String = [("a", "http://e.com/here?q=1"), ("b", "http://e.com/(b)")]
        .iter()
        .map(|(id, to)| {
            format!("<Relationship Id=\"{id}\" Type=\"{rel}\" Target=\"{to}\" TargetMode=\"External\"/>")
        })
        .collect();
    for (id, kind, to) in [
        ("d", "diagramData", "diagrams/data1.xml"),
        ("c", "chart", "charts/chart1.xml"),
    ] {
        links += &format!("<Relationship Id=\"{id}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}\" Target=\"{to}\"/>");
    }
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        (
            "word/document.xml",
            format!("<w:document {NS}><w:body>{body}</w:body></w:document>"),
        ),
        ("word/numbering.xml", numbering(rng)),
        ("word/diagrams/data1.xml", format!("<dgm:dataModel {NS}><dgm:ptLst><dgm:pt modelId=\"1\"><dgm:t><a:p><a:r><a:t>Step *one*</a:t></a:r></a:p></dgm:t></dgm:pt></dgm:ptLst></dgm:dataModel>")),
        ("word/charts/chart1.xml", format!("<c:chartSpace {NS}><c:chart><c:title><c:tx><c:rich><a:p><a:r><a:t>Chart | title</a:t></a:r></a:p></c:rich></c:tx></c:title><c:plotArea/></c:chart></c:chartSpace>")),
        ("word/styles.xml", format!("<w:styles {NS}>{styles}</w:styles>")),
        ("word/footnotes.xml", notes("footnote")),
        ("word/endnotes.xml", notes("endnote")),
        (
            "word/_rels/document.xml.rels",
            format!("<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{links}</Relationships>"),
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    (body, zip.finish().unwrap().into_inner())
}

#[test]
fn the_json_gives_what_the_file_gives() {
    // More by hand: DOCX_DOCS=200000 cargo test --release --test docx_json_generated
    let count = std::env::var("DOCX_DOCS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1500);
    // The shortest failing document of each kind.
    let mut failed = std::collections::BTreeMap::<String, (String, String)>::new();
    let mut note = |kind: &str, body: &str, detail: String| {
        let worst = failed
            .entry(kind.into())
            .or_insert((body.into(), detail.clone()));
        if body.len() < worst.0.len() {
            *worst = (body.into(), detail);
        }
    };
    for seed in 0..count {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (seed as u64 + 1), 0, false);
        let (body, file) = document(&mut rng);
        let md = docx::to_markdown_from_bytes(&file).unwrap();
        let doc = docx::to_document_from_bytes(&file).unwrap();
        let again = chunks_rs::render_markdown(&doc.to_json()).unwrap();
        if again != md {
            note("markdown", &body, format!("{md:?}\n{again:?}"));
        }
        for mode in [
            "default",
            "section",
            "semantic",
            "sentence",
            "page_aware",
            "sliding_window",
            "structural",
        ] {
            let mut direct = docx::chunk_from_bytes(&file, mode, 3, 0, 3, 10).unwrap();
            let mut from = docx::chunk_document(&doc, mode, 3, 0, 3, 10).unwrap();
            // The one thing only the file knows.
            for c in direct.iter_mut().chain(&mut from) {
                c.metadata
                    .as_object_mut()
                    .unwrap()
                    .remove("has_hidden_text");
            }
            if direct != from {
                let at = direct.iter().zip(&from).position(|(a, b)| a != b);
                let at = at.unwrap_or(0);
                note(
                    mode,
                    &body,
                    format!("{:?}\n{:?}", direct.get(at), from.get(at)),
                );
            }
        }
    }
    let report: Vec<String> = failed
        .iter()
        .map(|(kind, (body, detail))| format!("== {kind}\n{body}\n{detail}"))
        .collect();
    assert!(report.is_empty(), "{}", report.join("\n"));
}
