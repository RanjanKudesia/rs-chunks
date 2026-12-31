//! A PowerPoint structured document -> the `Source` every chunk mode and the
//! markdown renderer read: the inverse of `json.rs`, so `chunk_document` and
//! `render_markdown` on an unedited document equal the file's output.
//!
//! Per slide (`annotations.slides`, then any other slide a block names):
//! a heading becomes a title shape (one paragraph per line); paragraphs and
//! lists with the same `location.shape` become one shape again, which is what
//! the chunk modes join; a list item has a bullet, a paragraph refuses one, so
//! markdown classifies each as it did; tables get their covered cells back;
//! a `drawing` holding a table is a chart, one holding paragraphs SmartArt.
//! Links get relationship ids of their own, resolved through `links`.

use std::collections::HashMap;

use crate::document::{Block, Document, Row, Span};
use crate::list_number::own_text;

use super::json::Owners;
use super::slide_walk::{Cell, Item, Para, Run, Walked};
use super::source::{Slide, Source};

pub(super) fn source(doc: &Document) -> Source {
    let mut order: Vec<usize> = doc
        .annotations
        .slides
        .iter()
        .map(|s| s.number as usize)
        .collect();
    // One slide per number, however often an edited document lists it.
    let mut seen = std::collections::HashSet::new();
    order.retain(|n| seen.insert(*n));
    let mut current = order.first().copied().unwrap_or(1);
    let mut per_slide: HashMap<usize, Vec<&Block>> = HashMap::new();
    for b in &doc.blocks {
        if let Some(n) = b.common().location.slide {
            current = n as usize;
        }
        if !order.contains(&current) {
            order.push(current);
        }
        per_slide.entry(current).or_default().push(b);
    }

    let records: HashMap<usize, &crate::document::Slide> = doc
        .annotations
        .slides
        .iter()
        .map(|s| (s.number as usize, s))
        .collect();
    let mut sections: Vec<(String, Vec<usize>)> = Vec::new();
    let mut slides = Vec::with_capacity(order.len());
    for n in order {
        let rec = records.get(&n);
        if let Some(name) = rec.and_then(|r| r.section.clone()) {
            match sections.last_mut() {
                Some((last, nums)) if *last == name || crate::shared::label(last) == name => {
                    nums.push(n)
                }
                _ => sections.push((name, vec![n])),
            }
        }
        let mut s = slide(n, per_slide.get(&n).map(Vec::as_slice).unwrap_or_default());
        s.walked.hidden = rec.is_some_and(|r| r.hidden);
        s.notes = rec.and_then(|r| r.notes.as_deref()).map(|text| Walked {
            items: vec![Item::Shape {
                hidden: false,
                is_title: false,
                paras: text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(plain_para)
                    .collect(),
            }],
            ..Walked::default()
        });
        slides.push(s);
    }
    Source {
        slides,
        sections,
        title: doc.metadata.title.clone(),
    }
}

/// The shape being rebuilt: its number, its paragraphs, whether it is hidden.
type Shape = (Option<u32>, Vec<Para>, bool);

fn any_hidden(spans: &[Span]) -> bool {
    spans.iter().any(|s| s.hidden)
}

fn plain_para(text: &str) -> Para {
    Para {
        runs: vec![Run {
            text: own_text(text).into_owned(),
            ..Run::default()
        }],
        ..Para::default()
    }
}

/// A paragraph's runs: its spans, links given an id in `links`; else its text.
fn runs(text: &str, spans: &[Span], links: &mut HashMap<String, String>) -> Vec<Run> {
    if spans.is_empty() {
        return vec![Run {
            text: own_text(text).into_owned(),
            ..Run::default()
        }];
    }
    spans
        .iter()
        .map(|s| {
            let link_rid = s.link.as_ref().map(|url| {
                let id = format!("rId{}", links.len() + 1);
                links.insert(id.clone(), url.clone());
                id
            });
            Run {
                text: own_text(&s.text).into_owned(),
                bold: s.bold,
                italic: s.italic,
                link_rid,
            }
        })
        .collect()
}

fn slide(number: usize, blocks: &[&Block]) -> Slide {
    let mut links = HashMap::new();
    let mut w = Walked::default();
    let (mut diagrams, mut charts) = (Vec::new(), Vec::new());
    let (mut hidden_diagrams, mut hidden_charts) = (Vec::new(), Vec::new());
    let mut chart_titles = Vec::new();
    // The shape being rebuilt.
    let mut shape: Option<Shape> = None;
    let mut titles: Vec<Item> = Vec::new();
    // Ids beside what they own: titles, then items, as they are put together.
    let (mut title_ids, mut owners, mut shape_ids) = (Vec::new(), Owners::default(), Vec::new());

    fn flush(shape: &mut Option<Shape>, w: &mut Walked, ids: &mut Vec<usize>, owners: &mut Owners) {
        if let Some((_, paras, hidden)) = shape.take() {
            owners.items.push(std::mem::take(ids));
            w.items.push(Item::Shape {
                hidden,
                is_title: false,
                paras,
            });
        }
    }

    for b in blocks {
        let at = b.common().location.shape;
        let id = b.common().id;
        let mut push_para = |p: Para, hidden: bool, shape: &mut Option<Shape>, w: &mut Walked| {
            match shape {
                Some((k, paras, h)) if at.is_some() && *k == at => {
                    paras.push(p);
                    *h |= hidden;
                }
                _ => {
                    flush(shape, w, &mut shape_ids, &mut owners);
                    *shape = Some((at, vec![p], hidden));
                }
            }
            shape_ids.push(id);
        };
        match b {
            Block::Heading { text, spans, .. } => {
                let paras = title_paras(text, spans, &mut links);
                title_ids.push(vec![id; paras.len()]);
                titles.push(Item::Shape {
                    hidden: any_hidden(spans),
                    is_title: true,
                    paras,
                });
            }
            Block::Paragraph { text, spans, .. } => {
                let p = Para {
                    runs: runs(text, spans, &mut links),
                    explicit_none: true,
                    ..Para::default()
                };
                push_para(p, any_hidden(spans), &mut shape, &mut w);
            }
            Block::List { ordered, items, .. } => {
                let mut values = crate::formats::md::list::MarkerValues::default();
                for it in items {
                    let marker = it.marker.clone().filter(|_| *ordered);
                    let level = it.level.min(u8::MAX as u32) as u8;
                    let said = it.number.filter(|_| *ordered);
                    let number = values.of(level, marker.as_deref(), said);
                    let p = Para {
                        marker,
                        number,
                        auto: None,
                        runs: runs(&it.text, &it.spans, &mut links),
                        level,
                        has_bullet: true,
                        numbered: *ordered,
                        explicit_none: false,
                    };
                    push_para(p, any_hidden(&it.spans), &mut shape, &mut w);
                }
            }
            Block::Table { rows, .. } => {
                flush(&mut shape, &mut w, &mut shape_ids, &mut owners);
                owners.items.push(vec![id]);
                w.items.push(Item::Table {
                    rows: grid(rows),
                    first_row: rows.first().is_some_and(|r| r.header),
                    hidden: rows.iter().flat_map(|r| &r.cells).any(|c| c.hidden),
                });
            }
            Block::Image { alt, name, .. } => {
                flush(&mut shape, &mut w, &mut shape_ids, &mut owners);
                owners.items.push(Vec::new());
                w.items.push(Item::Picture {
                    alt: alt.clone(),
                    rid: name.clone(),
                });
            }
            Block::Drawing { blocks, .. } => {
                flush(&mut shape, &mut w, &mut shape_ids, &mut owners);
                for inner in blocks {
                    if let Block::Table { rows, .. } = inner {
                        owners.charts.push(id);
                        hidden_charts.push(rows.iter().flat_map(|r| &r.cells).any(|c| c.hidden));
                        charts.push(
                            rows.iter()
                                .map(|r| r.cells.iter().map(|c| c.text.clone()).collect())
                                .collect(),
                        );
                    }
                }
                let texts: Vec<String> = blocks
                    .iter()
                    .filter_map(|b| match b {
                        Block::Paragraph { text, .. } => Some(text.clone()),
                        _ => None,
                    })
                    .collect();
                if blocks.iter().any(|b| matches!(b, Block::Table { .. })) {
                    chart_titles.push(texts);
                } else if !texts.is_empty() {
                    owners.diagrams.push(id);
                    diagrams.push(texts);
                    hidden_diagrams.push(
                        blocks.iter().any(
                            |b| matches!(b, Block::Paragraph { spans, .. } if any_hidden(spans)),
                        ),
                    );
                }
            }
            // ponytail: kinds a PowerPoint document never holds are skipped.
            _ => {}
        }
    }
    flush(&mut shape, &mut w, &mut shape_ids, &mut owners);
    title_ids.append(&mut owners.items);
    owners.items = title_ids;
    titles.append(&mut w.items);
    w.items = titles;
    Slide {
        owners: Some(owners),
        number,
        walked: w,
        diagrams,
        charts,
        chart_titles,
        hidden_diagrams,
        hidden_charts,
        notes: None,
        links,
        images: HashMap::new(),
    }
}

/// A heading's lines, each a paragraph; its spans split at the "\n" spans the
/// builder put between them.
fn title_paras(text: &str, spans: &[Span], links: &mut HashMap<String, String>) -> Vec<Para> {
    let lines: Vec<&str> = text.split('\n').collect();
    let groups: Vec<&[Span]> = spans.split(|s| s.text == "\n" && s.is_plain()).collect();
    if spans.is_empty() || groups.len() != lines.len() {
        return lines.into_iter().map(plain_para).collect();
    }
    groups
        .into_iter()
        .map(|g| Para {
            runs: runs("", g, links),
            ..Para::default()
        })
        .collect()
}

/// The table grid back: each anchor's `colspan - 1` cells to its right and
/// `rowspan - 1` cells below are covered (`hMerge` / `vMerge`) and empty.
fn grid(rows: &[Row]) -> Vec<Vec<Cell>> {
    let covered = |h: bool| Cell {
        h_merge: h,
        v_merge: !h,
        grid_span: 1,
        row_span: 1,
        ..Cell::default()
    };
    let mut below: Vec<u32> = Vec::new();
    rows.iter()
        .map(|row| {
            let mut out = Vec::new();
            let mut cells = row.cells.iter();
            let mut col = 0;
            loop {
                if below.get(col).is_some_and(|&n| n > 0) {
                    below[col] -= 1;
                    out.push(covered(false));
                    col += 1;
                    continue;
                }
                let Some(c) = cells.next() else { break };
                // The JSON may come from anywhere: a span is bounded here too.
                let colspan = c.colspan.clamp(1, super::slide_walk::MAX_COLUMNS);
                let span = colspan as usize;
                if below.len() < col + span {
                    below.resize(col + span, 0);
                }
                out.push(Cell {
                    text: c.text.clone(),
                    grid_span: colspan,
                    row_span: c.rowspan.max(1),
                    ..Cell::default()
                });
                out.extend((1..span).map(|_| covered(true)));
                below[col..col + span].fill(c.rowspan.max(1) - 1);
                col += span;
            }
            out
        })
        .collect()
}

#[cfg(test)]
mod span_tests {
    use crate::document::{Cell, Row};

    /// A span in hand-written JSON cannot size an allocation.
    #[test]
    fn a_huge_colspan_is_bounded() {
        let row = Row {
            before: 0,
            cells: vec![Cell {
                hidden: false,
                text: "x".into(),
                kind: None,
                colspan: u32::MAX,
                rowspan: u32::MAX,
                value: None,
                blocks: Vec::new(),
            }],
            header: false,
        };
        assert_eq!(super::grid(&[row])[0].len(), 75);
    }
}
