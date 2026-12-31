//! PPTX -> the structured document (`crate::document`).
//!
//! Built from the one slide walker through `Source`, the same input the chunk
//! modes and markdown read — never from that markdown. Per slide: its title
//! (the first title placeholder with text) as a level-1 heading, then the rest
//! of the slide in drawing order, then its SmartArt and charts as `drawing`
//! blocks, as both outputs append them. Slide-level facts (hidden, section,
//! notes) are `annotations.slides`.
//!
//! A paragraph is a list item exactly when markdown lists it: it has a bullet,
//! or sits outside a title and does not turn its bullet off. Spans are runs
//! merged by (bold, italic, link) — what markdown wraps — and kept only when
//! one carries formatting or a link.

use crate::formats::zip_limits::Pictures;
use std::collections::HashMap;

use crate::document::{
    Block, Cell, Common, Document, ListItem, Location, Row, Slide as SlideRecord, Span, SCHEMA,
};

use super::archive::PptxArchive;
use super::slide_walk::{Item, Para};
use super::source::{Needs, Slide, Source};

pub(crate) fn document_from_bytes(bytes: &[u8]) -> Result<Document, String> {
    let mut archive = crate::formats::zip_limits::open(
        std::io::Cursor::new(bytes.to_vec()),
        "Not a valid PPTX zip",
    )?;
    let src = Source::from_archive(&mut archive, Needs::MarkdownImages)?;
    let metadata = crate::formats::opc_props::read(&mut archive);
    let mut section_of: HashMap<usize, &str> = HashMap::new();
    for (name, numbers) in &src.sections {
        for n in numbers {
            section_of.entry(*n).or_insert(name.trim());
        }
    }
    let contents = src.slide_contents();
    let mut b = Builder {
        out: Vec::new(),
        next: 0,
        pictures: Pictures::default(),
    };
    let mut slides = Vec::with_capacity(src.slides.len());
    // The section of the slide before: a long name is whole on a section's
    // first slide only.
    let mut last_section = None;
    for (s, (_, content)) in src.slides.iter().zip(contents) {
        b.slide(s, Some(&mut archive));
        slides.push(SlideRecord {
            number: s.number as u32,
            title: content.title,
            hidden: s.walked.hidden,
            section: {
                let name = section_of.get(&s.number).copied();
                let again = name == std::mem::replace(&mut last_section, name);
                name.map(|n| match again {
                    true => crate::shared::label(n),
                    false => n.to_string(),
                })
            },
            notes: content.notes_text,
        });
    }
    let mut doc = Document {
        schema: SCHEMA.into(),
        format: "pptx".into(),
        metadata,
        pagination: None,
        blocks: b.out,
        annotations: Default::default(),
    };
    doc.annotations.slides = slides;
    Ok(doc)
}

struct Builder {
    out: Vec<Block>,
    next: usize,
    pictures: Pictures,
}

/// Which top-level block (`get_json`'s id) holds each piece of a slide.
#[derive(Default, Clone)]
pub(super) struct Owners {
    /// Per walker item: a shape's paragraphs, a table's one id, else empty.
    pub items: Vec<Vec<usize>>,
    pub diagrams: Vec<usize>,
    pub charts: Vec<usize>,
}

/// The owners `get_json` gives a file's slides.
pub(super) fn owners(src: &Source) -> Vec<Owners> {
    let mut b = Builder {
        out: Vec::new(),
        next: 0,
        pictures: Pictures::default(),
    };
    src.slides.iter().map(|s| b.slide(s, None)).collect()
}

/// Runs merged by (bold, italic, link URL), kept only when one is formatted
/// or the shape is hidden.
fn spans_of(p: &Para, links: &HashMap<String, String>, hidden: bool) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for r in &p.runs {
        let link = r.link_rid.as_ref().and_then(|id| links.get(id)).cloned();
        match out.last_mut() {
            Some(l) if (l.bold, l.italic, &l.link) == (r.bold, r.italic, &link) => {
                l.text.push_str(&r.text)
            }
            _ => out.push(Span {
                text: r.text.clone(),
                bold: r.bold,
                italic: r.italic,
                link,
                hidden,
                ..Span::default()
            }),
        }
    }
    if out.iter().all(Span::is_plain) {
        out.clear();
    }
    out
}

impl Builder {
    fn common(&mut self, slide: usize, shape: Option<u32>, path: &[usize]) -> Common {
        let id = self.next;
        self.next += 1;
        Common {
            id,
            heading_path: path.to_vec(),
            location: Location {
                slide: Some(slide as u32),
                shape,
                ..Location::default()
            },
            ..Common::default()
        }
    }

    fn slide(&mut self, s: &Slide, mut archive: Option<&mut PptxArchive>) -> Owners {
        let mut owners = Owners {
            items: vec![Vec::new(); s.walked.items.len()],
            ..Owners::default()
        };
        let n = s.number;
        let title_at = s.walked.items.iter().position(
            |it| matches!(it, Item::Shape { is_title: true, paras, .. } if !paras.is_empty()),
        );
        let mut path = Vec::new();
        if let Some(Item::Shape { paras, hidden, .. }) = title_at.map(|i| &s.walked.items[i]) {
            let shape = s.walked.items[..=title_at.unwrap()]
                .iter()
                .filter(|it| matches!(it, Item::Shape { .. }))
                .count();
            let common = self.common(n, Some(shape as u32), &[]);
            path.push(common.id);
            owners.items[title_at.unwrap()] = vec![common.id; paras.len()];
            // One heading for the title's paragraphs: one line each, and a
            // "\n" span between their spans.
            let text = paras.iter().map(Para::plain).collect::<Vec<_>>().join("\n");
            let mut spans: Vec<Span> = Vec::new();
            for (i, p) in paras.iter().enumerate() {
                if i > 0 {
                    spans.push(Span {
                        text: "\n".into(),
                        ..Span::default()
                    });
                }
                let mut own = spans_of(p, &s.links, *hidden);
                if own.is_empty() {
                    own.push(Span {
                        text: p.runs.iter().map(|r| r.text.as_str()).collect(),
                        ..Span::default()
                    });
                }
                spans.extend(own);
            }
            if spans.iter().all(Span::is_plain) {
                spans.clear();
            }
            self.out.push(Block::Heading {
                common,
                level: 1,
                text,
                spans,
                numbering: None,
            });
        }

        let mut shape = 0u32;
        for (i, item) in s.walked.items.iter().enumerate() {
            match item {
                Item::Shape {
                    is_title,
                    paras,
                    hidden,
                } => {
                    shape += 1;
                    if Some(i) != title_at {
                        let spans = |p: &Para| spans_of(p, &s.links, *hidden);
                        owners.items[i] = self.shape(n, shape, *is_title, paras, spans, &path);
                    }
                }
                Item::Table {
                    rows,
                    first_row,
                    hidden,
                } if !rows.is_empty() => {
                    let common = self.common(n, None, &path);
                    owners.items[i] = vec![common.id];
                    let rows = rows
                        .iter()
                        .enumerate()
                        .map(|(r, cells)| Row {
                            before: 0,
                            cells: cells
                                .iter()
                                .filter(|c| !c.h_merge && !c.v_merge)
                                .map(|c| Cell {
                                    hidden: *hidden,
                                    text: c.text.clone(),
                                    kind: None,
                                    colspan: c.grid_span.max(1),
                                    rowspan: c.row_span.max(1),
                                    value: None,
                                    blocks: Vec::new(),
                                })
                                .collect(),
                            header: r == 0 && *first_row,
                        })
                        .collect();
                    self.out.push(Block::Table { common, rows });
                }
                Item::Table { .. } => {}
                Item::Picture { alt, rid } => {
                    let name = rid.as_deref().zip(archive.as_mut()).and_then(|(r, a)| {
                        Source::image_of(a, s, r, &mut self.pictures, &mut Vec::new())
                    });
                    let common = self.common(n, None, &path);
                    self.out.push(Block::Image {
                        common,
                        alt: alt.clone(),
                        name,
                    });
                }
                Item::Background { rid } => {
                    let name = archive.as_mut().and_then(|a| {
                        Source::image_of(a, s, rid, &mut self.pictures, &mut Vec::new())
                    });
                    let common = self.common(n, None, &path);
                    self.out.push(Block::Image {
                        common,
                        alt: None,
                        name,
                    });
                }
            }
        }

        let diagrams = s.diagrams.iter().zip(&s.hidden_diagrams);
        for (paras, &hidden) in diagrams.filter(|(d, _)| !d.is_empty()) {
            let common = self.common(n, None, &path);
            owners.diagrams.push(common.id);
            let blocks = paras
                .iter()
                .map(|t| self.text_block(n, t, hidden, &path))
                .collect();
            self.out.push(Block::Drawing {
                common,
                alt: None,
                object: None,
                blocks,
                shape: false,
            });
        }
        let charts = s.chart_titles.iter().zip(&s.charts);
        for ((titles, rows), &hidden) in charts.zip(&s.hidden_charts) {
            let common = self.common(n, None, &path);
            owners.charts.push(common.id);
            let mut blocks: Vec<Block> = titles
                .iter()
                .map(|t| self.text_block(n, t, hidden, &path))
                .collect();
            blocks.push(Block::Table {
                common: self.common(n, None, &path),
                rows: rows
                    .iter()
                    .enumerate()
                    .map(|(r, cells)| Row {
                        before: 0,
                        cells: cells
                            .iter()
                            .map(|t| Cell {
                                hidden,
                                text: t.clone(),
                                kind: None,
                                colspan: 1,
                                rowspan: 1,
                                value: None,
                                blocks: Vec::new(),
                            })
                            .collect(),
                        header: r == 0,
                    })
                    .collect(),
            });
            self.out.push(Block::Drawing {
                common,
                alt: None,
                object: None,
                blocks,
                shape: false,
            });
        }
        owners
    }

    /// One line of a diagram or a chart's titles.
    fn text_block(&mut self, n: usize, text: &str, hidden: bool, path: &[usize]) -> Block {
        Block::Paragraph {
            common: self.common(n, None, path),
            text: text.to_string(),
            spans: hidden
                .then(|| Span {
                    text: text.to_string(),
                    hidden,
                    ..Span::default()
                })
                .into_iter()
                .collect(),
        }
    }

    /// A shape's paragraphs: consecutive list items of one kind form a list.
    fn shape(
        &mut self,
        n: usize,
        shape: u32,
        is_title: bool,
        paras: &[Para],
        spans_of: impl Fn(&Para) -> Vec<Span>,
        path: &[usize],
    ) -> Vec<usize> {
        let mut own = Vec::with_capacity(paras.len());
        let mut open_list = false;
        let mut values = crate::formats::md::list::MarkerValues::default();
        for p in paras {
            let text = p.plain();
            let spans = spans_of(p);
            if !(p.has_bullet || (!is_title && !p.explicit_none)) {
                open_list = false;
                let common = self.common(n, Some(shape), path);
                own.push(common.id);
                self.out.push(Block::Paragraph {
                    common,
                    text,
                    spans,
                });
                continue;
            }
            let ordered = p.numbered;
            if !(open_list
                && matches!(self.out.last(), Some(Block::List { ordered: o, .. }) if *o == ordered))
            {
                let common = self.common(n, Some(shape), path);
                self.out.push(Block::List {
                    common,
                    ordered,
                    items: Vec::new(),
                });
                values = Default::default();
            }
            open_list = true;
            own.extend(self.out.last().map(|l| l.common().id));
            let common = self.common(n, Some(shape), path);
            if let Some(Block::List { items, .. }) = self.out.last_mut() {
                items.push(ListItem {
                    level: p.level as u32,
                    text,
                    number: values.said(
                        p.level,
                        p.marker.as_deref().filter(|_| ordered),
                        p.number.filter(|_| ordered),
                    ),
                    marker: p.marker.clone(),
                    spans,
                    common,
                });
            }
        }
        own
    }
}
