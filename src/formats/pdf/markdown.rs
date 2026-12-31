//! Blocks → markdown.
//!
//! Emphasis is deliberately sparing. A paper sets every variable in italic, so
//! honouring italic run-by-run turns `the value of n` into `the value of *n*`
//! across the whole document — markup that describes the typesetting rather than
//! the meaning. Bold is not used that way, so short bold runs survive inline
//! while italic only survives when it covers a whole block (a note, a caption).

use crate::formats::md::common::is_list_item_line;
use crate::formats::md::inline::{literal, mark, plain_lines, settle};
use crate::formats::md::origins::Assembled;

use super::blocks::Block;
use super::lines::Span;

/// Pages are joined by a rule, which is also what the markdown chunker's
/// `page_aware` mode splits on.
pub(crate) const PAGE_SEPARATOR: &str = "\n\n---\n\n";

/// Shorter bold runs than this are a bold variable in a formula, not emphasis.
const MIN_BOLD_RUN: usize = 3;

/// One thing to place on a page, ordered by how far down the page it sits.
pub(crate) enum Item {
    Block(Block),
    Image(String),
    /// Text placed as-is: a byline the JSON already holds one line per
    /// author (`author_block`), rebuilt by `lower`.
    Text(String),
}

/// Render one page. `items` must already be in reading order.
pub(crate) fn page(items: &[Item], chunk: bool) -> String {
    let mut doc = Assembled::default();
    add_page(&mut doc, items.iter().map(|i| (part(i, chunk), Vec::new())));
    doc.text
}

/// What separates two parts of a page: a blank line, but between the items of
/// one list a line break, or each item would read as a list of its own.
fn separator(above: &str, below: &str) -> &'static str {
    let kind = |t: &str| {
        let line = t.lines().last().unwrap_or("");
        // `*` is how the chunker's numbered items are written.
        is_list_item_line(line).then(|| line.starts_with(|c: char| c.is_ascii_digit() || c == '*'))
    };
    match (kind(above), kind(below)) {
        (Some(a), Some(b)) if a == b => "\n",
        _ => "\n\n",
    }
}

/// One item as the page shows it; blank for one that shows nothing. With
/// `chunk`, a numbered list item is written for the chunker, not the reader.
pub(crate) fn part(item: &Item, chunk: bool) -> String {
    match item {
        Item::Image(name) => format!("![]({name})"),
        Item::Text(text) => plain_lines(&literal(text)).into_owned(),
        // A paragraph is the page's text; headings, items and tables are
        // markdown written here.
        Item::Block(block @ Block::Paragraph { .. }) => {
            plain_lines(&settle(&render(block, chunk))).into_owned()
        }
        Item::Block(block) => settle(&render(block, chunk)),
    }
}

/// Add a page to a document's markdown, recording which of the structured
/// document's blocks each part came from.
pub(crate) fn add_page(doc: &mut Assembled, parts: impl IntoIterator<Item = (String, Vec<usize>)>) {
    let mut above: Option<String> = None;
    for (text, ids) in parts.into_iter().filter(|(t, _)| !t.trim().is_empty()) {
        if let Some(above) = &above {
            doc.text.push_str(separator(above, &text));
        } else if !doc.text.is_empty() {
            doc.push(PAGE_SEPARATOR, []);
        }
        // The document is normalised as a whole (tables only) before it is
        // chunked. Text of an edited block may hold a table further down.
        if text.contains('|') {
            doc.place(&super::author_block::normalize(&text), ids);
        } else {
            doc.place(&text, ids);
        }
        doc.text.push_str(&text);
        above = Some(text);
    }
}

fn render(block: &Block, chunk: bool) -> String {
    match block {
        Block::Heading { level, spans } => {
            let text = plain(spans);
            if text.trim().is_empty() {
                String::new()
            } else {
                format!("{} {}", "#".repeat(*level as usize), text.trim())
            }
        }
        Block::Paragraph { spans } => emphasised(spans),
        Block::ListItem { marker, spans } => {
            let text = emphasised(spans);
            if text.trim().is_empty() {
                String::new()
            } else {
                list_line(marker, text.trim(), chunk)
            }
        }
        Block::Table { rows } => table(
            &rows
                .iter()
                .map(|r| r.iter().map(|c| mark(c).replace('|', "\\|")).collect())
                .collect::<Vec<_>>(),
        ),
    }
}

/// A list item's line. The chunker takes a list line's marker off, so a number
/// goes behind a bullet of its own: `*` for digits and `-` for letters keeps
/// the lists apart as `1.` and `-` do. In markdown `1)` is written `1.`, and
/// `a)` as a bullet.
fn list_line(marker: &str, text: &str, chunk: bool) -> String {
    let Some(body) = number_of(marker) else {
        return format!("{marker} {text}");
    };
    let digits = !body.is_empty() && body.chars().all(|c| c.is_ascii_digit());
    match (chunk, digits) {
        (true, true) => format!("* {marker} {text}"),
        (true, false) => format!("- {marker} {text}"),
        (false, true) => format!("{body}. {text}"),
        // `10.48.` is no Markdown number: a bullet that says it.
        (false, false) if crate::list_number::multilevel(marker) => format!("- {marker} {text}"),
        (false, false) => format!("- {text}"),
    }
}

/// What is numbered or lettered in a marker: `3` of `3)`, `a` of `(a)`.
/// `None` for a bullet.
pub(crate) fn number_of(marker: &str) -> Option<&str> {
    let body = marker.strip_suffix(['.', ')'])?;
    let body = body.strip_prefix('(').unwrap_or(body);
    let fits = marker.len() <= 255 && body.chars().all(|c| c.is_alphanumeric() || c == '.');
    (fits && !body.is_empty()).then_some(body)
}

/// The spans' text, marked: what the page says is never markup.
fn plain(spans: &[Span]) -> String {
    spans.iter().map(|s| mark(&s.text)).collect::<String>()
}

/// Wrap bold runs inline; wrap the whole block in italics only if all of it is.
fn emphasised(spans: &[Span]) -> String {
    let text = plain(spans);
    if text.trim().is_empty() {
        return String::new();
    }
    let all_italic = spans.iter().all(|s| s.italic || s.text.trim().is_empty())
        && spans.iter().any(|s| s.italic);

    let mut out = String::with_capacity(text.len());
    for span in spans {
        let significant = span.text.chars().filter(|c| !c.is_whitespace()).count();
        let mut piece = if span.bold && significant >= MIN_BOLD_RUN {
            wrap(&mark(&span.text), "**")
        } else {
            mark(&span.text).into_owned()
        };
        // The link target lives in the page's annotations, not in the text, so
        // this is the only place it can be written down.
        if let Some(uri) = &span.link {
            if significant > 0 {
                piece = link(&piece, uri);
            }
        }
        out.push_str(&piece);
    }
    let out = collapse(&out);
    if all_italic {
        wrap(&out, "*")
    } else {
        out
    }
}

/// Put the markers tight against the text. Markdown ignores emphasis whose
/// marker touches whitespace, so `** bold **` renders as literal asterisks —
/// the same trap the RTF emphasis work hit.
fn wrap(text: &str, marker: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return text.to_string();
    }
    let lead = &text[..text.len() - text.trim_start().len()];
    let tail = &text[text.trim_end().len()..];
    format!("{lead}{marker}{trimmed}{marker}{tail}")
}

/// `[text](uri)`, with the brackets kept off the surrounding whitespace so the
/// link text is exactly the words the annotation covers.
fn link(text: &str, uri: &str) -> String {
    let trimmed = text.trim();
    let lead = &text[..text.len() - text.trim_start().len()];
    let tail = &text[text.trim_end().len()..];
    format!("{lead}[{trimmed}]({}){tail}", uri.replace(')', "%29"))
}

fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(c);
    }
    out
}

pub(crate) fn table(rows: &[Vec<String>]) -> String {
    let Some(width) = rows.iter().map(Vec::len).max() else {
        return String::new();
    };
    if width == 0 {
        return String::new();
    }
    let line = |cells: &Vec<String>| {
        let mut padded: Vec<&str> = cells.iter().map(|c| c.trim()).collect();
        padded.resize(width, "");
        format!("| {} |", padded.join(" | "))
    };
    let mut out = vec![line(&rows[0]), format!("|{}", "---|".repeat(width))];
    out.extend(rows[1..].iter().map(line));
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, bold: bool, italic: bool) -> Span {
        Span {
            text: text.into(),
            bold,
            italic,
            link: None,
        }
    }

    #[test]
    fn a_link_annotation_becomes_a_markdown_link() {
        let mut linked = span("Semeval-2017 task 1", false, false);
        linked.link = Some(std::rc::Rc::from("https://doi.org/10.18653/v1/S17-2001"));
        let spans = vec![
            span("See ", false, false),
            linked,
            span(" for details", false, false),
        ];
        assert_eq!(
            emphasised(&spans),
            "See [Semeval-2017 task 1](https://doi.org/10.18653/v1/S17-2001) for details"
        );
    }

    #[test]
    fn a_bold_run_is_wrapped_and_the_markers_stay_off_the_whitespace() {
        let spans = vec![
            span("Encoder: ", true, false),
            span("the encoder is a stack", false, false),
        ];
        assert_eq!(emphasised(&spans), "**Encoder:** the encoder is a stack");
    }

    #[test]
    fn a_bold_variable_is_left_alone() {
        let spans = vec![
            span("the vector ", false, false),
            span("x", true, false),
            span(" is fixed", false, false),
        ];
        assert_eq!(emphasised(&spans), "the vector x is fixed");
    }

    #[test]
    fn italic_survives_only_when_it_covers_the_block() {
        let inline = vec![
            span("the value of ", false, false),
            span("n", false, true),
            span(" grows", false, false),
        ];
        assert_eq!(emphasised(&inline), "the value of n grows");

        let whole = vec![span(
            "Equal contribution. Listing order is random.",
            false,
            true,
        )];
        assert_eq!(
            emphasised(&whole),
            "*Equal contribution. Listing order is random.*"
        );
    }

    #[test]
    fn a_table_gets_a_header_rule_and_square_rows() {
        let rows = vec![vec!["Layer".into(), "Ops".into()], vec!["Recurrent".into()]];
        assert_eq!(table(&rows), "| Layer | Ops |\n|---|---|\n| Recurrent |  |");
    }

    #[test]
    fn a_heading_takes_one_hash_per_level() {
        let block = Block::Heading {
            level: 3,
            spans: vec![span("  Positional Encoding ", false, false)],
        };
        assert_eq!(render(&block, false), "### Positional Encoding");
    }

    #[test]
    fn an_image_is_placed_as_a_reference_of_its_own() {
        let items = vec![
            Item::Block(Block::Paragraph {
                spans: vec![span("above", false, false)],
            }),
            Item::Image("image_p3_1.png".into()),
        ];
        assert_eq!(page(&items, false), "above\n\n![](image_p3_1.png)");
    }
}
