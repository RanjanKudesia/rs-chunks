//! The PDF parser's front door: bytes in, markdown and images out.
//!
//! [`Reader`] hands out one page of markdown at a time, which is what the
//! streaming entry point walks.
//!
//! It is not, however, lazy about *parsing*: heading levels come from size,
//! ranked across the whole document, so every page must be read before any can
//! be rendered. Ranking from a prefix instead was tried and measured — it
//! reclassified `pdfjs_freeculture`'s licence page as a run of headings — so
//! the whole-document pass stays, and the streaming profile says so plainly
//! rather than claiming an incrementality the algorithm has not got.
//!
//! An image is only decoded when the caller asks for bytes. The markdown's
//! `![](…)` references are decided from the image's filter name alone, so
//! `get_markdown` and `get_markdown(list_images)` cannot disagree about what a
//! page contains.

use std::collections::{HashMap, VecDeque};
use std::ops::Range;

use lopdf::{Document, ObjectId};

use crate::formats::md::origins::{Assembled, BlockIds};

use super::blocks::{self, Style};
use super::content::{Drawn, Extractor, PlacedImage};
use super::doc;
use super::images;
use super::lines::Line;
use super::markdown::{self, Item};
use super::regions;

pub(crate) struct Parsed {
    pub markdown: String,
    /// Which of the structured document's blocks the markdown came from.
    pub ids: BlockIds,
    /// Where those blocks, and the images, are.
    pub pages: super::Pages,
    pub images: crate::chunk::ExtractedImages,
    pub total_pages: usize,
    /// Whether any *text* was extracted. A document whose pages hold nothing but
    /// pictures still renders `![](…)` references, so the markdown being
    /// non-empty is not the same question as the PDF having text.
    pub has_text: bool,
    pub drawn: Drawn,
    /// Images present on a page but left out of `images`, with the reason.
    ///
    /// Read by the diagnosis in `mod.rs`: a text-less PDF whose images were all
    /// undecodable is a different problem from a scan, and the caller can only
    /// act on the difference if it is stated.
    pub skipped: Vec<String>,
    /// The document declares an `/Encrypt` dictionary.
    ///
    /// The single most common real-world failure, and it used to surface as
    /// "scanned or image-only… pass list_images" — a wrong cause with a remedy
    /// that cannot work, since rendering an encrypted page fails too.
    pub encrypted: bool,
}

struct PageLayout {
    drawn: Drawn,
    regions: Vec<Vec<Line>>,
    images: Vec<PlacedImage>,
}

impl PageLayout {
    /// The page's own ranking of its type sizes.
    fn style(&self) -> Style {
        Style::of(self.regions.iter().flatten())
    }
}

/// How heading levels are decided, which is the whole difference between the
/// `default` and `structural` modes.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Headings {
    /// Rank type sizes across the whole document. Every page must be read
    /// before any can be rendered, so this holds the document in memory.
    Ranked,
    /// Rank within each page as it is read — "minimal font analysis", the
    /// documented `default`. No document-wide pass, so a page is parsed,
    /// rendered and dropped.
    PerPage,
}

/// Reads a PDF a page at a time, rendering each to markdown.
pub(crate) struct Reader {
    document: Document,
    extractor: Extractor,
    page_ids: Vec<ObjectId>,
    /// The document-wide ranking, or `None` when each page ranks its own.
    style: Option<Style>,
    /// Pages parsed while sampling the style, waiting to be rendered.
    sampled: VecDeque<PageLayout>,
    /// Index of the next page to *parse*; the sampled ones are already done.
    next_to_parse: usize,
    /// Index of the next page to *render*, which is its page number − 1.
    next_to_render: usize,
    names: HashMap<ObjectId, String>,
    skipped: Vec<String>,
    has_text: bool,
    /// The most any page read so far draws.
    drawn: Drawn,
}

impl Reader {
    pub fn open(bytes: &[u8], headings: Headings) -> Result<Reader, String> {
        let document = doc::open(bytes)?;
        let page_ids: Vec<ObjectId> = document.get_pages().into_values().collect();
        let mut extractor = Extractor::new();

        // Ranked: every page is read before any is rendered, because the
        // ranking is a property of the whole document. Sampling a prefix
        // instead was tried and measured — it reclassified
        // `pdfjs_freeculture`'s licence page as headings — so the memory it
        // saved cost correctness.
        let mut sampled = VecDeque::new();
        let mut style = None;
        let mut parsed = 0;
        if headings == Headings::Ranked {
            sampled.reserve(page_ids.len());
            for id in &page_ids {
                let page = doc::read_page(&mut extractor, &document, *id);
                let regions = regions::split(&page.content.glyphs);
                sampled.push_back(PageLayout {
                    regions,
                    drawn: page.content.drawn,
                    images: page.content.images,
                });
            }
            style = Some(Style::of(
                sampled
                    .iter()
                    .flat_map(|p: &PageLayout| p.regions.iter().flatten()),
            ));
            parsed = page_ids.len();
        }

        Ok(Reader {
            document,
            extractor,
            page_ids,
            style,
            sampled,
            next_to_parse: parsed,
            next_to_render: 0,
            names: HashMap::new(),
            skipped: Vec::new(),
            has_text: false,
            drawn: Drawn::Nothing,
        })
    }

    /// The parsed file, for what lives outside the pages (properties).
    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn total_pages(&self) -> usize {
        self.page_ids.len()
    }

    pub fn has_text(&self) -> bool {
        self.has_text
    }

    pub fn drawn(&self) -> Drawn {
        self.drawn
    }

    /// Pages rendered so far — what a streaming caller has actually paid for.
    // Diagnostic accessor for streaming callers; not wired into the public API.
    #[allow(dead_code)]
    pub fn pages_rendered(&self) -> usize {
        self.next_to_render
    }

    /// The next page's content in reading order — blocks and placed images —
    /// with its 1-based page number, before any rendering. Markdown and the
    /// JSON document are both built from this, so they cannot disagree about
    /// what a page holds.
    pub fn next_page_items(&mut self) -> Option<(usize, Vec<Item>)> {
        let (number, layout) = self.next_layout()?;
        // Without a document-wide ranking, the page ranks its own sizes. That
        // is what makes `default` cheap: no pass over the document, and each
        // page is dropped as soon as it is rendered.
        let style = self.style.clone().unwrap_or_else(|| layout.style());
        Some((
            number,
            self.lay_out(&layout, number, &style)
                .into_iter()
                .map(|(_, item)| item)
                .collect(),
        ))
    }

    /// The next page as `get_chunks` shows it, each part with the ids of
    /// the structured document's blocks it came from.
    ///
    /// The document ranks headings across all its pages; `PerPage` shows the
    /// page by its own ranking, which can type a line differently and so cut
    /// blocks differently. The page is then laid out under both, and a part
    /// names the document's blocks that hold any of its lines.
    fn next_page_parts(
        &mut self,
        headings: Headings,
        ids: &mut super::json::Numbering,
    ) -> Option<Vec<(String, Vec<usize>)>> {
        let (number, layout) = self.next_layout()?;
        let style = self
            .style
            .clone()
            .expect("opened with a document-wide ranking");
        let doc = self.lay_out(&layout, number, &style);
        let show = |items: &[(Range<usize>, Item)]| {
            items
                .iter()
                .map(|(r, item)| (r.clone(), markdown::part(item, true)))
                .collect::<Vec<_>>()
        };
        let own = (headings == Headings::PerPage)
            .then(|| layout.style())
            .filter(|own| !own.agrees(&style, layout.regions.iter().flatten()));
        let shown = match own {
            None => show(&doc),
            Some(own) => {
                // The images left out were already recorded.
                let recorded = self.skipped.len();
                let own = self.lay_out(&layout, number, &own);
                self.skipped.truncate(recorded);
                show(&own)
            }
        };
        let named: Vec<(Range<usize>, usize)> = doc
            .iter()
            .filter_map(|(r, item)| Some((r.clone(), ids.place(item, number as u32)?.id)))
            .collect();
        Some(
            shown
                .into_iter()
                .map(|(r, text)| {
                    (
                        text,
                        named
                            .iter()
                            .filter(|(d, _)| d.start < r.end && r.start < d.end)
                            .map(|(_, id)| *id)
                            .collect(),
                    )
                })
                .collect(),
        )
    }

    /// Read (or take, when sampled) the next page to render.
    fn next_layout(&mut self) -> Option<(usize, PageLayout)> {
        if self.next_to_render >= self.page_ids.len() {
            return None;
        }
        let layout = match self.sampled.pop_front() {
            Some(layout) => layout,
            None => {
                let id = self.page_ids[self.next_to_parse];
                self.next_to_parse += 1;
                let page = doc::read_page(&mut self.extractor, &self.document, id);
                PageLayout {
                    regions: regions::split(&page.content.glyphs),
                    drawn: page.content.drawn,
                    images: page.content.images,
                }
            }
        };
        self.drawn = self.drawn.max(layout.drawn);
        let page_number = self.next_to_render + 1;
        self.next_to_render += 1;

        Some((page_number, layout))
    }

    /// A page's blocks and images in reading order, each with the page's
    /// lines it holds (an image, a place of its own past the lines).
    fn lay_out(
        &mut self,
        layout: &PageLayout,
        page_number: usize,
        style: &Style,
    ) -> Vec<(Range<usize>, Item)> {
        let mut items: Vec<(f32, Range<usize>, Item)> = Vec::new();
        let mut line = 0;
        for region in &layout.regions {
            let top = region.first().map(|l| l.baseline).unwrap_or(0.0);
            for (r, block) in blocks::build(region, style) {
                self.has_text = true;
                items.push((top, line + r.start..line + r.end, Item::Block(block)));
            }
            line += region.len();
        }
        place_images(
            &mut items,
            layout.images.clone(),
            line,
            page_number,
            &self.document,
            &mut self.names,
            &mut self.skipped,
        );
        items
            .into_iter()
            .map(|(_, lines, item)| (lines, item))
            .collect()
    }

    /// Decode every image the markdown referenced. Only meaningful once the
    /// pages have been read, since reading them is what discovers the images.
    pub fn take_images(&mut self) -> crate::chunk::ExtractedImages {
        let mut out: crate::chunk::ExtractedImages = Vec::with_capacity(self.names.len());
        for (id, name) in &self.names {
            match images::extract(&self.document, *id) {
                Ok(image) => out.push((name.clone(), image.bytes)),
                Err(reason) => self.skipped.push(format!("{name}: {reason}")),
            }
        }
        // Object ids iterate in hash order; the markdown's own order is the
        // document's, and the two must agree run to run.
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn take_skipped(&mut self) -> Vec<String> {
        std::mem::take(&mut self.skipped)
    }

    /// Whether the document carries an `/Encrypt` dictionary.
    pub fn is_encrypted(&self) -> bool {
        self.document.is_encrypted()
    }
}

///
/// `want_ids` also names the structured document's blocks each part came
/// from. That document ranks headings across all its pages, so every page is
/// then read before the first is rendered, whatever `headings` says.
pub(crate) fn parse(
    bytes: &[u8],
    want_images: bool,
    headings: Headings,
    want_ids: bool,
) -> Result<Parsed, String> {
    let mut reader = Reader::open(bytes, if want_ids { Headings::Ranked } else { headings })?;
    let total_pages = reader.total_pages();

    let mut doc = Assembled::default();
    let mut ids = super::json::Numbering::default();
    if want_ids {
        while let Some(parts) = reader.next_page_parts(headings, &mut ids) {
            markdown::add_page(&mut doc, parts);
        }
    } else {
        while let Some((_, items)) = reader.next_page_items() {
            markdown::add_page(
                &mut doc,
                items
                    .iter()
                    .map(|item| (markdown::part(item, false), Vec::new())),
            );
        }
    }

    let images = if want_images {
        reader.take_images()
    } else {
        Vec::new()
    };
    Ok(Parsed {
        markdown: doc.text,
        ids: if want_ids {
            BlockIds::At(doc.origins)
        } else {
            BlockIds::Unknown
        },
        pages: ids.pages,
        images,
        total_pages,
        has_text: reader.has_text(),
        drawn: reader.drawn(),
        encrypted: reader.is_encrypted(),
        skipped: reader.take_skipped(),
    })
}

/// Insert each image into the block stream at the height it is drawn.
fn place_images(
    items: &mut Vec<(f32, Range<usize>, Item)>,
    mut placed: Vec<PlacedImage>,
    lines: usize,
    page_number: usize,
    document: &Document,
    names: &mut HashMap<ObjectId, String>,
    skipped: &mut Vec<String>,
) {
    placed.sort_by(|a, b| {
        b.top
            .partial_cmp(&a.top)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                a.left
                    .partial_cmp(&b.left)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    let mut ordinal = 0usize;
    for image in placed {
        // A codec we cannot decode gets no reference either, so the markdown
        // never promises a file that `list_images` will not return.
        if let Some(reason) = images::undecodable(document, image.id) {
            skipped.push(format!("page {page_number}: {reason}"));
            continue;
        }
        ordinal += 1;
        let name = names.entry(image.id).or_insert_with(|| {
            let extension = images::extension_of(document, image.id);
            format!("image_p{page_number}_{ordinal}.{extension}")
        });
        let position = items
            .iter()
            .position(|(top, _, _)| *top < image.top)
            .unwrap_or(items.len());
        items.insert(
            position,
            (
                image.top,
                lines + ordinal..lines + ordinal + 1,
                Item::Image(name.clone()),
            ),
        );
    }
}
