//! Text outside a recognised block tag must still be extracted.
//!
//! `tag_to_block_type` is a whitelist (p, h1-h6, ul/ol, table, pre, blockquote,
//! …). Everything else used to be dropped: `<div>Hello</div>` produced **zero**
//! chunks, and `<div>a</div><p>b</p>` produced one chunk containing only "b" —
//! a silent partial extraction that still reported success. Modern pages are
//! predominantly div/section/span, so this was a large class of documents
//! returning nothing or a fragment.
//!
//! These tests pin both halves: the text is now gathered, and the structure
//! that already worked is unchanged.

use std::io::Write;

fn html_file(name: &str, body: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(name);
    std::fs::File::create(&p)
        .unwrap()
        .write_all(body.as_bytes())
        .unwrap();
    p
}

fn chunks_of(name: &str, body: &str) -> Vec<chunks_rs::Chunk> {
    let p = html_file(name, body);
    let out = chunks_rs::get_chunks(p.to_str().unwrap(), "default", 3, 1, 3, 15).unwrap();
    let _ = std::fs::remove_file(&p);
    out
}

fn text_of(name: &str, body: &str) -> String {
    chunks_of(name, body)
        .iter()
        .map(|c| c.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn text_in_a_bare_container_is_extracted() {
    for (i, tag) in [
        "div", "section", "article", "main", "span", "header", "footer",
    ]
    .iter()
    .enumerate()
    {
        let body = format!("<html><body><{tag}>The quick brown fox</{tag}></body></html>");
        let got = text_of(&format!("loose_{i}.html"), &body);
        assert!(
            got.contains("The quick brown fox"),
            "<{tag}> lost its text: {got:?}"
        );
    }
}

#[test]
fn nested_containers_do_not_hide_text() {
    let got = text_of(
        "loose_nested.html",
        r#"<html><body><div class="a"><div class="b"><span>Real content here</span></div></div></body></html>"#,
    );
    assert!(got.contains("Real content here"), "got {got:?}");
}

/// The regression the obvious fix would have caused. Making `div` a Paragraph
/// block would swallow the whole subtree, losing the heading inside it.
#[test]
fn a_heading_inside_a_container_stays_a_heading() {
    let cs = chunks_of(
        "loose_heading.html",
        "<html><body><div><h1>Title</h1><p>Body</p></div></body></html>",
    );
    assert!(
        cs.iter()
            .any(|c| c.content_type == "heading" && c.content.contains("Title")),
        "heading was absorbed: {:?}",
        cs.iter()
            .map(|c| (&c.content_type, &c.content))
            .collect::<Vec<_>>()
    );
}

#[test]
fn loose_text_and_real_blocks_keep_document_order() {
    let got = text_of(
        "loose_order.html",
        "<html><body><div>Alpha text</div><p>Beta text</p><div>Gamma text</div></body></html>",
    );
    let a = got.find("Alpha").expect("alpha missing");
    let b = got.find("Beta").expect("beta missing");
    let g = got.find("Gamma").expect("gamma missing");
    assert!(a < b && b < g, "out of order: {got:?}");
}

#[test]
fn adjacent_containers_do_not_weld_words_together() {
    let got = text_of(
        "loose_weld.html",
        "<html><body><div>Alpha</div><div>Beta</div></body></html>",
    );
    assert!(!got.contains("AlphaBeta"), "words welded: {got:?}");
    assert!(got.contains("Alpha") && got.contains("Beta"), "got {got:?}");
}

/// A browser renders `<b>bold</b>face` as one word, so gathering must not
/// insert a separator for inline elements.
#[test]
fn inline_elements_do_not_gain_a_space() {
    let got = text_of(
        "loose_inline.html",
        "<html><body><div><b>bold</b>face</div></body></html>",
    );
    assert!(got.contains("boldface"), "inline split apart: {got:?}");
}

#[test]
fn script_and_style_bodies_never_become_text() {
    let got = text_of(
        "loose_script.html",
        "<html><body><div>Keep this</div>\
         <script>var secret = 1; if (a<b) {}</script>\
         <style>.a{color:red}</style></body></html>",
    );
    assert!(got.contains("Keep this"), "got {got:?}");
    assert!(!got.contains("secret"), "script body leaked: {got:?}");
    assert!(!got.contains("color:red"), "style body leaked: {got:?}");
}

/// `<Style>` with a capital S, guarded by the `/*<![CDATA[*/` wrapper real
/// stylesheets use. `find_matching_tag_end` used to abandon its search on the
/// first `<` it could not parse as a tag, so the element was never skipped and
/// its CSS was read as prose. `tika_testEPUB.epub` ships exactly this.
#[test]
fn a_style_element_containing_angle_brackets_is_still_skipped() {
    let got = text_of(
        "loose_cdata.html",
        "<html><head><Style>/*<![CDATA[*/ p {text-align: right} /*]]>*/ nothing to see here</Style>\
         <script>nor here</script></head>\
         <body><div>Real body text</div></body></html>",
    );
    assert!(got.contains("Real body text"), "got {got:?}");
    assert!(
        !got.contains("nothing to see here"),
        "style body leaked: {got:?}"
    );
    assert!(!got.contains("nor here"), "script body leaked: {got:?}");
    assert!(!got.contains("text-align"), "css leaked: {got:?}");
}

/// Declarations are not elements. Once loose text was gathered, their bodies
/// would otherwise be read as prose — `?xml version="1.0" ...` really did
/// surface as a chunk.
#[test]
fn declarations_and_comments_are_not_emitted_as_text() {
    let got = text_of(
        "loose_decl.html",
        "<?xml version=\"1.0\" encoding=\"utf-8\" ?>\
         <!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.1//EN\" \"http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd\">\
         <html><body><!-- a comment with <div>markup</div> inside --><div>Only this</div></body></html>",
    );
    assert!(got.contains("Only this"), "got {got:?}");
    assert!(
        !got.contains("xml version"),
        "xml declaration leaked: {got:?}"
    );
    assert!(!got.contains("DOCTYPE"), "doctype leaked: {got:?}");
    assert!(!got.contains("a comment"), "comment leaked: {got:?}");
}

#[test]
fn lists_and_tables_are_unaffected() {
    let cs = chunks_of(
        "loose_struct.html",
        "<html><body><ul><li>one</li><li>two</li></ul>\
         <table><tr><td>a</td><td>b</td></tr></table></body></html>",
    );
    assert!(
        cs.iter().any(|c| c.content_type == "bullet_list"),
        "list lost"
    );
    assert!(cs.iter().any(|c| c.content_type == "table"), "table lost");
}

#[test]
fn an_empty_container_still_yields_nothing() {
    let cs = chunks_of(
        "loose_empty.html",
        "<html><body><div>   </div><div></div></body></html>",
    );
    assert!(cs.is_empty(), "whitespace produced chunks: {cs:?}");
}

#[test]
fn images_are_placed_in_the_structured_document_only() {
    use chunks_rs::document::Block;
    let body = r##"<p>Before <img src="a/x.png?v=1" alt="An &amp; B"> after</p>
        <ul><li>one <a href="#"><img src=y.gif></a></li></ul>
        <figure><img src="data:image/png;base64,AAAA"><figcaption>Cap</figcaption></figure>
        <table><tr><td><img src="icon.png"></td><td>v <img src="in.png"></td></tr></table>
        <div><img src="only.jpg"></div>"##;
    let p = html_file("images_in_json.html", body);
    let path = p.to_str().unwrap();
    let doc = chunks_rs::get_json(path).unwrap();
    let doc = chunks_rs::document::Document::from_json(&doc).unwrap();
    let md = chunks_rs::get_markdown(path).unwrap();
    let _ = std::fs::remove_file(&p);
    assert!(!md.contains("png") && !doc.to_json().contains("base64"));

    let tag = |b: &Block| match b {
        Block::Image { alt, name, .. } => format!(
            "img {} {}",
            name.as_deref().unwrap_or("-"),
            alt.as_deref().unwrap_or("-")
        ),
        Block::Paragraph { text, .. } => text.clone(),
        Block::List { .. } => "list".into(),
        Block::Table { rows, .. } => rows[0]
            .cells
            .iter()
            .map(|c| format!("[{} {}]", c.text, c.blocks.len()))
            .collect(),
        _ => "?".into(),
    };
    assert_eq!(
        doc.blocks.iter().map(tag).collect::<Vec<_>>(),
        [
            "Before after",
            "img x.png An & B",
            "list",
            "img y.gif -",
            "img - -",
            "Cap",
            // The image-only column holds no text, so it is not a column.
            "img icon.png -",
            "[v 1]",
            "img only.jpg -",
        ]
    );
    let ids: Vec<usize> = doc.blocks.iter().map(|b| b.common().id).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
}

#[test]
fn a_nested_list_keeps_its_levels() {
    use chunks_rs::document::Block;
    let body = "<ol><li>a<ul><li>b<ul><li>c</li></ul></li></ul> tail</li><li>d</li></ol>";
    let p = html_file("nested_list.html", body);
    let path = p.to_str().unwrap();
    let doc = chunks_rs::get_json(path).unwrap();
    let doc = chunks_rs::document::Document::from_json(&doc).unwrap();
    let md = chunks_rs::get_markdown(path).unwrap();
    let chunks = chunks_rs::get_chunks(path, "default", 3, 1, 3, 15).unwrap();
    let again = chunks_rs::document::Document::from_json(&doc.to_json()).unwrap();
    let _ = std::fs::remove_file(&p);
    let Block::List { items, .. } = &doc.blocks[0] else {
        panic!("{:?}", doc.blocks);
    };
    let got: Vec<(u32, &str)> = items.iter().map(|i| (i.level, i.text.as_str())).collect();
    assert_eq!(got, [(0, "a"), (1, "b"), (2, "c"), (0, "tail"), (0, "d")]);
    assert_eq!(md, "1. a\n   - b\n     - c\n\n   tail\n2. d");
    assert_eq!(chunks[0].content, "1. a\n  b\n    c\ntail\n2. d");
    assert_eq!(chunks_rs::formats::html::markdown_from_document(&again), md);
}

const PAGE: &str = r#"<body><header>Acme Widgets</header>
<div role="navigation"><div>Home</div> Products</div>
<main><article><header>By Ann</header><h1>Widgets</h1>
<p>Widgets are small and they are useful.</p></article></main>
<aside>Related: gadgets</aside>
<footer>Copyright Acme<nav>Privacy</nav></footer></body>"#;

/// Menus, headers and footers are labelled, never dropped, and share no chunk
/// with the content.
#[test]
fn page_chrome_is_labelled_and_kept_apart() {
    let p = html_file("chrome_regions.html", PAGE);
    let p = p.to_str().unwrap();
    for mode in [
        "default",
        "section",
        "semantic",
        "sentence",
        "page_aware",
        "sliding_window",
    ] {
        let chunks = chunks_rs::get_chunks(p, mode, 5, 1, 9, 15).unwrap();
        let text = |outside: bool| {
            chunks
                .iter()
                .filter(|c| c.metadata.get("regions").is_some() == outside)
                .map(|c| c.content.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let (content, chrome) = (text(false), text(true));
        for word in ["By Ann", "Widgets are small"] {
            assert!(
                content.contains(word) && !chrome.contains(word),
                "{mode}: {word}"
            );
        }
        for word in [
            "Acme Widgets",
            "Home",
            "Products",
            "gadgets",
            "Copyright",
            "Privacy",
        ] {
            assert!(
                chrome.contains(word) && !content.contains(word),
                "{mode}: {word}"
            );
        }
        let doc = chunks_rs::get_json(p).unwrap();
        let from_doc = chunks_rs::chunk_document(&doc, mode, 5, 1, 9, 15).unwrap();
        assert_eq!(
            serde_json::to_string(&from_doc).unwrap(),
            serde_json::to_string(&chunks).unwrap()
        );
    }
    let doc: serde_json::Value = serde_json::from_str(&chunks_rs::get_json(p).unwrap()).unwrap();
    let got: Vec<_> = doc["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (b["text"].as_str().unwrap(), b["region"].as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("Acme Widgets", Some("header")),
            ("Home\nProducts", Some("navigation")),
            ("By Ann", None),
            ("Widgets", None),
            ("Widgets are small and they are useful.", None),
            ("Related: gadgets", Some("sidebar")),
            ("Copyright Acme", Some("footer")),
            ("Privacy", Some("navigation")),
        ]
    );
}

/// A `<nav>` nobody closed does not turn the page's content into a menu.
#[test]
fn an_unclosed_nav_does_not_swallow_the_content() {
    let p = html_file(
        "chrome_unclosed.html",
        "<div><nav>Home</div><main><p>The content.</p></main>",
    );
    let doc: serde_json::Value =
        serde_json::from_str(&chunks_rs::get_json(p.to_str().unwrap()).unwrap()).unwrap();
    assert_eq!(doc["blocks"][0]["region"], "navigation");
    assert_eq!(doc["blocks"][1]["text"], "The content.");
    assert!(doc["blocks"][1].get("region").is_none(), "{doc}");
}

#[test]
fn semantic_mode_keeps_short_blocks() {
    let p = html_file(
        "short_semantic.html",
        "<p>Oil</p><ul><li>Nut</li></ul><p>ok</p>",
    );
    let out = chunks_rs::get_chunks(p.to_str().unwrap(), "semantic", 3, 1, 3, 15).unwrap();
    let _ = std::fs::remove_file(&p);
    let all: Vec<&str> = out.iter().map(|c| c.content.as_str()).collect();
    let all = all.join("\n");
    for w in ["Oil", "Nut", "ok"] {
        assert!(all.contains(w), "{w:?} missing from {all:?}");
    }
}

fn markdown_of(name: &str, body: &str) -> String {
    let p = html_file(name, body);
    let out = chunks_rs::get_markdown(p.to_str().unwrap()).unwrap();
    let _ = std::fs::remove_file(&p);
    out
}

#[test]
fn a_comment_opener_in_a_script_and_a_self_closing_element_end_where_they_are() {
    for (i, head) in [
        "<style><!-- p {}</style>",
        "<script>var a = '<!--';</script>",
        "<svg/>",
        "<script src=\"a.js\"/>",
        "<noscript/>",
    ]
    .iter()
    .enumerate()
    {
        let got = markdown_of(&format!("swallow_{i}.html"), &format!("{head}<p>kept</p>"));
        assert_eq!(got, "kept", "{head}");
    }
    assert_eq!(
        markdown_of("swallow_p.html", "<p>a <script><!--</script>b</p>"),
        "a b"
    );
}

#[test]
fn text_in_a_table_outside_its_cells_comes_before_the_table() {
    let body = "<p>one</p><table><caption>The <b>caption</b></caption>stray\
        <tr><td>a</td></tr>between<tr>in row<td>b<table><caption>inner</caption>\
        loose<tr><td>c</td></tr></table></td></tr></table><p>two</p>";
    assert_eq!(
        markdown_of("table_strays.html", body),
        "one\n\nstray\nbetween\nin row\n\nThe caption\n\n\
         | a |\n| --- |\n| b loose inner c |\n\ntwo"
    );
    assert_eq!(
        markdown_of("table_no_rows.html", "<table><td>x</td><td>y</td></table>"),
        "x\ny"
    );
}

#[test]
fn pre_keeps_its_blank_lines() {
    let got = markdown_of(
        "pre_blank.html",
        "<pre>\n    a\n\n\n    b\n</pre><pre><div>c</div><div>d</div></pre>",
    );
    assert_eq!(got, "```\n    a\n\n\n    b\n```\n\n```\nc\nd\n```");
}

#[test]
fn named_references_of_html4_decode_once() {
    let got = markdown_of(
        "entities.html",
        "<p>&eacute;&Alpha;&thetasym;&hearts; caf&eacute &copy2010 &amp;eacute; &ampx &alpha x &nosuch;</p>",
    );
    assert_eq!(got, "éΑϑ♥ café ©2010 &eacute; &x &alpha x &nosuch;");
}

#[test]
fn marks_that_are_a_definition_or_code_are_text() {
    let text = text_of(
        "loose_marks.html",
        "<dl><dt>times</dt><dd>*</dd></dl><h2>a</h2><p><code>**</code></p>\
         <h2>b</h2><div><code>==</code></div><h2>c</h2><p>-----</p>",
    );
    for kept in ["*", "**", "=="] {
        assert!(text.lines().any(|l| l == kept), "{kept:?} in {text:?}");
    }
    // A drawn line on its own still goes.
    assert!(!text.contains("-----"), "{text:?}");
}

#[test]
fn inline_svg_gives_its_text_and_noscript_nothing() {
    let text = text_of(
        "loose_svg.html",
        "<p>Before <svg><title>icon</title><style>.a{}</style><desc>d</desc>\
         <defs><text>hidden</text></defs><text>La<tspan>bel</tspan></text></svg> after\
         <noscript>enable scripts</noscript></p>\
         <noscript><p>no scripts</p></noscript>",
    );
    assert_eq!(text, "Before Label after");
    // With no other text, what `<noscript>` says is the page.
    let only = "<body><noscript><p>Please read.</p></noscript></body>";
    assert_eq!(text_of("loose_noscript.html", only), "Please read.");
}

#[test]
fn an_image_in_a_comment_is_not_collected() {
    let page = br#"<p>a</p><!-- <img src="data:image/png;base64,iVBORw0KGgo="> -->"#;
    let (_, images) =
        chunks_rs::get_chunks_with_images_from_bytes(page, "a.html", "default", 3, 1, 3, 15)
            .unwrap();
    assert!(images.is_empty());
}

#[test]
fn a_long_paragraph_keeps_no_blank_line_in_sentence_chunks() {
    let body: String = (0..40)
        .map(|i| format!("Sentence number {i} is long enough to matter a bit, more or less so. "))
        .collect();
    let p = html_file("loose_long.html", &format!("<p>{body}</p>"));
    let path = p.to_str().unwrap();
    for c in chunks_rs::get_chunks(path, "sentence", 3, 1, 3, 15).unwrap() {
        assert!(!c.content.contains('\n'), "{:?}", c.content);
    }
    // Nor does the markdown, which keeps the paragraph whole.
    assert_eq!(chunks_rs::get_markdown(path).unwrap(), body.trim());
}

#[test]
fn an_svg_that_is_never_closed_does_not_take_the_page_with_it() {
    let page = "<p>Before</p><svg><path d='M0'><p>After</p>";
    assert_eq!(text_of("loose_open_svg.html", page), "Before\nAfter");
    let page = format!("<p>Text</p>{}", "<svg><noscript>".repeat(100_000));
    let started = std::time::Instant::now();
    assert_eq!(text_of("loose_open_svgs.html", &page), "Text");
    let page = format!(
        "<p>Text</p><svg>{}</svg>",
        "<defs><title>a</title></defs>".repeat(100_000)
    );
    assert_eq!(text_of("loose_many_defs.html", &page), "Text");
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}
