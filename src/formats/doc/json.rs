//! `.doc` / `.ppt` -> the structured document (`crate::document`), from the
//! paragraphs every mode and the markdown read (`DocParagraph`), and back.
//!
//! - heading -> `heading`; normal -> `paragraph`; consecutive list items ->
//!   one `list` (level = list depth); a table -> `table` (cells parsed from
//!   the engine's pipe table, whose text is also the block's `source`);
//!   a page break -> `page_break`.
//! - `.doc`: `location.page` (the hard-page ordinal, from 1). `.ppt`:
//!   `location.slide`, and `annotations.slides` one record per live slide.
//! - `metadata.custom.source`: the name the file was given, which every
//!   chunk reports as `source` (the path for `get_json(path)`).

use std::collections::HashMap;

use crate::document::{
    Annotations, Block, Cell, Common, Document, ListItem, Location, Note, Pagination, Row, Slide,
    Span, SCHEMA,
};

use super::notes as note_marks;

use super::tables::DocTable;
use super::text_extractor::{DocParagraph, ParagraphType, NOTES_LABEL};

/// `doc` with the file's OLE properties; `custom.source` outranks a
/// user-defined property of the same name.
pub(crate) fn with_properties(mut doc: Document, data: &[u8]) -> Document {
    let mut metadata = crate::formats::ole_props::read(data);
    metadata.custom.append(&mut doc.metadata.custom);
    doc.metadata = metadata;
    doc
}

pub(crate) fn document(
    paragraphs: &[DocParagraph],
    source: &str,
    format: &str,
    live_total: Option<usize>,
) -> Document {
    let ppt = format == "ppt";
    let mut out: Vec<Block> = Vec::new();
    let mut next = 0usize;
    let mut outline: Vec<(u32, usize)> = Vec::new();
    let mut in_list = false;
    let mut notes = std::collections::HashMap::new();
    let mut annotations = Annotations::default();
    let mut listed = Listed::default();
    for p in paragraphs {
        if p.notes {
            let text = p.content.trim_start_matches(NOTES_LABEL).to_string();
            notes.insert(p.page_index.map_or(0, |i| i as u32 + 1), text);
            in_list = false;
            continue;
        }
        let location = match p.page_index {
            Some(i) if ppt => Location {
                slide: Some(i as u32 + 1),
                ..Location::default()
            },
            Some(i) => Location {
                page: Some(i as u32 + 1),
                ..Location::default()
            },
            None => Location::default(),
        };
        let level = p.heading_level.unwrap_or(0) as u32;
        if matches!(p.paragraph_type, ParagraphType::Heading(_)) {
            while outline.last().is_some_and(|&(l, _)| l >= level) {
                outline.pop();
            }
        }
        let path: Vec<usize> = outline.iter().map(|&(_, id)| id).collect();
        let mut common = |source: Option<String>| {
            next += 1;
            Common {
                id: next - 1,
                heading_path: path.clone(),
                location: location.clone(),
                source,
                ..Common::default()
            }
        };
        let was_list = std::mem::replace(&mut in_list, p.paragraph_type == ParagraphType::ListItem);
        match &p.paragraph_type {
            ParagraphType::ListItem => {
                let level = p.list_level.unwrap_or(0) as u32;
                if !was_list {
                    out.push(Block::List {
                        common: common(None),
                        ordered: false,
                        items: Vec::new(),
                    });
                }
                let item = ListItem {
                    number: None,
                    level,
                    text: p.content.clone(),
                    marker: p.number.clone(),
                    spans: hidden_span(p),
                    common: common(None),
                };
                if let Some(Block::List { items, ordered, .. }) = out.last_mut() {
                    *ordered |= item.marker.is_some();
                    items.push(item);
                }
            }
            ParagraphType::Heading(l) => {
                let common = common(None);
                outline.push((level, common.id));
                out.push(Block::Heading {
                    common,
                    level: *l as u32,
                    text: p.content.clone(),
                    spans: hidden_span(p),
                    numbering: p.number.clone(),
                });
            }
            ParagraphType::Table => {
                let rows = match &p.table_rows {
                    Some(rows) => rows
                        .iter()
                        .enumerate()
                        .map(|(i, r)| Row {
                            before: 0,
                            cells: r.iter().map(|t| cell(t)).collect(),
                            header: i == 0 && rows.len() > 1,
                        })
                        .collect(),
                    None => rows_of(&p.content),
                };
                out.push(Block::Table {
                    common: common(Some(p.content.clone())),
                    rows,
                })
            }
            ParagraphType::PageBreak => out.push(Block::PageBreak {
                common: common(None),
            }),
            ParagraphType::Normal => out.push(Block::Paragraph {
                common: common(None),
                text: p.content.clone(),
                spans: hidden_span(p),
            }),
        }
        if !p.marks.is_empty() {
            annotate(&mut out, p, &mut annotations, &mut listed);
        }
    }
    number_notes(&mut annotations);
    let mut doc = Document {
        schema: SCHEMA.into(),
        format: format.into(),
        metadata: Default::default(),
        // A binary `.doc` declares only the breaks its author forced.
        pagination: paragraphs
            .iter()
            .filter_map(|p| p.page_index)
            .max()
            .filter(|_| !ppt)
            .map(|last| Pagination {
                basis: "breaks".into(),
                pages: last as u32 + 1,
                estimated: true,
            }),
        blocks: out,
        annotations,
    };
    doc.metadata
        .custom
        .insert("source".into(), crate::shared::file_name(source).into());
    if ppt {
        doc.annotations.slides = (1..=live_total.unwrap_or(0) as u32)
            .map(|number| Slide {
                number,
                notes: notes.remove(&number),
                ..Slide::default()
            })
            .collect();
    }
    doc
}

/// The one span that says a paragraph is hidden.
fn hidden_span(p: &DocParagraph) -> Vec<Span> {
    let span = || Span {
        text: p.content.clone(),
        hidden: true,
        ..Span::default()
    };
    p.hidden.then(span).into_iter().collect()
}

/// Where each note id is in [`Annotations`]' footnotes and endnotes.
type Listed = [HashMap<String, usize>; 2];

/// Put the marks of `p`, the paragraph last pushed, on its block (or list
/// item) and record each note it refers to.
fn annotate(
    out: &mut [Block],
    p: &DocParagraph,
    annotations: &mut Annotations,
    listed: &mut Listed,
) {
    let common = match out.last_mut() {
        Some(Block::List { items, .. }) if p.paragraph_type == ParagraphType::ListItem => {
            match items.last_mut() {
                Some(item) => &mut item.common,
                None => return,
            }
        }
        Some(block) => block.common_mut(),
        None => return,
    };
    let definition = note_marks::definition(&p.marks).is_some();
    for (i, (at, label)) in p.marks.iter().enumerate() {
        let Some(id) = label.strip_prefix("[^") else {
            continue;
        };
        let id = id.split(']').next().unwrap_or(id);
        let [foot, end] = &mut *listed;
        let (ids, list, listed, id) = match id.strip_prefix('e') {
            Some(id) => (&mut common.endnotes, &mut annotations.endnotes, end, id),
            None => (&mut common.footnotes, &mut annotations.footnotes, foot, id),
        };
        ids.push(id.to_string());
        let n = *listed.entry(id.to_string()).or_insert_with(|| {
            list.push(Note {
                hidden: false,
                id: id.to_string(),
                text: String::new(),
                block: None,
                offset: None,
            });
            list.len() - 1
        });
        if definition && i == 0 {
            list[n].text = p.content.clone();
        } else {
            list[n].block = Some(common.id);
            list[n].offset = Some(*at);
        }
    }
}

/// Notes are listed by their number, whichever was met first.
fn number_notes(a: &mut Annotations) {
    for list in [&mut a.footnotes, &mut a.endnotes] {
        list.sort_by_key(|n| n.id.parse::<usize>().unwrap_or(usize::MAX));
    }
}

/// The marks of the block `c`: a reference where the note says, a definition
/// label where the note is referred to from elsewhere (or nowhere).
fn marks_of(c: &Common, notes: &[HashMap<&str, &Note>; 2]) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    for (ids, notes, e) in [(&c.footnotes, &notes[0], ""), (&c.endnotes, &notes[1], "e")] {
        for id in ids {
            let Some(note) = notes.get(id.as_str()) else {
                continue;
            };
            out.push(match note.block == Some(c.id) {
                true => (note.offset.unwrap_or(usize::MAX), format!("[^{e}{id}]")),
                false => (0, format!("[^{e}{id}]: ")),
            });
        }
    }
    // A definition label comes first.
    out.sort_by_key(|(at, label)| (*at, !label.ends_with(": ")));
    out
}

fn cell(t: &str) -> Cell {
    Cell {
        hidden: false,
        text: t.to_string(),
        kind: None,
        colspan: 1,
        rowspan: 1,
        value: None,
        blocks: Vec::new(),
    }
}

/// The cells of the engine's pipe table (`| a | b |`, `\|` escaped, one
/// `| --- |` row under the header).
fn rows_of(markdown: &str) -> Vec<Row> {
    markdown
        .lines()
        .enumerate()
        .filter(|(i, l)| !(*i == 1 && l.split('|').all(|c| matches!(c.trim(), "" | "---"))))
        .map(|(i, l)| {
            let inner = l
                .strip_prefix("| ")
                .unwrap_or(l)
                .strip_suffix(" |")
                .unwrap_or(l);
            let mut cells = Vec::new();
            let mut cell = String::new();
            let mut chars = inner.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '\\' && chars.peek() == Some(&'|') {
                    cell.push('|');
                    chars.next();
                } else if c == ' ' && chars.peek() == Some(&'|') && inner_sep(&mut chars) {
                    cells.push(std::mem::take(&mut cell));
                } else {
                    cell.push(c);
                }
            }
            cells.push(cell);
            Row {
                before: 0,
                cells: cells
                    .into_iter()
                    .map(|t| Cell {
                        hidden: false,
                        text: t,
                        kind: None,
                        colspan: 1,
                        rowspan: 1,
                        value: None,
                        blocks: Vec::new(),
                    })
                    .collect(),
                header: i == 0 && markdown.lines().count() > 1,
            }
        })
        .collect()
}

/// At `" | "` (the space already read): consume `"| "` and say so.
fn inner_sep(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> bool {
    let mut look = chars.clone();
    if look.next() == Some('|') && look.next() == Some(' ') {
        chars.next();
        chars.next();
        true
    } else {
        false
    }
}

/// The paragraphs (and, for `.ppt`, the live slide count) a document stands
/// for, and the `source` name its chunks report.
pub(crate) fn paragraphs(doc: &Document) -> (Vec<DocParagraph>, Option<usize>, String) {
    let ppt = doc.format == "ppt";
    let mut out = Vec::new();
    // Each slide's notes go back after its blocks, before its page break.
    let mut notes: std::collections::BTreeMap<u32, &str> = doc
        .annotations
        .slides
        .iter()
        .filter(|_| ppt)
        .filter_map(|s| Some((s.number, s.notes.as_deref()?)))
        .collect();
    let mut take_notes = |out: &mut Vec<DocParagraph>, before: u32| {
        while notes.first_key_value().is_some_and(|(&n, _)| n < before) {
            if let Some((n, text)) = notes.pop_first() {
                out.push(DocParagraph::notes(
                    text,
                    Some(n.saturating_sub(1) as usize),
                ));
            }
        }
    };
    let index = [&doc.annotations.footnotes, &doc.annotations.endnotes].map(|list| {
        list.iter()
            .map(|n| (n.id.as_str(), n))
            .collect::<HashMap<_, _>>()
    });
    for b in &doc.blocks {
        let c = b.common();
        if let Some(n) = c.location.slide.filter(|_| ppt) {
            let end = matches!(b, Block::PageBreak { .. });
            take_notes(&mut out, n.saturating_add(u32::from(end)));
        }
        let page_index = if ppt {
            c.location.slide
        } else {
            c.location.page
        }
        .map(|n| n.saturating_sub(1) as usize);
        let para = |content: String, paragraph_type: ParagraphType| DocParagraph {
            block: Some(c.id),
            ..DocParagraph::plain(content, paragraph_type, page_index)
        };
        match b {
            Block::Heading {
                level,
                text,
                spans,
                numbering,
                ..
            } => out.push(DocParagraph {
                number: numbering.clone(),
                hidden: spans.iter().any(|s| s.hidden),
                ..para(
                    text.clone(),
                    ParagraphType::Heading((*level).min(u8::MAX as u32) as u8),
                )
            }),
            Block::Paragraph { text, spans, .. } => out.push(DocParagraph {
                hidden: spans.iter().any(|s| s.hidden),
                ..para(text.clone(), ParagraphType::Normal)
            }),
            Block::PageBreak { .. } => out.push(para(String::new(), ParagraphType::PageBreak)),
            Block::List { items, ordered, .. } => {
                for it in items {
                    let page_index = if ppt {
                        it.common.location.slide
                    } else {
                        it.common.location.page
                    }
                    .map(|n| n.saturating_sub(1) as usize);
                    let mut p =
                        DocParagraph::plain(it.text.clone(), ParagraphType::ListItem, page_index);
                    p.block = Some(c.id);
                    p.list_level = Some(it.level.min(u8::MAX as u32) as u8);
                    p.number = it.marker.clone().filter(|_| *ordered);
                    p.hidden = it.spans.iter().any(|s| s.hidden);
                    p.marks = marks_of(&it.common, &index);
                    out.push(p);
                }
            }
            Block::Table { rows, .. } => {
                let cells: Vec<Vec<String>> = rows
                    .iter()
                    .map(|r| r.cells.iter().map(|c| c.text.clone()).collect())
                    .collect();
                let content = c.source.clone().unwrap_or_else(|| {
                    DocTable {
                        rows: cells.clone(),
                    }
                    .to_markdown()
                });
                let mut p = para(content, ParagraphType::Table);
                p.table = Some(
                    DocTable {
                        rows: cells.clone(),
                    }
                    .shape(),
                );
                p.table_rows = Some(cells);
                out.push(p);
            }
            _ => {}
        }
        if !matches!(b, Block::List { .. }) {
            let marks = marks_of(c, &index);
            if let Some(p) = out.last_mut().filter(|p| p.block == Some(c.id)) {
                p.marks = marks;
            }
        }
    }
    take_notes(&mut out, u32::MAX);
    let live_total =
        (ppt && !doc.annotations.slides.is_empty()).then_some(doc.annotations.slides.len());
    let source = doc
        .metadata
        .custom
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    (out, live_total, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Time in proportion to the notes, not to their square. The limit is for
    /// release builds.
    #[test]
    fn many_notes_are_listed_in_time() {
        let mut out = vec![Block::Paragraph {
            common: Common::default(),
            text: "x".into(),
            spans: Vec::new(),
        }];
        let mut p = DocParagraph::plain("x".into(), ParagraphType::Normal, None);
        let (mut annotations, mut listed) = (Annotations::default(), Listed::default());
        let t = std::time::Instant::now();
        for n in 0..100_000 {
            p.marks = vec![(1, format!("[^{n}]"))];
            annotate(&mut out, &p, &mut annotations, &mut listed);
        }
        println!("doc notes: {:?}", t.elapsed());
        assert!(cfg!(debug_assertions) || t.elapsed().as_secs() < 5);
        assert_eq!(annotations.footnotes.len(), 100_000);
    }
}
