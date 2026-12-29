/// Shared types, HTML parser, and helpers for all HTML chunking strategies.
///
/// Key feature vs plain-text formats: heading levels (1-6) are explicit in
/// the HTML tag name (h1-h6), so `heading_level` is stored on every block
/// without any heuristic detection.
use serde_json::{json, Value};
use std::borrow::Cow;

// Re-export shared utilities so strategy files can import from super::common.
pub use crate::shared::{
    has_keyword_overlap, split_at_sentences, split_sentences, tokenize_keywords,
};

pub const MAX_CHUNK_CHARS: usize = 1200;
pub const MIN_CHUNK_CHARS: usize = 350;

// ── Content types ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentType {
    PlainParagraph,
    HeadingSection,
    BulletNumberedList,
    Table,
    CodeBlock,
    LongSingleParagraph,
    ShortDisconnectedParagraph,
    Semantic,
    Section,
    SlidingWindow,
    Sentence,
    PageAware,
}

impl ContentType {
    pub fn as_str(self) -> &'static str {
        match self {
            ContentType::PlainParagraph => "plain_paragraph",
            ContentType::HeadingSection => "heading",
            ContentType::BulletNumberedList => "bullet_list",
            ContentType::Table => "table",
            ContentType::CodeBlock => "code_block",
            ContentType::LongSingleParagraph => "long_single_paragraph",
            ContentType::ShortDisconnectedParagraph => "short_disconnected_paragraph",
            ContentType::Semantic => "semantic",
            ContentType::Section => "section",
            ContentType::SlidingWindow => "sliding_window",
            ContentType::Sentence => "sentence",
            ContentType::PageAware => "page_aware",
        }
    }
}

// ── Block model ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlBlockType {
    Heading,
    Paragraph,
    Code,
    Table,
    List,
    /// Only the structured document reads these; chunks and markdown do not.
    Image,
}

/// An `<img>`: what the structured document records of it.
#[derive(Debug, Clone, Default)]
pub struct HtmlImage {
    pub alt: Option<String>,
    /// The file name of its `src`; none for a `data:` URI.
    pub name: Option<String>,
    /// The path the name was taken from; EPUB finds the packaged image by it.
    pub src: Option<String>,
    /// In a table block: the (row, cell) of the content that holds it.
    pub cell: Option<(usize, usize)>,
}

#[derive(Debug, Clone)]
pub struct HtmlBlock {
    pub block_type: HtmlBlockType,
    pub content: String,
    /// 1-6 for heading blocks, 0 for everything else.
    pub heading_level: u8,
    /// `true` when the list came from `<ol>`, `false` for `<ul>`.
    /// Always `false` for non-List blocks.
    pub is_ordered: bool,
    /// A list's numbers as a browser shows them, one for each line of
    /// `content`. Empty for other blocks.
    pub markers: Vec<Option<String>>,
    /// The structured document's id of this block (set by `blocks_of`, and
    /// by `lower` to the document's own): what a chunk's `blocks` lists.
    pub id: usize,
    /// An image block's one image, or the images in a table's cells.
    pub images: Vec<HtmlImage>,
    /// Set when the block is in the page's header, navigation, footer or a
    /// sidebar rather than its content: one of [`REGIONS`].
    pub region: Option<&'static str>,
}

/// The parts of a page that are not its content.
pub const REGIONS: [&str; 4] = ["footer", "header", "navigation", "sidebar"];

/// Deepest nesting followed for regions.
const MAX_OPEN: usize = 512;

/// An element still open, as far as regions are concerned.
struct Open {
    name: String,
    /// The region of what is inside it, its own or an ancestor's.
    region: Option<&'static str>,
    /// Whether a `<header>` / `<footer>` inside it is its own, not the page's.
    sectioning: bool,
}

/// The region the start tag `raw` of element `name` opens (its ARIA role, else
/// the element per the HTML standard), and whether it sections the page.
fn region_of(raw: &str, name: &str, inside: &[Open]) -> (Option<&'static str>, bool) {
    let role = raw
        .as_bytes()
        .windows(4)
        .any(|w| w.eq_ignore_ascii_case(b"role"))
        .then(|| super::json::attr(raw, 0, &raw.to_ascii_lowercase(), "role"))
        .flatten()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let role = role.split_whitespace().next().unwrap_or("");
    let region = match role {
        "banner" => Some("header"),
        "navigation" => Some("navigation"),
        "contentinfo" => Some("footer"),
        "complementary" => Some("sidebar"),
        _ => match name {
            "nav" => Some("navigation"),
            "aside" => Some("sidebar"),
            "header" | "footer" if !inside.iter().any(|o| o.sectioning) => {
                Some(if name == "header" { "header" } else { "footer" })
            }
            _ => None,
        },
    };
    let sectioning = matches!(name, "article" | "section" | "main" | "aside" | "nav")
        || matches!(
            role,
            "article" | "region" | "main" | "navigation" | "complementary"
        );
    (region, sectioning)
}

fn image_block(image: HtmlImage) -> HtmlBlock {
    HtmlBlock {
        block_type: HtmlBlockType::Image,
        content: String::new(),
        heading_level: 0,
        is_ordered: false,
        markers: Vec::new(),
        id: 0,
        images: vec![image],
        region: None,
    }
}

fn image_of(tag: &str) -> HtmlImage {
    let lower = tag.to_ascii_lowercase();
    let lower = &lower[..lower.len() - 1];
    let value = |name| super::json::attr(tag, 0, lower, name).map(|v| decode_html_entities(&v));
    let src = value("src").and_then(|src| {
        let src = src.trim();
        if src
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
        {
            return None;
        }
        Some(src.split(['?', '#']).next()?.to_string())
    });
    HtmlImage {
        alt: value("alt")
            .map(|v| collapse_whitespace(&v))
            .filter(|v| !v.is_empty()),
        name: src.as_deref().and_then(|path| {
            let name = path.rsplit(['/', '\\']).next()?;
            (!name.is_empty()).then(|| name.to_string())
        }),
        src,
        cell: None,
    }
}

/// The `<img>`s of a piece of markup, each with whether text comes before it.
fn images_in(html: &str) -> Vec<(HtmlImage, bool)> {
    let mut out = Vec::new();
    // Most blocks hold none, and need no reading.
    let img = |w: &[u8]| w[0] == b'<' && w.eq_ignore_ascii_case(b"<img");
    if !html.as_bytes().windows(4).any(img) {
        return out;
    }
    let mut seen_text = false;
    let mut i = 0usize;
    while i < html.len() {
        if html.as_bytes()[i] != b'<' {
            let end = html[i..].find('<').map_or(html.len(), |k| i + k);
            seen_text = seen_text || !decode_html_entities(&html[i..end]).trim().is_empty();
            i = end;
            continue;
        }
        if let Some(after) = skip_non_element_markup(html, i) {
            i = after;
            continue;
        }
        let Some(tag) = parse_tag_at(html, i) else {
            seen_text = true;
            i += 1;
            continue;
        };
        if !tag.is_closing && tag.name == "img" {
            out.push((image_of(&html[i..tag.end]), seen_text));
        }
        i = if !tag.is_closing && is_ignored_container(&tag.name) {
            ignored_end(html, &tag)
        } else {
            tag.end
        };
    }
    out
}

// ── Chunk output ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ChunkRecordInput {
    pub content_type: ContentType,
    pub content: String,
    pub metadata: Value,
    /// Ids (`HtmlBlock::id`) of the blocks whose text is in the chunk.
    pub blocks: Vec<usize>,
}

// ── Heading helpers ───────────────────────────────────────────────────────────

fn heading_level_from_tag(tag: &str) -> u8 {
    match tag {
        "h1" => 1,
        "h2" => 2,
        "h3" => 3,
        "h4" => 4,
        "h5" => 5,
        "h6" => 6,
        _ => 0,
    }
}

pub fn update_heading_stack(stack: &mut Vec<(u8, String)>, level: u8, text: String) {
    stack.retain(|(l, _)| *l < level);
    stack.push((level, text));
}

pub fn current_section_heading(stack: &[(u8, String)]) -> Option<String> {
    stack.last().map(|(_, t)| t.clone())
}

pub fn current_section_level(stack: &[(u8, String)]) -> u8 {
    stack.last().map(|(l, _)| *l).unwrap_or(0)
}

pub fn heading_path_strings(stack: &[(u8, String)]) -> Vec<String> {
    stack.iter().map(|(_, t)| t.clone()).collect()
}

// ── Prose helpers ─────────────────────────────────────────────────────────────

pub fn classify_prose(text: &str) -> ContentType {
    if text.len() > 900 {
        ContentType::LongSingleParagraph
    } else if text.len() < 90 {
        ContentType::ShortDisconnectedParagraph
    } else {
        ContentType::PlainParagraph
    }
}

pub fn html_metadata(section_heading: Option<String>) -> Value {
    json!({
        "section_heading":    section_heading,
        "heading_path":       serde_json::Value::Null,
        "footnotes_captions": [],
        "page_number":        serde_json::Value::Null,
        "document_metadata":  { "source_type": "html" }
    })
}

pub fn html_metadata_with_path(
    section_heading: Option<String>,
    heading_path: Vec<String>,
    section_level: u8,
) -> Value {
    json!({
        "section_heading":    section_heading,
        "heading_path":       heading_path,
        "section_level":      section_level,
        "footnotes_captions": [],
        "page_number":        serde_json::Value::Null,
        "document_metadata":  { "source_type": "html" }
    })
}

// split_sentences, split_at_sentences — re-exported from crate::shared above.

// tokenize_keywords, has_keyword_overlap — re-exported from crate::shared above.

// ── Tag parser ────────────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct ParsedTag<'a> {
    /// Lower case; borrowed where the page has it so, as most do.
    pub name: Cow<'a, str>,
    pub is_closing: bool,
    pub is_self_closing: bool,
    pub end: usize,
}

pub fn parse_tag_at(s: &str, start: usize) -> Option<ParsedTag<'_>> {
    let bytes = s.as_bytes();
    if start >= bytes.len() || bytes[start] != b'<' {
        return None;
    }
    let mut i = start + 1;
    let is_closing = bytes.get(i) == Some(&b'/');
    if is_closing {
        i += 1;
    }
    // A name starts at once, with a letter: `3 < 4` and `<3` are text.
    if !bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let name_start = i;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
        i += 1;
    }
    let written = &s[name_start..i];
    let name = if written.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(written.to_ascii_lowercase())
    } else {
        Cow::Borrowed(written)
    };
    // A quoted value may hold a `>`: `<a title="a > b">`.
    let mut after_equals = false;
    while i < bytes.len() && bytes[i] != b'>' {
        let c = bytes[i];
        if after_equals && matches!(c, b'"' | b'\'') {
            if let Some(len) = bytes[i + 1..].iter().position(|b| *b == c) {
                i += len + 1;
            }
        }
        after_equals = c == b'=' || after_equals && c.is_ascii_whitespace();
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let mut is_self_closing = i > start + 1 && bytes[i - 1] == b'/';
    if is_void_tag(&name) {
        is_self_closing = true;
    }
    Some(ParsedTag {
        name,
        is_closing,
        is_self_closing,
        end: i + 1,
    })
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Elements whose content is raw text, not markup.
///
/// A browser never parses tags inside these — it scans for the literal closing
/// tag. That distinction is load-bearing: `<script>if (a<b) {}</script>` has a
/// `<b` in it that *parses* as a tag whose `>` scan runs into `</script>`,
/// eating the real close. Tag-based matching then fails and the script body is
/// read as prose.
fn is_rawtext_element(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "textarea" | "title" | "xmp")
}

/// Find the end of a raw-text element by literal, case-insensitive search for
/// its closing tag — the way a browser tokenises these.
fn find_rawtext_end(s: &str, from: usize, tag: &str) -> Option<usize> {
    let hay = s.get(from..)?.as_bytes();
    let needle = format!("</{tag}");
    let n = needle.as_bytes();
    let mut i = 0usize;
    while i + n.len() <= hay.len() {
        if hay[i..i + n.len()].eq_ignore_ascii_case(n) {
            // Consume through the '>' that closes it.
            let mut j = from + i + n.len();
            while j < s.len() && s.as_bytes()[j] != b'>' {
                j += 1;
            }
            return Some((j + 1).min(s.len()));
        }
        i += 1;
    }
    None
}

pub fn find_matching_tag_end(s: &str, from: usize, tag: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut i = from;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // Comments and declarations can contain anything, including a `</div>`
        // that is not a real close. Step over them whole.
        if let Some(after) = skip_non_element_markup(s, i) {
            i = after;
            continue;
        }
        // A `<` that starts no tag is ordinary text — CSS `a < b`, JS `i<n`, or
        // the `/*<![CDATA[*/` guard real stylesheets use. This used to be
        // `parse_tag_at(s, i)?`, so ONE such character abandoned the whole
        // search and the caller fell back to `tag.end` — skipping only the
        // opening tag and leaving the element's body to be read as prose.
        // `tika_testEPUB.epub` has exactly that: a `<Style>` whose CDATA guard
        // leaked its CSS, plus the words "nothing to see here" placed there by
        // Tika to catch this.
        let Some(parsed) = parse_tag_at(s, i) else {
            i += 1;
            continue;
        };
        if parsed.name == tag {
            if parsed.is_closing {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(parsed.end);
                }
            } else if !parsed.is_self_closing {
                depth += 1;
            }
        }
        i = parsed.end;
    }
    None
}

// ── Optional end tags ─────────────────────────────────────────────────────────

/// Elements that never have an end tag, so they must not be pushed on the
/// open-element stack while looking for a block's implicit end.
fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// True when a start tag `next` implicitly closes a still-open `open` element.
///
/// HTML has always allowed these end tags to be omitted, and HTML4 pages —
/// which is most hand-authored legacy markup — leave them out routinely.
/// The list follows the "optional tags" section of the HTML spec.
fn implicitly_closed_by(open: &str, next: &str) -> bool {
    match open {
        "p" => matches!(
            next,
            "address"
                | "article"
                | "aside"
                | "blockquote"
                | "details"
                | "div"
                | "dl"
                | "fieldset"
                | "figcaption"
                | "figure"
                | "footer"
                | "form"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "header"
                | "hgroup"
                | "hr"
                | "main"
                | "menu"
                | "nav"
                | "ol"
                | "p"
                | "pre"
                | "section"
                | "table"
                | "ul"
        ),
        "li" => next == "li",
        "dt" | "dd" => matches!(next, "dt" | "dd"),
        "option" => matches!(next, "option" | "optgroup"),
        "tr" => next == "tr",
        "td" | "th" => matches!(next, "td" | "th" | "tr"),
        "thead" | "tbody" => matches!(next, "tbody" | "tfoot"),
        _ => false,
    }
}

/// Find where a block ends, tolerating an omitted end tag.
///
/// Returns `(end_exclusive, had_explicit_close)`. `end_exclusive` is just past
/// `</tag>` when there is one, and otherwise the offset of the markup that
/// implicitly closed it — so the caller can resume there without skipping it.
///
/// The scan keeps a stack of elements opened since `from`. A closing tag that
/// matches nothing on that stack must belong to an ancestor (`</div>`,
/// `</body>`), which ends the block; a closing tag that does match is ordinary
/// nested markup and is consumed. That distinction is what keeps `</a>` inside
/// `<p>Hello <a>link</a> world` from truncating the paragraph at "Hello".
pub fn find_block_end(s: &str, from: usize, tag: &str) -> (usize, bool) {
    if let Some(end) = find_matching_tag_end(s, from, tag) {
        return (end, true);
    }
    let bytes = s.as_bytes();
    let mut stack: Vec<String> = Vec::new();
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let Some(parsed) = parse_tag_at(s, i) else {
            i += 1;
            continue;
        };
        if parsed.is_closing {
            match stack.iter().rposition(|t| t == &parsed.name) {
                Some(pos) => stack.truncate(pos),
                // Unmatched close: it belongs to an ancestor, so we are past
                // the end of this block.
                None => return (i, false),
            }
        } else if stack.is_empty() && implicitly_closed_by(tag, &parsed.name) {
            return (i, false);
        } else if !parsed.is_self_closing && !is_void_element(&parsed.name) {
            stack.push(parsed.name.to_string());
        }
        i = parsed.end;
    }
    (s.len(), false)
}

/// Where an ignored element ends. `<svg/>`, or XHTML's `<script/>`, is the whole
/// element: there is no end tag to look for.
fn ignored_end(html: &str, tag: &ParsedTag) -> usize {
    if tag.is_self_closing {
        return tag.end;
    }
    if is_rawtext_element(&tag.name) {
        find_rawtext_end(html, tag.end, &tag.name)
    } else {
        find_matching_tag_end(html, tag.end, &tag.name)
    }
    .unwrap_or(html.len())
}

pub fn is_ignored_container(tag: &str) -> bool {
    matches!(
        tag,
        "script" | "style" | "noscript" | "head" | "svg" | "canvas"
    )
}

/// Tags that imply a line break when text around them is gathered loose.
///
/// Only used for separating loose text (see `parse_html_blocks`). Without it,
/// `<div>A</div><div>B</div>` gathers as `AB` — two words welded together.
/// Inline tags are deliberately absent so `<b>bold</b>face` stays one word, as
/// a browser renders it.
fn breaks_line_when_loose(tag: &str) -> bool {
    matches!(
        tag,
        "div"
            | "section"
            | "article"
            | "main"
            | "header"
            | "footer"
            | "form"
            | "fieldset"
            | "figure"
            | "details"
            | "dialog"
            | "dl"
            | "li"
            | "tr"
            | "td"
            | "th"
            | "caption"
            | "br"
            | "hr"
            | "center"
            | "body"
    )
}

/// Skip markup that is not an element, returning the offset just past it.
///
/// Handles `<!-- comments -->`, `<![CDATA[ ... ]]>`, `<!DOCTYPE ...>` and
/// processing instructions / XML declarations `<? ... ?>`. Returns `None` when
/// `at` is not one of these, so the caller can try to parse an element.
///
/// An unterminated construct consumes the rest of the input, which is what a
/// browser does and is what keeps a truncated document from emitting its own
/// markup as text.
fn skip_non_element_markup(html: &str, at: usize) -> Option<usize> {
    let rest = html.get(at..)?;
    // An opening tag, as most are.
    if rest.as_bytes().get(1)?.is_ascii_alphabetic() {
        return None;
    }
    if let Some(body) = rest.strip_prefix("<!--") {
        return Some(match body.find("-->") {
            Some(k) => at + 4 + k + 3,
            None => html.len(),
        });
    }
    if let Some(body) = rest.strip_prefix("<![CDATA[") {
        return Some(match body.find("]]>") {
            Some(k) => at + 9 + k + 3,
            None => html.len(),
        });
    }
    if let Some(body) = rest.strip_prefix("<?") {
        // `?>` is the proper terminator; fall back to `>` for sloppy authors.
        return Some(match body.find("?>") {
            Some(k) => at + 2 + k + 2,
            None => match body.find('>') {
                Some(k) => at + 2 + k + 1,
                None => html.len(),
            },
        });
    }
    // `<!…>`, and a `</` no name follows (`</>`, `</ p>`): comments to a browser.
    if rest.starts_with("<!")
        || rest.starts_with("</")
            && !rest[2..].starts_with(|c: char| c.is_ascii_alphabetic())
            && rest.contains('>')
    {
        return Some(match rest.find('>') {
            Some(k) => at + k + 1,
            None => html.len(),
        });
    }
    None
}

fn tag_to_block_type(tag: &str) -> Option<HtmlBlockType> {
    match tag {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(HtmlBlockType::Heading),
        "ul" | "ol" => Some(HtmlBlockType::List),
        "table" => Some(HtmlBlockType::Table),
        "pre" => Some(HtmlBlockType::Code),
        "p" | "blockquote" | "figcaption" | "summary" | "legend" | "label" | "textarea"
        | "option" | "button" | "address" | "dd" | "dt" | "aside" | "nav" => {
            Some(HtmlBlockType::Paragraph)
        }
        _ => None,
    }
}

// ── HTML block parser ─────────────────────────────────────────────────────────

pub fn parse_html_blocks(html: &str) -> Vec<HtmlBlock> {
    let mut blocks = Vec::new();
    let mut i = 0usize;
    let bytes = html.as_bytes();
    // Text that belongs to no recognised block tag. `tag_to_block_type` is a
    // whitelist, and everything outside it used to be dropped on the floor:
    // `<div>Hello</div>` produced ZERO chunks, and `<div>a</div><p>b</p>`
    // produced one chunk containing only "b" — a silent partial extraction that
    // still reported success. Modern pages are mostly div/section/span, so this
    // was a large class of documents returning nothing or a fragment.
    //
    // Unrecognised tags are already descended into rather than skipped, so the
    // only thing missing was gathering the text between them. Recognised blocks
    // still win: this flushes before one starts and resumes after it ends, so
    // nesting and document order are unchanged.
    let mut loose = String::new();
    // Whether some of it was in `<code>`, where marks alone are not noise.
    let mut loose_code = false;
    // Images met after some of the loose text: they follow its paragraph.
    let mut pending: Vec<HtmlBlock> = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    // The region of the text being read.
    let mut region: Option<&'static str> = None;

    macro_rules! flush_loose {
        () => {
            let code = std::mem::take(&mut loose_code);
            if !loose.trim().is_empty() {
                let text = normalize_inline_text(&strip_tags(&loose, |_| true));
                if !text.is_empty() && (code || !is_noise_text(&text)) {
                    blocks.push(HtmlBlock {
                        block_type: HtmlBlockType::Paragraph,
                        content: text,
                        heading_level: 0,
                        is_ordered: false,
                        markers: Vec::new(),
                        id: 0,
                        images: Vec::new(),
                        region,
                    });
                }
            }
            blocks.append(&mut pending);
            loose.clear();
        };
    }

    while i < bytes.len() {
        if bytes[i] != b'<' {
            // Take the whole run to the next '<' at once. '<' is ASCII, so every
            // such position is a char boundary and multi-byte text is preserved.
            let start = i;
            while i < bytes.len() && bytes[i] != b'<' {
                i += 1;
            }
            loose.push_str(&html[start..i]);
            continue;
        }
        // Markup that is not an element: `<?xml ... ?>`, `<!DOCTYPE ...>`,
        // `<!-- ... -->`, `<![CDATA[ ... ]]>`. `parse_tag_at` cannot read these,
        // and until loose text was gathered it did not matter — the fallthrough
        // dropped them. Now it would swallow the declaration body as prose, so
        // each is skipped whole. (`?xml version="1.0" ...` really did show up as
        // a chunk of `tika_testEPUB.epub`.)
        if let Some(after) = skip_non_element_markup(html, i) {
            i = after;
            continue;
        }
        let Some(tag) = parse_tag_at(html, i) else {
            // A stray '<' that begins nothing: keep it as text, as before.
            loose.push('<');
            i += 1;
            continue;
        };
        if tag.is_closing {
            if let Some(at) = open.iter().rposition(|o| o.name == tag.name) {
                let outer = at.checked_sub(1).and_then(|i| open[i].region);
                if outer != region {
                    flush_loose!();
                    region = outer;
                }
                open.truncate(at);
            }
            if breaks_line_when_loose(&tag.name) && !loose.ends_with('\n') {
                loose.push('\n');
            }
            i = tag.end;
            continue;
        }
        if is_ignored_container(&tag.name) {
            // Flush first: a <script> body must not be swept into the text
            // gathered around it.
            flush_loose!();
            i = ignored_end(html, &tag);
            continue;
        }
        if tag.name == "hr" {
            if !loose.ends_with('\n') {
                loose.push('\n');
            }
            i = tag.end;
            continue;
        }
        if tag.name == "img" {
            let mut image = image_block(image_of(&html[i..tag.end]));
            image.region = region;
            if loose.trim().is_empty() {
                blocks.push(image);
            } else {
                pending.push(image);
            }
            i = tag.end;
            continue;
        }
        loose_code |= tag.name == "code";
        let block_type = tag_to_block_type(&tag.name);
        let (own, sectioning) = region_of(&html[i..tag.end], &tag.name, &open);
        // `<main>` is content by definition, even after a `<nav>` left open.
        let inner = if tag.name == "main" {
            None
        } else {
            own.or(region)
        };
        let Some(block_type) = block_type else {
            // A plain element is followed too when it could be taken for the
            // close of one that matters.
            let matters = sectioning || own.is_some() || open.iter().any(|o| o.name == tag.name);
            if matters && !tag.is_self_closing && open.len() < MAX_OPEN {
                if inner != region {
                    flush_loose!();
                    region = inner;
                }
                open.push(Open {
                    name: tag.name.to_string(),
                    region,
                    sectioning,
                });
            }
            if breaks_line_when_loose(&tag.name) && !loose.ends_with('\n') {
                loose.push('\n');
            }
            i = tag.end;
            continue;
        };
        // A recognised block starts here, so any loose text before it is its own
        // paragraph and must be emitted first to keep document order.
        flush_loose!();
        // An omitted end tag used to discard the whole block: w3c_html40_cover.htm
        // yielded 611 characters out of 53 KB. Infer the implicit close instead.
        let (end, _explicit) = find_block_end(html, tag.end, &tag.name);
        let raw = &html[i..end];
        if block_type == HtmlBlockType::Table {
            // What is in the table but in no cell comes before it.
            blocks.extend(
                parse_html_blocks(&outside_cells(raw))
                    .into_iter()
                    .map(|b| HtmlBlock { region: inner, ..b }),
            );
        }
        let mut cell_images = Vec::new();
        // `before` and `after` the block: the images it cannot hold itself.
        let (mut markers, mut ordered) = (Vec::new(), false);
        let (content, before, after) = if block_type == HtmlBlockType::Table {
            let mut outside = (Vec::new(), Vec::new());
            let content = render_table_with(raw, "\n", 0, Some((&mut cell_images, &mut outside)));
            (content, outside.0, outside.1)
        } else {
            let (after, before): (Vec<_>, Vec<_>) =
                images_in(raw).into_iter().partition(|(_, after)| *after);
            let images = |v: Vec<(HtmlImage, bool)>| v.into_iter().map(|(img, _)| img).collect();
            let content = if block_type == HtmlBlockType::List {
                let list = list_content(raw);
                (markers, ordered) = (list.markers, list.ordered);
                (!list.content.is_empty()).then_some(list.content)
            } else {
                extract_block_content(raw, &tag.name, block_type)
            };
            (content, images(before), images(after))
        };
        let image_block = |image| HtmlBlock {
            region: inner,
            ..image_block(image)
        };
        blocks.extend(before.into_iter().map(image_block));
        if let Some(content) = content.filter(|c| !c.is_empty()) {
            blocks.push(HtmlBlock {
                block_type,
                content,
                heading_level: heading_level_from_tag(&tag.name),
                is_ordered: ordered,
                markers,
                id: 0,
                images: cell_images,
                region: inner,
            });
        }
        blocks.extend(after.into_iter().map(image_block));
        i = end;
    }
    flush_loose!();
    blocks
}

// ── Block content extraction ──────────────────────────────────────────────────

pub fn extract_block_content(raw: &str, tag: &str, block_type: HtmlBlockType) -> Option<String> {
    match block_type {
        HtmlBlockType::Heading | HtmlBlockType::Paragraph => {
            let inner = extract_inner_html(raw, tag)?;
            let text = if block_type == HtmlBlockType::Heading {
                lines_of(&inner, |_| false)
            } else {
                normalize_inline_text(&strip_tags(&inner, |_| true))
            };
            // A definition is a list item: marks alone are its text.
            let noise =
                || is_noise_text(&text) && !matches!(tag, "dd" | "dt") && !holds_code(&inner);
            if text.is_empty() || noise() {
                None
            } else {
                Some(text)
            }
        }
        HtmlBlockType::Code => {
            let inner = extract_inner_html(raw, tag)?;
            let text = normalize_code_text(&strip_tags(&inner, |_| true));
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        }
        HtmlBlockType::List => Some(list_content(raw).content).filter(|c| !c.is_empty()),
        HtmlBlockType::Table => render_table_with(raw, "\n", 0, None),
        HtmlBlockType::Image => None,
    }
}

fn holds_code(html: &str) -> bool {
    html.match_indices('<')
        .any(|(at, _)| parse_tag_at(html, at).is_some_and(|t| t.name == "code"))
}

/// The deepest list level told apart; deeper items are shown at it.
pub(crate) const MAX_LIST_LEVEL: usize = 8;

/// A `<ul>` or `<ol>`, as far as its numbers go.
#[derive(Default)]
struct ListTag {
    ordered: bool,
    start: Option<i32>,
    reversed: bool,
    style: Option<char>,
    /// Its CSS shows no number.
    hidden: bool,
    items: i32,
}

struct ItemTag {
    list: usize,
    value: Option<i32>,
    style: Option<char>,
    hidden: bool,
}

/// A list open around the current position.
struct OpenList {
    list: usize,
    /// Inside an `<li>` of it.
    in_item: bool,
    /// The item whose first line is still to come.
    item: Option<usize>,
}

struct ListContent {
    content: String,
    markers: Vec<Option<String>>,
    /// An `<ol>` that shows its numbers.
    ordered: bool,
}

/// The lines of a list, one an item and more of an item, indented by how deep
/// they sit, and the number a browser shows before each. One pass, so that
/// items and lists left open cost no more than closed ones.
fn list_content(raw: &str) -> ListContent {
    let mut lists: Vec<ListTag> = Vec::new();
    let mut items: Vec<ItemTag> = Vec::new();
    let mut open: Vec<OpenList> = Vec::new();
    // How many of `open` are inside an item: text outside all of them is not
    // the list's.
    let mut within = 0usize;
    let mut lines: Vec<String> = Vec::new();
    let mut owners: Vec<Option<usize>> = Vec::new();
    let mut level = None;
    let (mut from, mut i) = (0, 0);
    loop {
        let next = raw[i..].find('<').map(|k| i + k);
        let mut tag = None;
        if let Some(at) = next {
            if let Some(after) = skip_non_element_markup(raw, at) {
                i = after;
                continue;
            }
            let Some(parsed) = parse_tag_at(raw, at) else {
                i = at + 1;
                continue;
            };
            i = parsed.end;
            if !parsed.is_closing && is_rawtext_element(&parsed.name) {
                i = ignored_end(raw, &parsed);
                continue;
            }
            if !matches!(&*parsed.name, "ul" | "ol" | "li") {
                continue;
            }
            tag = Some((at, parsed));
        }
        let end = tag.as_ref().map_or(raw.len(), |t| t.0);
        if within > 0 {
            for line in lines_of(&raw[from..end], |t| t == "li").lines() {
                // No level is skipped: the first item is a top-level one,
                // and a child is one below.
                let depth = open
                    .len()
                    .saturating_sub(1)
                    .min(level.map_or(0, |l| l + 1))
                    .min(MAX_LIST_LEVEL);
                level = Some(depth);
                owners.push(open.last_mut().and_then(|o| o.item.take()));
                lines.push(format!("{}{line}", "  ".repeat(depth)));
            }
        }
        let Some((at, tag)) = tag else { break };
        from = tag.end;
        let markup = &raw[at..tag.end];
        if &*tag.name == "li" {
            let Some(top) = open.last_mut() else { continue };
            within -= usize::from(top.in_item);
            top.in_item = !tag.is_closing;
            top.item = None;
            if tag.is_closing {
                continue;
            }
            within += 1;
            let list = &mut lists[top.list];
            list.items = list.items.saturating_add(1);
            let (value, style, hidden) = list_attrs(markup, "value");
            top.item = Some(items.len());
            items.push(ItemTag {
                list: top.list,
                value,
                style,
                hidden,
            });
        } else if tag.is_closing {
            if let Some(closed) = open.pop() {
                within -= usize::from(closed.in_item);
            }
        } else if !tag.is_self_closing {
            let ordered = &*tag.name == "ol";
            let (start, style, hidden) = list_attrs(markup, "start");
            lists.push(ListTag {
                ordered,
                start,
                reversed: ordered && has_attr(markup, "reversed"),
                style,
                hidden,
                items: 0,
            });
            open.push(OpenList {
                list: lists.len() - 1,
                in_item: false,
                item: None,
            });
        }
    }
    let mut counters: Vec<i32> = lists
        .iter()
        .map(|l| l.start.unwrap_or(if l.reversed { l.items } else { 1 }))
        .collect();
    let numbers: Vec<Option<String>> = items
        .iter()
        .map(|item| {
            let list = &lists[item.list];
            if !list.ordered {
                return None;
            }
            let n = item.value.unwrap_or(counters[item.list]);
            counters[item.list] = n.saturating_add(if list.reversed { -1 } else { 1 });
            (!list.hidden && !item.hidden)
                .then(|| marker(n, item.style.or(list.style).unwrap_or('1')))
        })
        .collect();
    ListContent {
        content: lines.join("\n"),
        markers: owners
            .into_iter()
            .map(|owner| owner.and_then(|k| numbers[k].clone()))
            .collect(),
        ordered: lists.first().is_some_and(|l| l.ordered && !l.hidden),
    }
}

/// An `<ol>` item's number as `type` writes it; decimal where the style has
/// none for it.
fn marker(n: i32, style: char) -> String {
    use crate::list_number::{columns, roman};
    let n_u = u32::try_from(n).unwrap_or(0);
    let text = match style {
        'a' if n_u > 0 => columns(n_u),
        'A' if n_u > 0 => columns(n_u).to_ascii_uppercase(),
        'i' if (1..4000).contains(&n_u) => roman(n_u),
        'I' if (1..4000).contains(&n_u) => roman(n_u).to_ascii_uppercase(),
        _ => n.to_string(),
    };
    format!("{text}.")
}

/// The whole number at the start of `value`, as browsers read one.
fn integer(value: &str) -> Option<i32> {
    let value = value.trim_start();
    let sign = usize::from(value.starts_with(['-', '+']));
    let digits = value[sign..]
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len() - sign);
    value[..sign + digits].parse().ok()
}

/// A list or item tag's number (`number` names the attribute), its number
/// style, and whether its CSS hides the number.
fn list_attrs(tag: &str, number: &str) -> (Option<i32>, Option<char>, bool) {
    // Most have no attributes.
    if tag.len() <= 5 {
        return (None, None, false);
    }
    let lower = tag.to_ascii_lowercase();
    let lower = &lower[..lower.len() - 1];
    let value = |name| super::json::attr(tag, 0, lower, name);
    let mut style = value("type").and_then(|v| match v.trim() {
        "1" => Some('1'),
        "a" => Some('a'),
        "A" => Some('A'),
        "i" => Some('i'),
        "I" => Some('I'),
        _ => None,
    });
    let mut hidden = false;
    // The tag's own CSS wins over its `type`.
    for declaration in value("style").unwrap_or_default().split(';') {
        let Some((name, css)) = declaration.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if !name.eq_ignore_ascii_case("list-style") && !name.eq_ignore_ascii_case("list-style-type")
        {
            continue;
        }
        for word in css.split_ascii_whitespace() {
            match word
                .trim_end_matches("!important")
                .to_ascii_lowercase()
                .as_str()
            {
                "none" | "disc" | "circle" | "square" => hidden = true,
                "decimal" => style = Some('1'),
                "lower-alpha" | "lower-latin" => style = Some('a'),
                "upper-alpha" | "upper-latin" => style = Some('A'),
                "lower-roman" => style = Some('i'),
                "upper-roman" => style = Some('I'),
                _ => {}
            }
        }
    }
    (value(number).and_then(|v| integer(&v)), style, hidden)
}

/// Whether the tag has the attribute `name`, with a value or none.
fn has_attr(tag: &str, name: &str) -> bool {
    let mut quote = None;
    // Words outside quoted values.
    let bare: String = tag
        .chars()
        .map(|c| match quote {
            Some(q) => {
                quote = (c != q).then_some(q);
                ' '
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                ' '
            }
            None => c,
        })
        .collect();
    bare.split(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
        .any(|word| {
            word.split('=')
                .next()
                .is_some_and(|w| w.eq_ignore_ascii_case(name))
        })
}

/// Blocks of `tag` that are *direct* content of `html` — occurrences inside a
/// nested `container` are skipped, along with the container itself.
///
/// `extract_tag_blocks` scans at any depth, which is right for a flat document
/// and wrong inside a table: a nested table's `<tr>`s were collected as extra
/// rows of the parent.
fn find_block_end_skipping(html: &str, from: usize, tag: &str, container: &str) -> usize {
    let bytes = html.as_bytes();
    let mut i = from;
    let mut depth = 1usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let Some(parsed) = parse_tag_at(html, i) else {
            i += 1;
            continue;
        };
        if tag != container
            && !parsed.is_closing
            && !parsed.is_self_closing
            && parsed.name == container
        {
            let end = find_block_end_skipping(html, parsed.end, container, container);
            i = if end > i { end } else { parsed.end };
            continue;
        }
        // `<td/>` opens and closes at once, so it must not raise the depth.
        // Missing this merged Moby Dick's `<td/><td>word</td><td>lang</td>`
        // rows into single cells — real XHTML uses empty self-closing cells for
        // layout indentation all the time.
        if parsed.name == tag && !parsed.is_self_closing {
            if parsed.is_closing {
                depth -= 1;
                if depth == 0 {
                    return parsed.end;
                }
            } else {
                depth += 1;
            }
        }
        i = parsed.end;
    }
    html.len()
}

fn extract_blocks_skipping_nested<'a>(html: &'a str, tag: &str, container: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let bytes = html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let Some(parsed) = parse_tag_at(html, i) else {
            i += 1;
            continue;
        };
        if tag != container
            && !parsed.is_closing
            && !parsed.is_self_closing
            && parsed.name == container
        {
            // Jump the whole nested container; nothing inside belongs to us.
            let end = find_block_end_skipping(html, parsed.end, container, container);
            i = if end > i { end } else { parsed.end };
            continue;
        }
        // A self-closing `<td/>` is an empty cell, whole in itself: treating
        // it as an opening tag swallows the cells that follow.
        if parsed.is_self_closing && parsed.name == tag {
            out.push(&html[i..parsed.end]);
        }
        if parsed.is_closing || parsed.is_self_closing || parsed.name != tag {
            i = parsed.end;
            continue;
        }
        // A `</tag>` belonging to a nested container must not close this block:
        // the outer `<tr>` used to end at the inner table's first `</tr>`.
        let end = find_block_end_skipping(html, parsed.end, tag, container);
        if end <= i {
            i = parsed.end;
            continue;
        }
        out.push(&html[i..end]);
        i = end;
    }
    out
}

/// What a table holds outside its cells, as markup of its own that goes before
/// it, as browsers place it: the stray text, then each caption as a paragraph.
/// The table's own tags are dropped, so the result holds no table.
fn outside_cells(raw: &str) -> String {
    let inner = extract_inner_html(raw, "table").unwrap_or_else(|| raw.to_string());
    let captions = extract_blocks_skipping_nested(&inner, "caption", "table");
    let mut taken = captions.clone();
    for tr in extract_blocks_skipping_nested(&inner, "tr", "table") {
        taken.extend(extract_blocks_skipping_nested(tr, "th", "table"));
        taken.extend(extract_blocks_skipping_nested(tr, "td", "table"));
    }
    taken.sort_by_key(|t| t.as_ptr());
    let mut rest = String::new();
    let mut from = 0;
    for t in taken {
        let at = t.as_ptr() as usize - inner.as_ptr() as usize;
        rest.push_str(&inner[from.min(at)..at]);
        from = from.max(at + t.len());
    }
    rest.push_str(&inner[from..]);
    let mut out = String::new();
    let mut i = 0;
    while let Some(k) = rest[i..].find('<') {
        let at = i + k;
        out.push_str(&rest[i..at]);
        let tag = parse_tag_at(&rest, at);
        i = tag.as_ref().map_or(at + 1, |t| t.end);
        match tag.as_ref().map(|t| &*t.name) {
            Some("table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "caption") => {
                out.push_str("<br>")
            }
            _ => out.push_str(&rest[at..i]),
        }
    }
    out.push_str(&rest[i..]);
    for caption in captions {
        if let Some(text) = extract_inner_html(caption, "caption") {
            out.push_str("<p>");
            out.push_str(&text);
            out.push_str("</p>");
        }
    }
    out
}

/// How deep tables in cells are read as tables; below that, as the text they
/// hold. Each level reads what is inside it again, so the time taken by a page of
/// nothing but nested tables would grow with the square of its size.
const MAX_NESTED_TABLES: usize = 32;

/// Images outside a table's cells: before it and after it.
type Outside = (Vec<HtmlImage>, Vec<HtmlImage>);

/// Render one `<table>` as `cell | cell` rows, one row per line.
///
/// Nested tables are rendered in place, inside the cell that holds them,
/// instead of leaking their rows into the parent and losing their cell
/// separators.
///
/// `row_sep` is `"\n"` at the top level, so one row reads as one line. A table
/// nested inside a cell uses `" / "` instead: its rows must stay on the parent
/// row's line, or a single outer row looks like several.
///
/// `images`, when asked for, gets those of the cells the text keeps (each
/// with its `cell`) and, apart, those of dropped cells.
fn render_table_with(
    raw: &str,
    row_sep: &str,
    depth: usize,
    images: Option<(&mut Vec<HtmlImage>, &mut Outside)>,
) -> Option<String> {
    let inner = extract_inner_html(raw, "table").unwrap_or_else(|| raw.to_string());
    // Each row's texts with the column they start in, spans counted, so a value
    // stays under its heading whatever is empty or merged before it.
    let mut rows: Vec<Vec<(usize, String)>> = Vec::new();
    let mut held: std::collections::HashMap<usize, usize> = Default::default();
    // (row, column, image).
    let mut found: Vec<(usize, usize, HtmlImage)> = Vec::new();
    for tr_raw in extract_blocks_skipping_nested(&inner, "tr", "table") {
        let mut raws = extract_blocks_skipping_nested(tr_raw, "th", "table");
        raws.extend(extract_blocks_skipping_nested(tr_raw, "td", "table"));
        raws.sort_by_key(|c| c.as_ptr());
        let mut row = Vec::new();
        let mut spanned = Vec::new();
        let mut at = 0usize;
        let first_image = found.len();
        for cell_raw in raws {
            while held.contains_key(&at) {
                at += 1;
            }
            if images.is_some() {
                found.extend(
                    images_in(cell_raw)
                        .into_iter()
                        .map(|(img, _)| (rows.len(), at, img)),
                );
            }
            let text = cell_text(cell_raw, depth);
            if !text.is_empty() {
                row.push((at, text));
            }
            let rowspan = span(cell_raw, "rowspan");
            for _ in 0..span(cell_raw, "colspan") {
                if rowspan > 1 {
                    spanned.push((at, rowspan));
                }
                at += 1;
            }
        }
        held.extend(spanned);
        held.retain(|_, left| {
            *left -= 1;
            *left > 0
        });
        if !row.is_empty() {
            rows.push(row);
        } else {
            // The row is not kept: its images are in no cell.
            found[first_image..]
                .iter_mut()
                .for_each(|f| f.1 = usize::MAX);
        }
    }
    // Columns with no text in any row are layout, not data.
    let mut columns: Vec<usize> = rows.iter().flatten().map(|(at, _)| *at).collect();
    columns.sort_unstable();
    columns.dedup();
    // ponytail: past a million cells a hostile page's padding would outgrow
    // its text many times over, so such a table is left unaligned.
    let aligned = columns.len().saturating_mul(rows.len()) <= 1_000_000;
    // Where each row's cells ended up, for the images in them.
    let mut texts: Vec<Vec<String>> = Vec::new();
    let starts: Vec<Vec<usize>> = rows
        .iter()
        .map(|row| row.iter().map(|(at, _)| *at).collect())
        .collect();
    let rows: Vec<String> = rows
        .into_iter()
        .map(|row| {
            let mut cells: Vec<String> = Vec::new();
            for (at, text) in row {
                if aligned {
                    cells.resize(columns.partition_point(|&c| c < at), String::new());
                }
                cells.push(text);
            }
            let line = cells.join(" | ");
            if !found.is_empty() {
                texts.push(cells);
            }
            line
        })
        .collect();
    if let Some((in_cells, outside)) = images {
        for (row, at, mut image) in found {
            let cell = texts.get(row).and_then(|cells| {
                let i = if aligned {
                    columns.binary_search(&at).ok()?
                } else {
                    starts[row].iter().position(|&c| c == at)?
                };
                // A cell's own " | " splits it when the row is split again.
                let before = cells.get(..i).filter(|_| i < cells.len())?;
                Some(before.iter().map(|c| 1 + c.matches(" | ").count()).sum())
            });
            match cell {
                Some(cell) => {
                    image.cell = Some((row, cell));
                    in_cells.push(image);
                }
                None if row == 0 => outside.0.push(image),
                None => outside.1.push(image),
            }
        }
    }
    (!rows.is_empty()).then(|| rows.join(row_sep))
}

/// A cell's `colspan` / `rowspan`; at most 100, beyond which it says nothing.
fn span(cell: &str, name: &str) -> usize {
    let tag = &cell[..parse_tag_at(cell, 0).map_or(0, |t| t.end)];
    let lower = tag.to_ascii_lowercase();
    lower
        .split(|c: char| c.is_whitespace())
        .find_map(|a| a.strip_prefix(name)?.trim_start().strip_prefix('='))
        .map(|v| v.trim_start_matches(['"', '\'']))
        .and_then(|v| {
            let digits = v.len() - v.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            v[..digits].parse().ok()
        })
        .unwrap_or(1)
        .clamp(1, 100)
}

/// The text of one `<td>` / `<th>`, tables inside it rendered in place.
fn cell_text(raw: &str, depth: usize) -> String {
    let inner = ["td", "th"]
        .iter()
        .find_map(|t| extract_inner_html(raw, t))
        .unwrap_or_default();
    if depth >= MAX_NESTED_TABLES {
        return lines_of(&inner, |_| false);
    }
    // The cell's own text excludes its nested tables — otherwise their cells
    // appear twice: once run together by strip_tags, once rendered below.
    let nested_tables = extract_tag_blocks(&inner, "table");
    let mut own_text = inner.clone();
    for nested in &nested_tables {
        own_text = own_text.replace(*nested, " ");
    }
    let mut parts = vec![lines_of(&own_text, |_| false)];
    for table in &nested_tables {
        parts.push(lines_of(&outside_cells(table), |_| false));
        parts.extend(render_table_with(table, " / ", depth + 1, None));
    }
    parts.retain(|p| !p.is_empty());
    parts.join(" ")
}

pub fn extract_tag_blocks<'a>(html: &'a str, tag: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let bytes = html.as_bytes();
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let Some(parsed) = parse_tag_at(html, i) else {
            i += 1;
            continue;
        };
        if parsed.is_closing || parsed.name != tag {
            i = parsed.end;
            continue;
        }
        let (end, _explicit) = find_block_end(html, parsed.end, tag);
        if end <= i {
            i = parsed.end;
            continue;
        }
        out.push(&html[i..end]);
        i = end;
    }
    out
}

fn extract_inner_html(raw: &str, tag: &str) -> Option<String> {
    let open = parse_tag_at(raw, 0)?;
    if open.is_closing || open.name != tag {
        return None;
    }
    // With the end tag omitted, `raw` was already cut at the implicit
    // boundary by find_block_end, so everything after the open tag is content.
    let close = find_last_close_tag(raw, tag).unwrap_or(raw.len());
    Some(raw[open.end..close.max(open.end)].to_string())
}

fn find_last_close_tag(html: &str, tag: &str) -> Option<usize> {
    let close = format!("</{tag}");
    html.to_ascii_lowercase().rfind(&close)
}

// ── Text cleaning ─────────────────────────────────────────────────────────────

/// Whether a tag separates what stands either side of it. `<b>`, `<span>` and
/// the like do not: `<b>bold</b>face` is one word, as a browser renders it.
fn separates(tag: &str) -> bool {
    breaks_line_when_loose(tag)
        || tag_to_block_type(tag).is_some() && !matches!(tag, "label" | "button")
}

/// The text of `input`. Where a tag `separates`, a new line if `breaks` says
/// so and a space if not.
pub fn strip_tags(input: &str, breaks: fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(end) = skip_non_element_markup(input, i) {
                i = end;
                continue;
            }
            if let Some(tag) = parse_tag_at(input, i) {
                if separates(&tag.name) {
                    let c = if breaks(&tag.name) { '\n' } else { ' ' };
                    // Two block tags in a row are one break; two `<br>` are two.
                    if c != '\n' || tag.name == "br" || !out.ends_with('\n') {
                        out.push(c);
                    }
                }
                i = tag.end;
                continue;
            }
            // Unparseable '<' — emit it and advance one byte (safe: '<' is ASCII).
            out.push('<');
            i += 1;
            continue;
        }
        // Up to the next '<' as it stands: '<' is ASCII, so both ends are
        // character boundaries.
        let text_start = i;
        while i < bytes.len() && bytes[i] != b'<' {
            i += 1;
        }
        out.push_str(&input[text_start..i]);
    }
    decode_html_entities(&out)
}

/// Put each list line's number before its text, as chunks show it.
pub(crate) fn number_lines(block: &mut HtmlBlock) {
    let markers = std::mem::take(&mut block.markers);
    if markers.iter().all(Option::is_none) {
        return;
    }
    let lines: Vec<String> = block
        .content
        .split('\n')
        .enumerate()
        .map(|(i, line)| {
            let text = line.trim_start_matches(' ');
            let indent = &line[..line.len() - text.len()];
            let number = markers.get(i).and_then(Option::as_deref);
            format!("{indent}{}", crate::list_number::line(number, text))
        })
        .collect();
    block.content = lines.join("\n");
}

/// A list item line as `(level, text)`: two spaces of indent per level.
pub(crate) fn list_item(line: &str) -> (usize, &str) {
    let text = line.trim_start_matches(' ');
    (((line.len() - text.len()) / 2).min(MAX_LIST_LEVEL), text)
}

/// Text that has to stay on one line — a heading, a table cell — or, with
/// `breaks`, one line per list item. A line break in the page's source is a
/// space, and so is a `<br>`: kept, it would end the heading, the row or the item.
fn lines_of(html: &str, breaks: fn(&str) -> bool) -> String {
    normalize_inline_text(&strip_tags(&html.replace(['\n', '\r'], " "), breaks))
}

/// Text out of `strip_tags`: tags are gone and entities decoded, so any `<`
/// left is one the page shows (`List&lt;String&gt;`), not markup.
pub fn normalize_inline_text(input: &str) -> String {
    input
        .lines()
        .map(collapse_whitespace)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Code as written: indentation and blank lines stay, but not the blank lines
/// around it.
pub fn normalize_code_text(input: &str) -> String {
    input
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim_matches('\n')
        .to_string()
}

pub fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_space = false;
    for c in input.chars() {
        if c.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out.trim().to_string()
}

pub fn is_noise_text(text: &str) -> bool {
    let t = text.trim();
    t.is_empty()
        || t.chars()
            .all(|c| matches!(c, '|' | '-' | '_' | '*' | '=' | '.'))
}

pub(crate) fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        match decode_entity(rest) {
            Some((text, used)) => {
                out.push_str(&text);
                rest = &rest[used..];
            }
            None => out.push('&'),
        }
    }
    out.push_str(rest);
    out
}

/// The reference at the start of `s`, just past its `&`: the text it stands for
/// and how much of `s` it takes. Without the `;` only the names HTML has always
/// allowed that way are read: those of Latin-1 and `amp`, `lt`, `gt`, `quot`.
fn decode_entity(s: &str) -> Option<(String, usize)> {
    // The longest HTML name has 31 characters.
    let len = s
        .bytes()
        .take(32)
        .position(|b| !(b.is_ascii_alphanumeric() || b == b'#'))
        .unwrap_or(s.len().min(32));
    if s[len..].starts_with(';') {
        let name = &s[..len];
        let text = match name {
            // These are deliberately lossy: HTML is flattened to plain text,
            // and a non-breaking space or a bullet glyph reads better normalised.
            // Everything else should be its real character.
            "nbsp" => Some(" ".to_string()),
            "bull" => Some("*".to_string()),
            "mdash" | "ndash" | "minus" => Some("-".to_string()),
            _ => {
                // The resolver echoes "&name;" back for anything it does not
                // know; the text is then left as it was.
                let resolved = crate::entities::resolve_entity(name);
                (resolved != format!("&{name};")).then_some(resolved)
            }
        };
        return text.map(|t| (t, len + 1));
    }
    // `&copy2010` is © and 2010: the longest legacy name that starts `s`.
    (2..=len.min(6)).rev().find_map(|n| {
        let name = &s[..n];
        if name == "nbsp" {
            return Some((" ".to_string(), n));
        }
        let text = crate::entities::resolve_entity(name);
        let legacy = matches!(name, "amp" | "lt" | "gt" | "quot")
            || matches!(text.chars().next(), Some('\u{a0}'..='\u{ff}'))
                && text.chars().count() == 1;
        legacy.then_some((text, n))
    })
}

/// A page's blocks. `<noscript>` text is read only when the page has no other,
/// and of an inline `<svg>` only what its `<text>` elements say.
pub fn parse_page(input: &str) -> Vec<HtmlBlock> {
    let cleaned = remove_comments(input);
    let blocks = parse_html_blocks(&unshown(&cleaned, false));
    if blocks.iter().any(|b| b.block_type != HtmlBlockType::Image) {
        return blocks;
    }
    let shown = unshown(&cleaned, true);
    let fallback = parse_html_blocks(&shown);
    if fallback
        .iter()
        .any(|b| b.block_type != HtmlBlockType::Image)
    {
        fallback
    } else {
        blocks
    }
}

/// `html` (without comments) with each `<svg>` cut down to its text, and each
/// `<noscript>` emptied, or with `noscript` unwrapped.
fn unshown(html: &str, noscript: bool) -> Cow<'_, str> {
    // Most pages have neither, and need no reading.
    let names = |w: &[u8]| {
        w[0] == b'<'
            && (w[1..4].eq_ignore_ascii_case(b"svg") || w[1..].eq_ignore_ascii_case(b"nosc"))
    };
    if !html.as_bytes().windows(5).any(names) {
        return html.into();
    }
    let mut out = String::new();
    // `html[..from]` is dealt with.
    let (mut from, mut i) = (0, 0);
    // One without its end was met: looking again for each is quadratic.
    let mut unclosed = false;
    while let Some(k) = html[i..].find('<') {
        let at = i + k;
        if let Some(after) = skip_non_element_markup(html, at) {
            i = after;
            continue;
        }
        let Some(tag) = parse_tag_at(html, at) else {
            i = at + 1;
            continue;
        };
        i = tag.end;
        let is_noscript = tag.name == "noscript";
        if noscript && is_noscript {
            out.push_str(&html[from..at]);
            from = i;
        } else if tag.is_closing || tag.is_self_closing {
            continue;
        } else if is_rawtext_element(&tag.name) {
            i = find_rawtext_end(html, tag.end, &tag.name).unwrap_or(html.len());
        } else if is_noscript || tag.name == "svg" {
            out.push_str(&html[from..at]);
            from = tag.end;
            // Never closed, only the tag goes, not the rest of the page.
            let end = (!unclosed)
                .then(|| find_matching_tag_end(html, tag.end, &tag.name))
                .flatten();
            let Some(end) = end else {
                unclosed = true;
                continue;
            };
            i = end;
            from = end;
            let text = if is_noscript {
                String::new()
            } else {
                svg_text(&html[tag.end..i])
            };
            if text.is_empty() {
                // Empty, it still ends the loose text before it.
                out.push_str(&format!("<{0}></{0}>", tag.name));
            } else {
                out.push_str(&text);
            }
        }
    }
    if from == 0 && out.is_empty() {
        return html.into();
    }
    out.push_str(&html[from..]);
    out.into()
}

/// The `<text>` elements inside an `<svg>`, a space around each; not those in
/// `<defs>`, which are not drawn, nor a title or description within one.
fn svg_text(svg: &str) -> String {
    let mut out = String::new();
    // How many `<text>`, and how many elements that hide theirs, are open.
    let (mut text, mut hiding) = (0usize, 0usize);
    let (mut from, mut i) = (0, 0);
    while let Some(k) = svg[i..].find('<') {
        let at = i + k;
        let Some(tag) = parse_tag_at(svg, at) else {
            i = at + 1;
            continue;
        };
        i = tag.end;
        let count = match &*tag.name {
            "text" => &mut text,
            "defs" | "title" | "desc" => &mut hiding,
            _ => continue,
        };
        if tag.is_self_closing {
            continue;
        }
        let before = *count;
        *count = if tag.is_closing {
            before.saturating_sub(1)
        } else {
            before + 1
        };
        // What was open up to this tag.
        let (texts, hidings) = if tag.name == "text" {
            (before, hiding)
        } else {
            (text, before)
        };
        if texts > 0 && hidings == 0 {
            out.push_str(&svg[from..at]);
            out.push(' ');
        } else if tag.name == "text" && hidings == 0 {
            out.push(' ');
        }
        from = i;
    }
    if text > 0 && hiding == 0 {
        out.push_str(&svg[from..]);
    }
    if out.trim().is_empty() {
        out.clear();
    }
    out
}

/// `input` without its comments, and without what its scripts and styles hold:
/// neither is text. A `<!--` inside those, a `<textarea>`, a title or a quoted
/// attribute opens no comment.
pub fn remove_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    // `input[..from]` is dealt with.
    let (mut from, mut i) = (0, 0);
    while let Some(k) = input[i..].find('<') {
        let at = i + k;
        if let Some(after) = skip_non_element_markup(input, at) {
            if input[at..].starts_with("<!--") {
                out.push_str(&input[from..at]);
                from = after;
            }
            i = after;
            continue;
        }
        let Some(tag) = parse_tag_at(input, at) else {
            i = at + 1;
            continue;
        };
        i = tag.end;
        if tag.is_closing || tag.is_self_closing || !is_rawtext_element(&tag.name) {
            continue;
        }
        let end = find_rawtext_end(input, tag.end, &tag.name);
        i = end.unwrap_or(input.len());
        if matches!(&*tag.name, "script" | "style") {
            out.push_str(&input[from..tag.end]);
            // Its end tag stays.
            from = end.map_or(i, |end| {
                input[tag.end..end].rfind('<').map_or(end, |c| tag.end + c)
            });
        }
    }
    out.push_str(&input[from..]);
    out
}
