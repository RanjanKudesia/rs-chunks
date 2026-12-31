//! What every PPTX chunk mode and the markdown renderer read: each slide as
//! the one walker saw it, plus the facts that live in sibling parts (SmartArt
//! text, chart data, speaker notes, links, sections, the deck title). Built
//! once per call.
//!
//! The seam of the JSON-first design, as `docx::source` is for DOCX: today it
//! is built from the package; `lower()` builds the same `Source`
//! from a JSON document. The modes never know which.

use crate::formats::zip_limits::Pictures;
use std::collections::HashMap;

use super::archive::{
    collect_slide_names, find_notes_for_slide, open_pptx, read_zip_entry, PptxArchive,
};
use super::md_blocks::{SlideBlock, SlideMarkdownContent};
use super::slide_model::SlideContent;
use super::slide_walk::{walk, Item, Para, Walked};

pub(super) struct Slide {
    /// The JSON document's ids, when rebuilt from one.
    pub owners: Option<super::json::Owners>,
    pub number: usize,
    pub walked: Walked,
    /// Each SmartArt diagram's paragraphs, in diagram order.
    pub diagrams: Vec<Vec<String>>,
    /// Each chart's data rows (header first); charts with no rows are absent.
    pub charts: Vec<Vec<Vec<String>>>,
    /// Each chart's title and axis titles.
    pub chart_titles: Vec<Vec<String>>,
    /// Which of `diagrams` and `charts` are in a hidden frame.
    pub hidden_diagrams: Vec<bool>,
    pub hidden_charts: Vec<bool>,
    /// The notes slide, walked like a slide.
    pub notes: Option<Walked>,
    /// Hyperlink relationship id -> URL (markdown only).
    pub links: HashMap<String, String>,
    /// Image relationship id -> part path (markdown with images only).
    pub images: HashMap<String, String>,
}

pub(super) struct Source {
    pub slides: Vec<Slide>,
    /// `(section name, slide numbers)` from `presentation.xml`; empty when the
    /// deck has none or they cannot be read.
    pub sections: Vec<(String, Vec<usize>)>,
    /// The deck's title (markdown only).
    pub title: Option<String>,
}

/// Which side reads a consumer needs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Needs {
    /// The six chunk modes.
    Chunks,
    /// `get_markdown`: also links and the deck title.
    Markdown,
    /// `get_markdown(list_images)`: also each slide's image relationships.
    MarkdownImages,
}

/// A link's target is copied to every run of the link: past the budget a run
/// keeps its text and loses the link.
fn limit_links(slides: &mut [Slide]) {
    let mut budget = crate::shared::MAX_REPEATED_BYTES;
    for s in slides {
        let links = &s.links;
        let mut limit = |p: &mut Para| {
            for r in &mut p.runs {
                let url = r.link_rid.as_ref().and_then(|id| links.get(id));
                if url.is_some_and(|u| !crate::shared::link_fits(u.len(), 1, &mut budget)) {
                    r.link_rid = None;
                }
            }
        };
        for item in &mut s.walked.items {
            if let Item::Shape { paras, .. } = item {
                paras.iter_mut().for_each(&mut limit);
            }
        }
    }
}

impl Source {
    pub fn from_bytes(bytes: &[u8], needs: Needs) -> Result<Source, String> {
        Self::from_archive(&mut open_pptx(bytes)?, needs)
    }

    /// From an archive the caller opened — markdown words its own "not a
    /// PPTX" error, and extracts image bytes from the archive afterwards.
    pub fn from_archive(archive: &mut PptxArchive, needs: Needs) -> Result<Source, String> {
        let names = collect_slide_names(archive);
        let mut slides = Vec::with_capacity(names.len());
        let mut broken = 0;
        for (number, name) in &names {
            let xml = read_zip_entry(archive, name)?;
            let walked = walk(&xml)?;
            broken +=
                usize::from(walked.items.is_empty() && !crate::text_encoding::root_closes(&xml));
            // Sibling parts are best-effort: a broken diagram, chart or notes
            // part must not fail the slide.
            let (mut diagrams, mut hidden_diagrams) = (Vec::new(), Vec::new());
            let in_hidden =
                super::diagram::resolve_diagram_parts(archive, name, &walked.hidden_rids);
            for part in super::diagram::resolve_diagram_parts(archive, name, &walked.diagram_rids) {
                if let Ok(bytes) = read_zip_entry(archive, &part) {
                    diagrams.push(super::diagram::parse_diagram_xml(&bytes));
                    hidden_diagrams.push(in_hidden.contains(&part));
                }
            }
            let (mut charts, mut hidden_charts) = (Vec::new(), Vec::new());
            let mut chart_titles = Vec::new();
            let in_hidden = super::chart::resolve_chart_parts(archive, name, &walked.hidden_rids);
            for part in super::chart::resolve_chart_parts(archive, name, &walked.chart_rids) {
                if let Ok(bytes) = read_zip_entry(archive, &part) {
                    let rows = super::chart::parse_chart_xml(&bytes);
                    let titles = super::chart::parse_chart_titles(&bytes);
                    let hidden = in_hidden.contains(&part);
                    if !rows.is_empty() {
                        charts.push(rows);
                        chart_titles.push(titles);
                        hidden_charts.push(hidden);
                    } else if !titles.is_empty() {
                        // Text with no table: as a diagram's.
                        diagrams.push(titles);
                        hidden_diagrams.push(hidden);
                    }
                }
            }
            let notes = find_notes_for_slide(archive, name)
                .and_then(|p| read_zip_entry(archive, &p).ok())
                .and_then(|x| walk(&x).ok());
            let (links, images) = match needs {
                Needs::Chunks => (HashMap::new(), HashMap::new()),
                Needs::Markdown => (
                    super::md_rels::parse_slide_rels(archive, name),
                    HashMap::new(),
                ),
                Needs::MarkdownImages => {
                    super::md_rels::parse_slide_rels_with_images(archive, name)
                }
            };
            slides.push(Slide {
                owners: None,
                number: *number,
                walked,
                diagrams,
                charts,
                chart_titles,
                hidden_diagrams,
                hidden_charts,
                notes,
                links,
                images,
            });
        }
        if broken > 0 && broken == names.len() {
            return Err("every slide part is broken: nothing in them can be read".to_string());
        }
        limit_links(&mut slides);
        let sections =
            super::presentation::parse_presentation_sections(archive).unwrap_or_default();
        let title = match needs {
            Needs::Chunks => None,
            Needs::Markdown | Needs::MarkdownImages => {
                super::md_rels::extract_presentation_title(archive)
            }
        };
        Ok(Source {
            slides,
            sections,
            title,
        })
    }

    /// A picture's name as `list_images` gives it, its bytes added to `out`:
    /// `None` when the relationship or part is missing, or the type is not one
    /// we extract. Needs `Needs::MarkdownImages`.
    pub fn image_of(
        archive: &mut PptxArchive,
        slide: &Slide,
        rid: &str,
        seen: &mut Pictures,
        out: &mut crate::chunk::ExtractedImages,
    ) -> Option<String> {
        seen.name(archive, slide.images.get(rid)?, out)
    }

    /// The chunk modes' slides: plain text, SmartArt then chart rows appended
    /// to the body, notes as the body paragraphs of the notes slide.
    pub fn slide_contents(&self) -> Vec<(usize, SlideContent)> {
        self.slides
            .iter()
            .map(|s| {
                let mut c = super::slide_xml::content_of(&s.walked);
                c.body_paragraphs
                    .extend(s.diagrams.iter().flatten().cloned());
                for (titles, rows) in s.chart_titles.iter().zip(&s.charts) {
                    c.body_paragraphs.push("Chart".to_string());
                    c.body_paragraphs.extend(titles.iter().cloned());
                    c.body_paragraphs.extend(rows.iter().map(|r| r.join(" | ")));
                }
                c.notes_text = s.notes.as_ref().and_then(|n| {
                    let text = super::slide_xml::content_of(n)
                        .body_paragraphs
                        .iter()
                        .map(|p| p.trim())
                        .filter(|p| !p.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    // Written out here: a JSON document keeps notes as text.
                    let text = crate::list_number::shown(&text).into_owned();
                    (!text.is_empty()).then_some(text)
                });
                (s.number, c)
            })
            .collect()
    }

    /// Markdown's slides: blocks with emphasis and links, SmartArt paragraphs
    /// then each chart as "Chart" + its table, notes as the notes slide's
    /// paragraphs (no links: a notes slide's runs are not resolved).
    pub fn markdown_slides(&self) -> Vec<(usize, SlideMarkdownContent)> {
        self.slides
            .iter()
            .map(|s| {
                let mut m = super::md_slide_parse::markdown_of(&s.walked, &s.links);
                m.blocks.extend(
                    s.diagrams
                        .iter()
                        .flatten()
                        .map(|t| SlideBlock::paragraph(t.clone())),
                );
                for (titles, rows) in s.chart_titles.iter().zip(&s.charts) {
                    m.blocks.push(SlideBlock::paragraph("Chart".to_string()));
                    m.blocks
                        .extend(titles.iter().cloned().map(SlideBlock::paragraph));
                    m.blocks.push(SlideBlock::table(rows.clone()));
                }
                m.notes = s.notes.as_ref().and_then(|n| {
                    let text = super::md_slide_parse::markdown_of(n, &HashMap::new())
                        .blocks
                        .iter()
                        .filter(|b| {
                            matches!(
                                b.kind,
                                super::md_blocks::BlockKind::Paragraph
                                    | super::md_blocks::BlockKind::ListItem
                            )
                        })
                        .map(|b| b.text.as_str())
                        .filter(|t| !t.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    (!text.is_empty()).then_some(text)
                });
                (s.number, m)
            })
            .collect()
    }
}
