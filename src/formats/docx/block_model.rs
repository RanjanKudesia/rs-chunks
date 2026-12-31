//! The block / paragraph-event model emitted by the DOCX walkers.

// ─── Unified DOCX paragraph parser ──────────────────────────────────────────

/// Per-paragraph page-break signal produced by [`parse_docx_paragraph_events`].
/// `Explicit` indicates a `<w:br w:type="page"/>`, `Section` a `<w:sectPr>`
/// boundary, `Rendered` a `<w:lastRenderedPageBreak/>` hint left by Word
/// after the last render, and `None` no in-document boundary marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PageBreakSignal {
    Explicit,
    Section,
    Rendered,
    None,
}

/// A single logical paragraph plus its trailing boundary signal. Tables are
/// emitted as a single event with `signal == PageBreakSignal::None` (the
/// caller treats them like any other paragraph).
#[derive(Debug, Clone)]
pub(super) struct ParagraphEvent {
    pub text: String,
    pub signal: PageBreakSignal,
    /// The source block's estimated page (`DocxBlock::page`).
    pub page: Option<u32>,
    pub is_heading: bool,
    pub heading_level: Option<u32>,
    pub is_list: bool,
    pub is_table: bool,
    /// Bytes of `text` that are the list number and its space.
    pub number_len: usize,
    /// `DocxBlock::json_id` of the source block.
    pub json_id: usize,
}

/// A single logical paragraph emitted by [`parse_docx_indexed_paragraphs`].
/// `index` reflects the position in the document's stream of accepted
/// paragraphs (i.e. it skips whitespace-only ones).
#[derive(Debug, Clone)]
pub(super) struct IndexedParagraph {
    pub index: usize,
    pub text: String,
    pub is_heading: bool,
    pub heading_level: Option<u32>,
    pub is_list: bool,
    pub is_table: bool,
    /// Bytes of `text` that are the list number and its space.
    pub number_len: usize,
    /// `DocxBlock::json_id` of the source block.
    pub json_id: usize,
}

/// Resolve a DOCX heading level from `<w:pStyle val="..."/>` and/or
/// `<w:outlineLvl val="..."/>`. Returns `Some(level)` (1-based, where 1 is
/// the highest) when either signal identifies the paragraph as a heading.
///
/// Style detection: case-insensitive match against names starting with
/// `heading` (English `Heading1`..`Heading9`) plus a few common Word
/// localisations (`title` → level 1, `Titre1` French, `Überschrift1`
/// German). If a trailing 1-digit number is present it is used as the level,
/// otherwise level defaults to 1.
///
/// Outline fallback: when no style match is found but `<w:outlineLvl>`
/// resolved to `n`, level is `n + 1` (Word stores outline levels 0-based).
pub(super) fn docx_heading_level(style: Option<&str>, outline: Option<u32>) -> Option<u32> {
    if let Some(raw) = style {
        let lower = raw.to_ascii_lowercase();
        let prefixes: &[(&str, u32)] = &[
            ("heading", 1),
            ("titre", 1),
            ("überschrift", 1),
            ("title", 1),
        ];
        for (prefix, default_level) in prefixes {
            if let Some(rest) = lower.strip_prefix(prefix) {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(n) = digits.parse::<u32>() {
                    if n > 0 {
                        return Some(n);
                    }
                }
                return Some(*default_level);
            }
        }
    }
    // outlineLvl 9 is the spec's "body text", not a tenth heading level.
    outline.filter(|n| *n < 9).map(|n| n + 1)
}

/// Word's numbering of one paragraph.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ListNumber {
    /// What Word displays (`9.`, `a)`, `1.2.`, a bullet glyph); `None` when
    /// the paragraph is a list only by style name and has no numbering.
    pub marker: Option<String>,
    /// The counter at the paragraph's level (`None` for bullets). Markdown
    /// can only write decimal list markers, so it writes this.
    pub value: Option<u32>,
    /// The LIST is numbered (its top level). A level inside it can still be a
    /// bullet — see [`ListNumber::numbered`].
    pub ordered: bool,
}

impl ListNumber {
    /// This paragraph's own level shows a number. A numbered list's bulleted
    /// sub-level (quarterly_report.docx: `○`) does not; a list known only by
    /// its "List Number" style name, with no numbering to read, does.
    pub fn numbered(&self) -> bool {
        self.ordered && (self.value.is_some() || self.marker.is_none())
    }
}

impl DocxBlock {
    /// A list item whose only content is what it shows: it keeps its place in
    /// the list, so the JSON has it too, with no text.
    pub fn bare_item(&self) -> bool {
        self.is_list
            && self.has_drawing
            && docx_heading_level(self.heading_style.as_deref(), self.outline_level).is_none()
    }

    /// Whether the JSON has this block though it may have no text.
    pub fn kept_bare(&self) -> bool {
        self.bare_item() || !(self.footnote_refs.is_empty() && self.endnote_refs.is_empty())
    }

    /// The number a heading or a list item's first line starts with. `None`
    /// for a bullet and a soft-line continuation.
    pub fn shown_number(&self) -> Option<&str> {
        let number = self.number.as_ref()?;
        let heading =
            docx_heading_level(self.heading_style.as_deref(), self.outline_level).is_some();
        let shows = match heading {
            // Its own level decides, not the top of its list.
            true => number.value.is_some(),
            false => self.is_list && number.numbered(),
        };
        let paragraph = self.kind == DocxBlockKind::Paragraph && !self.continuation;
        number
            .marker
            .as_deref()
            .filter(|_| paragraph && shows)
            .map(str::trim)
            // A mark alone is a bullet (a heading stored by an earlier version).
            .filter(|m| m.len() <= 255 && m.contains(char::is_alphanumeric))
    }
}

/// Kind of block emitted by [`parse_docx_blocks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DocxBlockKind {
    Paragraph,
    Table,
}

/// A raw block emitted by the canonical DOCX walker. Every consumer-specific
/// normalization (whitespace collapsing, image placeholder,
/// list-item prefixing, heading detection, …) is applied by callers on top of
/// this stream.
///
/// - For `Paragraph` kind: `text` is the paragraph's runs rendered by
///   `runs::Runs::segments` — joined verbatim, emphasis markers around merged
///   runs, repeated spaces collapsed, edges trimmed. One block per soft-line
///   segment.
/// - For `Table` kind: `text` is the table rendered as a Markdown pipe table
///   (`| a | b |` rows with a `| --- |` separator after the header row).
///   Header rows are detected via `<w:tblHeader/>` in `<w:trPr>`; if absent,
///   the first row of a multi-row table is treated as the header. Empty
///   cells are preserved so columns stay aligned, rows are padded to the
///   maximum column count, and pipe / newline characters inside cells are
///   escaped. Nested tables are flattened inline into the parent cell
///   (`row1cells | row1cells; row2cells | row2cells`).
#[derive(Debug, Clone)]
pub(super) struct DocxBlock {
    pub kind: DocxBlockKind,
    pub text: String,
    pub has_drawing: bool,
    pub is_list: bool,
    pub list_level: u8,
    pub heading_style: Option<String>,
    pub outline_level: Option<u32>,
    pub page_break: bool,
    pub section_break: bool,
    pub rendered_page_break: bool,
    /// Author-provided alt text for inline images, in priority order:
    /// `wp:docPr/@descr`, `wp:docPr/@title`, `pic:cNvPr/@descr`,
    /// `pic:cNvPr/@name`. `None` when the paragraph contains no
    /// `<w:drawing>` or the drawing exposes no usable description.
    pub image_alt: Option<String>,
    /// Relationship id from `<a:blip r:embed="rIdN"/>` for inline images.
    pub image_rid: Option<String>,
    /// Every `<a:blip r:embed>` in the paragraph, in document order, each with
    /// the alt text of its own drawing.
    ///
    /// `image_rid`/`image_alt` above hold only the FIRST, which silently
    /// dropped the rest: a paragraph whose first drawing is an unsupported
    /// `.wmf`/`.emf` returned no image at all, because the supported `.png`
    /// beside it was never even captured.
    pub images: Vec<(String, Option<String>)>,
    /// IDs of footnotes referenced by `<w:footnoteReference>` inside this
    /// paragraph, in document order. Resolved against `word/footnotes.xml`
    /// at the structural / chunking layer so anchored footnote text lands
    /// on the same chunk as its referring paragraph instead of being
    /// dumped at end-of-document.
    pub footnote_refs: Vec<String>,
    /// Same as `footnote_refs` but for `<w:endnoteReference>` →
    /// `word/endnotes.xml`.
    pub endnote_refs: Vec<String>,
    /// Where in the text those references sit (see `notes`).
    pub notes: Option<Box<super::notes::Noted>>,
    /// `<w:numId w:val="N"/>` from `<w:numPr>`. Used by `to_markdown` to look
    /// up the list format (ordered vs bullet) in `word/numbering.xml`.
    /// `None` for non-list paragraphs and table blocks.
    pub num_id: Option<u32>,
    /// `r:id` of a `<w:altChunk>` (ECMA-376 §17.17.2.1) standing at this
    /// block's position.
    ///
    /// The block is a placeholder: `parse_docx_blocks` resolves the
    /// relationship, converts the imported part, and replaces it in place.
    /// The walker cannot do that itself — it is handed a `Read` over the main
    /// part and has no archive handle.
    ///
    /// A `<w:altChunk>` is a body-level sibling of `<w:p>`, so a document whose
    /// body is only an altChunk produced no blocks at all and every mode
    /// returned 0 chunks, with no error.
    pub alt_chunk_rid: Option<String>,
    /// Line 2+ of a paragraph split at soft line breaks (`<w:br/>`): the same
    /// paragraph, not a new one. A list item spanning two lines is ONE item,
    /// so it must not advance Word's numbering twice.
    pub continuation: bool,
    /// Word's numbering for a list paragraph or numbered heading, computed
    /// ONCE, in document order, where every consumer's input passes
    /// (`block_api::number_paragraphs`). Markdown, semantic chunks and the
    /// JSON all read it, so their numbers cannot disagree.
    pub number: Option<ListNumber>,
    /// Estimated page of the block's first content: `rich::Pager` with a saved
    /// layout, else `page_estimate`. Chunk page numbers and the JSON's
    /// `location.page` both read it.
    pub page: Option<u32>,
    /// Pictures placed in this block, counted as the JSON counts its `image`
    /// blocks: a paragraph's own (one per distinct picture in it), a table's
    /// every picture in every cell, nested tables included — a picture
    /// repeated in two cells is two. `document_metadata.image_count` sums it.
    pub pictures: u32,
    /// Tables nested in this table's cells, at any depth.
    pub nested_tables: u32,
    /// The list and level of each numbered paragraph in this table's cells.
    pub cell_numbers: Vec<(u32, u8)>,
    /// The block came from inside a text box.
    pub in_text_box: bool,
    /// The structured document's id of the top-level block this one is in,
    /// and of each of its own pictures (`provenance`).
    pub json_id: usize,
    pub image_ids: Vec<usize>,
    /// Structure for the JSON document only; the chunking modes never read it.
    /// Boxed and `None` unless requested: inline, it grew every block by ~200
    /// bytes, and every move and clone of a block paid for it.
    pub rich: Option<Box<super::rich::Rich>>,
    /// Set on the block that stands for one chart: a `Table` block following
    /// the paragraph or table that holds the chart.
    pub chart: Option<Box<Chart>>,
    /// ProgID of the paragraph's embedded object (`o:OLEObject/@ProgID`).
    pub object: Option<String>,
    /// `<w:drawing>` and `<w:object>` elements in the paragraph.
    pub drawings: u32,
    /// Holds a drawing that shows nothing (a bare shape): no placeholder, but
    /// the JSON keeps its `drawing` block.
    pub shape: bool,
    /// Holds hidden text (`w:vanish`).
    pub hidden: bool,
}

/// A chart (`<c:chart r:id>`) or SmartArt (`<dgm:relIds r:dm>`);
/// `block_api::resolve_charts` fills `texts` and `rows` from its part, or drops
/// the block when it holds neither. With rows the block is the chart's table;
/// without, `texts` are paragraphs, one block each.
#[derive(Debug, Clone, Default)]
pub(super) struct Chart {
    pub rid: String,
    /// The holder is a paragraph (the block before this one), not a table.
    pub in_paragraph: bool,
    /// That paragraph also ends its section.
    pub ends_section: bool,
    pub alt: Option<String>,
    /// Titles of a chart, or the text of a diagram.
    pub texts: Vec<String>,
    /// A later paragraph of the drawing the block before started.
    pub follows: bool,
    pub rows: Vec<crate::document::Row>,
}

impl DocxBlock {
    pub(super) fn empty(kind: DocxBlockKind, page: Option<u32>) -> DocxBlock {
        DocxBlock {
            kind,
            text: String::new(),
            has_drawing: false,
            is_list: false,
            list_level: 0,
            heading_style: None,
            outline_level: None,
            page_break: false,
            section_break: false,
            rendered_page_break: false,
            image_alt: None,
            image_rid: None,
            images: Vec::new(),
            footnote_refs: Vec::new(),
            endnote_refs: Vec::new(),
            notes: None,
            num_id: None,
            alt_chunk_rid: None,
            continuation: false,
            number: None,
            page,
            pictures: 0,
            nested_tables: 0,
            cell_numbers: Vec::new(),
            in_text_box: false,
            json_id: 0,
            image_ids: Vec::new(),
            rich: None,
            chart: None,
            object: None,
            drawings: 0,
            shape: false,
            hidden: false,
        }
    }
}
