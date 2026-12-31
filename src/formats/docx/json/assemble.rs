//! Walker blocks -> the JSON document's blocks.
//!
//! Text comes from the verbatim spans, never from `DocxBlock.text` (which is
//! space-joined and carries markdown emphasis markers). Every block, list item
//! and nested table gets an id; `anchors` records which walker block became
//! which id, so notes and comments can point at the right place.

use std::collections::HashMap;

use crate::document::{Block, Common, Control, ListItem, Location, Span};
use crate::formats::md::list::MarkerValues;

use super::super::block_model::{docx_heading_level, DocxBlock, DocxBlockKind};
use super::super::rich::{Rich, RichSpan};
use super::super::styles::Styles;
use super::table;

pub(super) struct Ctx<'a> {
    pub styles: &'a Styles,
    /// Hyperlink relationship id -> URL.
    pub links: &'a HashMap<String, String>,
    /// Image relationship id -> extracted image name (as `list_images` names it).
    pub image_names: &'a HashMap<String, String>,
    /// Report `location.section` only when the document has several sections.
    pub multi_section: bool,
}

/// Which JSON id each walker block (by index) became.
pub(super) type Anchors = HashMap<usize, usize>;

fn span_of(s: &RichSpan, ctx: &Ctx) -> Span {
    let link = s
        .link_rid
        .as_ref()
        .and_then(|rid| ctx.links.get(rid).cloned())
        .or_else(|| s.link_url.clone())
        .or_else(|| s.link_anchor.as_ref().map(|a| format!("#{a}")));
    Span {
        hidden: s.hidden,
        text: s.text.clone(),
        bold: s.bold,
        italic: s.italic,
        underline: s.underline,
        strike: s.strike,
        superscript: s.superscript,
        subscript: s.subscript,
        code: false,
        link,
        field: s.field.clone(),
        ruby: s.ruby.clone(),
    }
}

/// Plain text and spans for a paragraph. Leading/trailing whitespace is
/// trimmed from the text AND the edge spans, so the two always agree; spans
/// are omitted when none carries formatting, a link, or a field.
fn text_and_spans(rich: Option<&Rich>, fallback: &str, ctx: &Ctx) -> (String, Vec<Span>) {
    let mut spans: Vec<Span> = rich
        .map(|r| r.spans.iter().map(|s| span_of(s, ctx)).collect())
        .unwrap_or_default();
    if spans.is_empty() {
        // ponytail: only an imported altChunk reaches here (no runs of its
        // own); its text is the importer's markdown, reported as-is.
        return (fallback.trim().to_string(), Vec::new());
    }
    // The spaces at each end may take more than one span.
    for s in &mut spans {
        s.text = s.text.trim_start().to_string();
        if !s.text.is_empty() {
            break;
        }
    }
    for s in spans.iter_mut().rev() {
        s.text = s.text.trim_end().to_string();
        if !s.text.is_empty() {
            break;
        }
    }
    spans.retain(|s| !s.text.is_empty());
    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
    if text.trim().is_empty() {
        // Nothing but spaces in differing formats: no text, as in chunks.
        return (fallback.trim().to_string(), Vec::new());
    }
    if spans.iter().all(Span::is_plain) {
        spans.clear();
    }
    (text, spans)
}

fn control_of(rich: Option<&Rich>) -> Option<Control> {
    rich.and_then(|r| r.control.as_ref()).map(|c| Control {
        kind: c.kind.clone(),
        tag: c.tag.clone(),
        label: c.alias.clone(),
        placeholder: c.placeholder,
    })
}

/// Where a block sits: its section (multi-section documents), its estimated
/// page (when the document has any page information), and its heading path.
/// Every block gets it through here, so no kind of block is left without.
fn place(id: usize, section: u32, page: Option<u32>, path: &[usize], ctx: &Ctx) -> Common {
    Common {
        id,
        heading_path: path.to_vec(),
        location: Location {
            section: ctx.multi_section.then_some(section),
            page,
            ..Location::default()
        },
        ..Common::default()
    }
}

fn common(b: &DocxBlock, id: usize, section: u32, path: &[usize], ctx: &Ctx) -> Common {
    let rich = b.rich.as_deref();
    Common {
        style: b
            .heading_style
            .as_deref()
            .map(|s| crate::shared::label(ctx.styles.name(s).unwrap_or(s))),
        bookmarks: rich.map(|r| r.bookmarks.clone()).unwrap_or_default(),
        footnotes: b.footnote_refs.clone(),
        endnotes: b.endnote_refs.clone(),
        comments: rich.map(|r| r.comments.clone()).unwrap_or_default(),
        control: control_of(rich),
        ..place(id, section, b.page, path, ctx)
    }
}

pub(super) fn build(blocks: &[DocxBlock], ctx: &Ctx) -> (Vec<Block>, Anchors) {
    let mut out: Vec<Block> = Vec::new();
    let mut anchors = Anchors::new();
    let mut next_id = 0usize;
    let mut values = MarkerValues::default();
    let mut section = 1u32;
    // Text-box content collects here and is flushed as one text_box block.
    // Its id is reserved when the box opens, so ids follow reading order.
    let mut boxed: Vec<Block> = Vec::new();
    let mut box_id: Option<(usize, Vec<usize>, Option<u32>)> = None;
    // Open headings, outermost first: (level, id). A heading closes every
    // open heading at its level or deeper. Headings inside text boxes are
    // not part of the outline (Word's navigation pane leaves them out too).
    let mut outline: Vec<(u32, usize)> = Vec::new();
    let path_of = |outline: &[(u32, usize)]| outline.iter().map(|&(_, id)| id).collect::<Vec<_>>();

    for (idx, b) in blocks.iter().enumerate() {
        let rich = b.rich.as_deref();
        // Line 2+ of a soft-broken paragraph: its first block's spans hold it.
        if b.continuation {
            continue;
        }
        let in_box = b.in_text_box;
        if !in_box && !boxed.is_empty() {
            let (id, path, page) = box_id.take().expect("reserved when the box opened");
            out.push(Block::TextBox {
                common: place(id, section, page, &path, ctx),
                blocks: std::mem::take(&mut boxed),
            });
        }
        if in_box && box_id.is_none() {
            box_id = Some((next_id, path_of(&outline), b.page));
            next_id += 1;
        }
        let page = b.page;
        let target = if in_box { &mut boxed } else { &mut out };

        if b.chart.as_ref().is_some_and(|c| c.follows) {
            continue;
        }
        match b.kind {
            _ if b.chart.is_some() => {
                if let Some(c) = &b.chart {
                    // After a section-ending paragraph, but of its section.
                    let section = section - u32::from(c.ends_section && !in_box);
                    let path = path_of(&outline);
                    let mut id = || {
                        next_id += 1;
                        next_id - 1
                    };
                    let drawing = place(id(), section, page, &path, ctx);
                    anchors.insert(idx, drawing.id);
                    let mut inner = Vec::new();
                    for text in &c.texts {
                        inner.push(Block::Paragraph {
                            common: place(id(), section, page, &path, ctx),
                            text: text.clone(),
                            spans: Vec::new(),
                        });
                    }
                    if !c.rows.is_empty() {
                        inner.push(Block::Table {
                            common: place(id(), section, page, &path, ctx),
                            rows: c.rows.clone(),
                        });
                    }
                    target.push(Block::Drawing {
                        common: drawing,
                        alt: c.alt.clone().filter(|a| !a.trim().is_empty()),
                        object: None,
                        blocks: inner,
                        shape: false,
                    });
                }
            }
            DocxBlockKind::Table => {
                if let Some(t) = rich.and_then(|r| r.table.as_ref()) {
                    anchors.insert(idx, next_id);
                    // Ids for everything it could nest, used or not (a cell
                    // covered by a merge nests nothing here), so the chunk
                    // modes can count them without the grid (`provenance`).
                    let reserved = next_id + 1 + (b.pictures + b.nested_tables) as usize;
                    let mut tb = table::build(t, &mut next_id, ctx.image_names);
                    next_id = reserved;
                    if let Block::Table { common, .. } = &mut tb {
                        *common = Common {
                            control: control_of(rich),
                            footnotes: b.footnote_refs.clone(),
                            endnotes: b.endnote_refs.clone(),
                            ..place(common.id, section, page, &path_of(&outline), ctx)
                        };
                    }
                    target.push(tb);
                }
            }
            DocxBlockKind::Paragraph => {
                let (text, spans) = text_and_spans(rich, &b.text, ctx);
                let level = docx_heading_level(b.heading_style.as_deref(), b.outline_level);
                if !text.is_empty() || b.kept_bare() {
                    let id = next_id;
                    anchors.insert(idx, id);
                    if let Some(level) = level.filter(|_| !text.is_empty()) {
                        if !in_box {
                            while outline.last().is_some_and(|&(l, _)| l >= level) {
                                outline.pop();
                            }
                        }
                        let c = common(b, id, section, &path_of(&outline), ctx);
                        if !in_box {
                            outline.push((level, id));
                        }
                        next_id += 1;
                        let numbering = b.shown_number().map(str::to_string);
                        target.push(Block::Heading {
                            common: c,
                            level,
                            text,
                            spans,
                            numbering,
                        });
                    } else if b.is_list {
                        let c = common(b, id, section, &path_of(&outline), ctx);
                        let lvl = b.list_level;
                        let marker = b.number.as_ref().and_then(|n| n.marker.clone());
                        let ordered = b.number.as_ref().is_some_and(|n| n.ordered);
                        let value = b.number.as_ref().and_then(|n| n.value);
                        let mut item = ListItem {
                            level: lvl as u32,
                            text,
                            number: values.said(lvl, marker.as_deref(), value),
                            marker,
                            spans,
                            common: c,
                        };
                        match target.last_mut() {
                            Some(Block::List {
                                ordered: o, items, ..
                            }) if *o == ordered => {
                                next_id += 1;
                                items.push(item);
                            }
                            _ => {
                                // The list takes the id first, so it precedes
                                // its first item in id order as in reading order.
                                item.common.id = id + 1;
                                anchors.insert(idx, id + 1);
                                next_id += 2;
                                target.push(Block::List {
                                    common: place(id, section, page, &path_of(&outline), ctx),
                                    ordered,
                                    items: vec![item],
                                });
                            }
                        }
                    } else {
                        next_id += 1;
                        let c = common(b, id, section, &path_of(&outline), ctx);
                        target.push(Block::Paragraph {
                            common: c,
                            text,
                            spans,
                        });
                    }
                }
            }
        }
        let path = path_of(&outline);
        // Pictures and breaks after the paragraph's first block point back at
        // it, so the paragraph can be rebuilt as the walker saw it.
        let mut first = anchors.get(&idx).copied();
        let mut joined = |id: usize| {
            let p = first.filter(|&f| f != id);
            first.get_or_insert(id);
            p
        };
        // A heading with no text is no `heading` block: its first picture
        // carries the level and style, so the section it opens survives.
        let mut bare = docx_heading_level(b.heading_style.as_deref(), b.outline_level)
            .filter(|_| b.text.trim().is_empty() || !anchors.contains_key(&idx));
        let mut media = |id: usize, paragraph: Option<usize>| {
            let level = bare.take();
            Common {
                paragraph,
                heading_level: level,
                style: level
                    .and(b.heading_style.as_deref())
                    .map(|s| crate::shared::label(ctx.styles.name(s).unwrap_or(s))),
                ..place(id, section, page, &path, ctx)
            }
        };
        // A table's images already sit in their cells (table::build).
        let loose =
            if matches!(b.kind, DocxBlockKind::Table) && rich.is_some_and(|r| r.table.is_some()) {
                &[][..]
            } else {
                &b.images[..]
            };
        for (rid, alt) in loose {
            let id = next_id;
            next_id += 1;
            anchors.entry(idx).or_insert(id);
            target.push(Block::Image {
                common: media(id, joined(id)),
                alt: alt
                    .clone()
                    .or_else(|| b.image_alt.clone())
                    .filter(|a| !a.trim().is_empty()),
                name: ctx.image_names.get(rid).cloned(),
            });
        }
        // A drawing with no picture (chart, shape): every chunk mode marks it
        // with an image placeholder, so the document keeps it too.
        // An embedded object is one too, pictures beside it or not.
        if let Some(shape) = b
            .drawing_block()
            .filter(|_| matches!(b.kind, DocxBlockKind::Paragraph))
        {
            let id = next_id;
            next_id += 1;
            anchors.entry(idx).or_insert(id);
            target.push(Block::Drawing {
                common: media(id, joined(id)),
                alt: b.image_alt.clone().filter(|a| !a.trim().is_empty()),
                object: b.object.clone(),
                blocks: Vec::new(),
                shape,
            });
        }
        // Breaks sit between pages, so they carry no page of their own.
        if b.page_break {
            let id = next_id;
            next_id += 1;
            target.push(Block::PageBreak {
                common: Common {
                    paragraph: joined(id),
                    ..place(id, section, None, &path, ctx)
                },
            });
        }
        if b.section_break {
            let id = next_id;
            next_id += 1;
            target.push(Block::SectionBreak {
                common: Common {
                    paragraph: joined(id),
                    ..place(id, section, None, &path, ctx)
                },
            });
            section += 1;
        }
    }
    if let Some((id, path, page)) = box_id.filter(|_| !boxed.is_empty()) {
        out.push(Block::TextBox {
            common: place(id, section, page, &path, ctx),
            blocks: boxed,
        });
    }
    (out, anchors)
}
