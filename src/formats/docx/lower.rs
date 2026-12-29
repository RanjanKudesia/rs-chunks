//! A JSON document -> the [`Source`] every DOCX chunk mode and the markdown
//! renderer read. The second producer of that input (the fast walker is the
//! first); `tests/json_invariant.rs` holds the two to byte-identical output.
//!
//! Text goes through the same renderer as the walker's (`runs::Runs`), so a
//! paragraph's chunk text is a function of its spans and nothing else.

use std::collections::HashMap;

use crate::document::{Block, Common, Document, Note, Row, Span};

use super::block_model::{docx_heading_level, DocxBlock, DocxBlockKind, ListNumber};
use super::lower_table::{chart_text, grid, table_images};
use super::notes::{mark_cells, ordered, NoteRef, Noted};
use super::runs::Runs;
use super::source::{comment_lines, header_line, running, running_hidden, Aux, Source};
use super::table_render::render_table_markdown;

/// Lower a document. Only the DOCX family is lowered: other formats will each
/// bring their own `lower()`.
pub(super) fn source(doc: &Document) -> Result<Source, String> {
    if !super::common::is_word_ooxml(&format!("x.{}", doc.format)) {
        return Err(format!(
            "chunking a '{}' document is not supported yet (Word documents only)",
            doc.format
        ));
    }
    let mut l = Lower {
        out: Vec::new(),
        links: HashMap::new(),
        ids: HashMap::new(),
        top: 0,
        offsets: [
            offsets_of(&doc.annotations.footnotes),
            offsets_of(&doc.annotations.endnotes),
        ],
        repeat_budget: crate::shared::MAX_REPEATED_BYTES,
    };
    for b in &doc.blocks {
        l.top = b.common().id;
        l.block(b);
    }
    let a = &doc.annotations;
    let notes = |n: &[Note]| n.iter().map(|n| (n.id.clone(), n.text.clone())).collect();
    let aux = Aux {
        footnotes: notes(&a.footnotes),
        endnotes: notes(&a.endnotes),
        header_text: running(&a.headers),
        footer_text: running(&a.footers),
        running_hidden: running_hidden(&a.headers) || running_hidden(&a.footers),
        hidden_footnotes: hidden_ids(&a.footnotes),
        hidden_endnotes: hidden_ids(&a.endnotes),
        hyperlinks: l.links,
        md_header: header_line(&a.headers),
        md_footer: header_line(&a.footers),
        md_comments: comment_lines(&a.comments),
    };
    let mut blocks = super::block_api::join_heading_lines(l.out);
    let (_, estimate) = super::page_estimate::apply(&mut blocks, doc.pagination.clone());
    Ok(Source {
        blocks,
        estimate,
        aux,
    })
}

struct Lower<'a> {
    repeat_budget: usize,
    out: Vec<DocxBlock>,
    /// Link "relationship id" -> URL. The JSON carries the URL itself, so the
    /// URL is its own id.
    links: HashMap<String, String>,
    /// JSON block id -> index in `out` of the paragraph it became.
    ids: HashMap<usize, usize>,
    /// Id of the top-level block being lowered: what chunks name.
    top: usize,
    /// The offset of each footnote (`[0]`) and endnote (`[1]`) by its id and
    /// block, so a reference finds it without a search.
    offsets: [Offsets<'a>; 2],
}

type Offsets<'a> = HashMap<(&'a str, usize), Option<usize>>;

fn offsets_of(notes: &[Note]) -> Offsets<'_> {
    let mut out = Offsets::new();
    for n in notes {
        if let Some(block) = n.block {
            out.entry((n.id.as_str(), block)).or_insert(n.offset);
        }
    }
    out
}

/// A paragraph's chunk text, one string per soft-line segment.
pub(super) fn segments(text: &str, spans: &[Span]) -> Vec<String> {
    runs_of(text, spans).segments()
}

fn runs_of(text: &str, spans: &[Span]) -> Runs {
    let mut runs = Runs::default();
    if spans.is_empty() {
        runs.push_str(text);
        runs.close(false, false);
    } else {
        for s in spans {
            runs.push_str(&s.text);
            runs.close(s.bold, s.italic);
        }
    }
    runs
}

/// `<w:hyperlink r:id>` runs: the only links markdown writes. A HYPERLINK
/// *field* and an internal `#bookmark` link are spans with a link too, but the
/// walker never made them markdown links, so neither does this.
///
/// Adjacent spans with the same URL are one hyperlink when their formatting
/// differs (one link, several runs). When it is identical they are two: the
/// walker merges equal runs of ONE link into one span, so equal neighbours
/// can only be two links to the same place (poi_02_45690: `[5][6]`).
fn hyperlinks(spans: &[Span], links: &mut HashMap<String, String>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut prev: Option<&Span> = None;
    for s in spans {
        let url = s
            .link
            .as_deref()
            .filter(|u| !u.starts_with('#') && s.field.as_deref() != Some("HYPERLINK"));
        let continues = prev.is_some_and(|p| p.link.as_deref() == url && !same_format(p, s));
        match (url, out.last_mut()) {
            (Some(_), Some((anchor, _))) if continues => anchor.push_str(&s.text),
            (Some(u), _) => {
                links.insert(u.to_string(), u.to_string());
                out.push((s.text.clone(), u.to_string()));
            }
            (None, _) => {}
        }
        prev = url.map(|_| s);
    }
    out.iter_mut().for_each(|(a, _)| *a = a.trim().to_string());
    out.retain(|(a, _)| !a.is_empty());
    out
}

/// Hidden text does not split a link.
fn same_format(a: &Span, b: &Span) -> bool {
    let bare = |s: &Span| Span {
        text: String::new(),
        hidden: false,
        ..s.clone()
    };
    bare(a) == bare(b)
}

/// Word's counter value, read back from the marker it displays (`9.`, `1.2.`,
/// `c)`). Markdown can only write decimal numbers, so it writes this.
fn counter_of(marker: &str) -> u32 {
    let token: String = marker
        .trim_end_matches(|c: char| !c.is_alphanumeric())
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if let Ok(n) = token.parse::<u32>() {
        return n;
    }
    let lower = token.to_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        // ponytail: letters only (a..z, aa..); roman numerals read as letters.
        Some(c) if c.is_ascii_lowercase() && chars.all(|d| d == c) => {
            (lower.len() as u32 - 1) * 26 + (c as u32 - 'a' as u32 + 1)
        }
        // Roman numerals, `第1章`: a number all the same.
        _ => roman_value(&lower).unwrap_or_else(|| {
            let digits = token.split(|c: char| !c.is_ascii_digit());
            digits
                .filter_map(|d| d.parse().ok())
                .next_back()
                .unwrap_or(0)
        }),
    }
}

fn roman_value(s: &str) -> Option<u32> {
    let (mut sum, mut above) = (0i64, 0);
    for c in s.chars().rev() {
        let v = match c {
            'i' => 1,
            'v' => 5,
            'x' => 10,
            'l' => 50,
            'c' => 100,
            'd' => 500,
            'm' => 1000,
            _ => return None,
        };
        sum += if v < above { -v } else { v };
        above = above.max(v);
    }
    u32::try_from(sum).ok().filter(|&n| n > 0)
}

impl Lower<'_> {
    /// The references of the block `c` stands for, at the byte offsets in
    /// `text` the document gives (at the end where it gives none).
    fn note_refs(&self, c: &Common, text: &str) -> Vec<NoteRef> {
        if c.footnotes.is_empty() && c.endnotes.is_empty() {
            return Vec::new();
        }
        // Where each character starts.
        let chars: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
        [(&c.footnotes, false), (&c.endnotes, true)]
            .into_iter()
            .flat_map(|(ids, end)| ids.iter().map(move |id| (end, id)))
            .map(|(end, id)| {
                let at = self
                    .note_offset(end, id, c.id)
                    .and_then(|o| chars.get(o).copied())
                    .unwrap_or(text.len());
                NoteRef {
                    at,
                    end,
                    id: id.clone(),
                }
            })
            .collect()
    }

    fn note_offset(&self, end: bool, id: &str, block: usize) -> Option<usize> {
        self.offsets[usize::from(end)]
            .get(&(id, block))
            .copied()
            .flatten()
    }

    /// A table's footnote and endnote references, at the offsets the JSON
    /// gives (in the last cell where it gives none).
    fn table_notes(&mut self, t: &mut DocxBlock, c: &Common, rows: &[Row]) {
        if c.footnotes.is_empty() && c.endnotes.is_empty() {
            return;
        }
        // The end of the last cell.
        let total = text_chars(rows).saturating_sub(1);
        let refs: Vec<(bool, String, usize)> = [(&c.footnotes, false), (&c.endnotes, true)]
            .into_iter()
            .flat_map(|(ids, end)| ids.iter().map(move |id| (end, id)))
            .map(|(end, id)| {
                let at = self.note_offset(end, id, c.id);
                (end, id.clone(), at.unwrap_or(total).min(total))
            })
            .collect();
        let mut at: Vec<(usize, usize)> = (0..).zip(&refs).map(|(i, r)| (r.2, i)).collect();
        at.sort_unstable();
        let mut marked = rows.to_vec();
        mark_cells(&mut marked, &mut at.iter().peekable(), &mut 0);
        let table = render_table_markdown(&grid(&marked, &mut { self.repeat_budget }));
        let (marked, order) = ordered(&table);
        t.footnote_refs = c.footnotes.clone();
        t.endnote_refs = c.endnotes.clone();
        t.notes = Some(Box::new(Noted {
            marked: Some(marked),
            refs: order
                .iter()
                .filter_map(|&i| refs.get(i))
                .map(|r| (r.0, r.1.clone()))
                .collect(),
            at: Vec::new(),
        }));
    }

    fn paragraph(
        &mut self,
        c: &Common,
        text: &str,
        spans: &[Span],
        shape: impl Fn(&mut DocxBlock),
    ) {
        let page = c.location.page;
        let links = hyperlinks(spans, &mut self.links);
        self.ids.insert(c.id, self.out.len());
        let runs = runs_of(text, spans);
        let first = self.out.len();
        for (i, seg) in runs.segments().into_iter().enumerate() {
            let mut b = DocxBlock::empty(DocxBlockKind::Paragraph, page);
            b.text = seg;
            b.json_id = self.top;
            b.continuation = i > 0;
            b.hidden = spans.iter().any(|s| s.hidden && !s.text.trim().is_empty());
            shape(&mut b);
            if i == 0 {
                b.footnote_refs = c.footnotes.clone();
                b.endnote_refs = c.endnotes.clone();
                b.hyperlinks = links.clone();
            } else {
                b.number = None;
            }
            self.out.push(b);
        }
        let refs = self.note_refs(c, runs.text());
        super::notes::attach(&mut self.out[first..], &runs, refs);
    }

    /// The paragraph a picture or break sits in: the one its `paragraph`
    /// field names when that paragraph is still the latest (an edit may have
    /// removed or moved it), else a new paragraph of its own.
    fn holder(&mut self, c: &Common) -> &mut DocxBlock {
        let latest = self.out.iter().rposition(|b| !b.continuation);
        let i = match c.paragraph.and_then(|p| self.ids.get(&p).copied()) {
            Some(i) if Some(i) == latest => i,
            _ => {
                let (heading_style, outline_level) = c
                    .heading_level
                    .map_or((None, None), |l| heading_style(c, l));
                self.out.push(DocxBlock {
                    json_id: self.top,
                    heading_style,
                    outline_level,
                    ..DocxBlock::empty(DocxBlockKind::Paragraph, c.location.page)
                });
                self.out.len() - 1
            }
        };
        self.ids.insert(c.id, i);
        &mut self.out[i]
    }

    fn block(&mut self, b: &Block) {
        match b {
            Block::Heading {
                common,
                level,
                text,
                spans,
                numbering,
            } => {
                let number = numbering.as_ref().map(|m| ListNumber {
                    marker: Some(m.clone()),
                    value: counter_of(m),
                    ordered: true,
                });
                let (style, outline) = heading_style(common, *level);
                self.paragraph(common, text, spans, |d| {
                    d.heading_style = style.clone();
                    d.outline_level = outline;
                    d.number = number.clone();
                });
            }
            Block::Paragraph {
                common,
                text,
                spans,
            } => {
                let style = non_heading_style(common);
                self.paragraph(common, text, spans, |d| d.heading_style = style.clone());
            }
            Block::Code { common, text, .. } => self.paragraph(common, text, &[], |_| {}),
            Block::List { ordered, items, .. } => {
                for it in items {
                    let style = non_heading_style(&it.common);
                    let number = ListNumber {
                        value: it.marker.as_deref().map_or(0, counter_of),
                        marker: it.marker.clone(),
                        ordered: *ordered,
                    };
                    self.paragraph(&it.common, &it.text, &it.spans, |d| {
                        d.is_list = true;
                        d.list_level = it.level as u8;
                        d.heading_style = style.clone();
                        d.number = Some(number.clone());
                    });
                }
            }
            Block::Table { common, rows } => {
                let mut t = DocxBlock::empty(DocxBlockKind::Table, common.location.page);
                t.json_id = self.top;
                t.text = render_table_markdown(&grid(rows, &mut self.repeat_budget));
                self.table_notes(&mut t, common, rows);
                t.pictures = table_images(rows, &mut t.images);
                t.has_drawing = !t.images.is_empty();
                t.hidden = table_hidden(rows);
                if !t.text.is_empty() || t.has_drawing {
                    self.out.push(t);
                }
            }
            Block::Image { common, alt, name } => {
                let top = self.top;
                let p = self.holder(common);
                p.image_ids.push(top);
                p.has_drawing = true;
                if p.images.is_empty() && p.image_alt.is_none() {
                    p.image_alt = alt.clone();
                }
                if p.image_rid.is_none() {
                    p.image_rid = name.clone();
                }
                p.images
                    .push((name.clone().unwrap_or_default(), alt.clone()));
                p.pictures += 1;
            }
            Block::Drawing {
                common,
                alt,
                blocks,
                shape,
                ..
            } => {
                // A bare shape: the paragraph is there, with nothing to show.
                if *shape {
                    self.holder(common);
                    return;
                }
                if let Some(rows) = blocks.iter().find_map(|b| match b {
                    Block::Table { rows, .. } => Some(rows),
                    _ => None,
                }) {
                    let title = blocks.iter().find_map(|b| match b {
                        Block::Paragraph { text, .. } => Some(text.as_str()),
                        _ => None,
                    });
                    let mut t = DocxBlock::empty(DocxBlockKind::Table, common.location.page);
                    t.json_id = self.top;
                    t.text = chart_text(alt.as_deref(), title, rows);
                    self.out.push(t);
                    return;
                }
                let top = self.top;
                let p = self.holder(common);
                p.image_ids.push(top);
                p.has_drawing = true;
                if p.image_alt.is_none() {
                    p.image_alt = alt.clone();
                }
            }
            Block::TextBox { blocks, .. } => {
                for inner in blocks {
                    self.block(inner);
                }
            }
            Block::PageBreak { common } => self.holder(common).page_break = true,
            Block::SectionBreak { common } => self.holder(common).section_break = true,
        }
    }
}

/// Characters of the cells' texts, nested tables included.
fn text_chars(rows: &[Row]) -> usize {
    rows.iter()
        .flat_map(|r| &r.cells)
        .map(|c| {
            let nested: usize = c
                .blocks
                .iter()
                .map(|b| match b {
                    Block::Table { rows, .. } => text_chars(rows),
                    _ => 0,
                })
                .sum();
            c.text.chars().count() + 1 + nested
        })
        .sum()
}

fn hidden_ids(notes: &[crate::document::Note]) -> std::collections::HashSet<String> {
    notes
        .iter()
        .filter(|n| n.hidden)
        .map(|n| n.id.clone())
        .collect()
}

fn table_hidden(rows: &[Row]) -> bool {
    rows.iter().flat_map(|r| &r.cells).any(|c| {
        c.hidden
            || c.blocks
                .iter()
                .any(|b| matches!(b, Block::Table { rows, .. } if table_hidden(rows)))
    })
}

/// A style as the walker sees it: Word's style id. The JSON carries the
/// display name ("heading 2"); the built-in ids are the name without spaces
/// ("Heading2"), and every heading rule the modes apply is keyed on that.
fn style_id(c: &Common) -> Option<String> {
    c.style.as_ref().map(|s| s.split_whitespace().collect())
}

/// A paragraph's style, unless it would read as a heading: a non-heading
/// block must stay one.
fn non_heading_style(c: &Common) -> Option<String> {
    style_id(c).filter(|s| docx_heading_level(Some(s), None).is_none())
}

/// A heading's style and outline level, so that every mode's heading rule
/// finds `level`: the style alone when it says so, else the outline level.
fn heading_style(c: &Common, level: u32) -> (Option<String>, Option<u32>) {
    let id = style_id(c);
    match docx_heading_level(id.as_deref(), None) {
        Some(l) if l == level => (id, None),
        Some(_) => (None, Some(level.saturating_sub(1))),
        None => (id, Some(level.saturating_sub(1))),
    }
}

#[cfg(test)]
mod tests {
    use super::counter_of;

    #[test]
    fn counters_read_back_from_markers() {
        assert_eq!(counter_of("9."), 9);
        assert_eq!(counter_of("1.12."), 12);
        assert_eq!(counter_of("c)"), 3);
        assert_eq!(counter_of("(aa)"), 27);
        assert_eq!(counter_of("•"), 0);
    }
}
