//! Per-paragraph accumulator for the canonical walker.
//!
//! Everything the walker learns about one `<w:p>` lives here, so a paragraph
//! can be suspended and resumed as a unit. That matters because paragraphs
//! NEST: a text box (`<w:txbxContent>`) holds its own `<w:p>` elements inside a
//! run of an ordinary body paragraph. When these were loose locals, opening the
//! inner paragraph wiped the outer one, and after the inner `</w:p>` the walker
//! believed it was outside any paragraph — so text sharing a paragraph with a
//! text box was silently dropped (e.g. "Objective" in three résumé templates,
//! "Hyperlink" / "Ссылка" in poi_WordWithAttachments.docx).

#[derive(Debug, Default)]
pub(super) struct ParaState {
    /// The paragraph's text, verbatim, with run boundaries and emphasis;
    /// rendered to chunk text once, at the paragraph's end (runs.rs).
    pub runs: super::runs::Runs,
    pub is_list: bool,
    pub list_level: u8,
    pub has_drawing: bool,
    /// The open drawing shows something: a picture, a chart, SmartArt or a
    /// description.
    pub drawing_shows: bool,
    /// The paragraph holds a drawing that shows nothing: a bare shape.
    pub shape: bool,
    pub page_break: bool,
    pub section_break: bool,
    pub rendered_break: bool,
    pub style: Option<String>,
    pub outline_lvl: Option<u32>,
    pub image_alt: Option<String>,
    pub image_rid: Option<String>,
    pub images: Vec<(String, Option<String>)>,
    /// Charts `(r:id, alt)`, the first embedded object's ProgID, and how many
    /// `<w:drawing>` / `<w:object>` elements the paragraph holds.
    pub charts: Vec<(String, Option<String>)>,
    pub object: Option<String>,
    pub drawings: u32,
    pub pending_alt: Option<String>,
    pub footnote_refs: Vec<String>,
    pub endnote_refs: Vec<String>,
    pub note_refs: Vec<super::notes::NoteRef>,
    pub num_id: Option<u32>,
    pub in_hyperlink: bool,
    pub hyperlink_rid: String,
    /// Where the open hyperlink's spans start, and its runs so far.
    pub link_from: usize,
    pub link_runs: usize,
    /// Where the open hyperlink starts in `runs`.
    pub link_at: usize,
    pub links: Vec<super::notes::Link>,
    /// Depth inside `<w:drawing>`, so alt text is only harvested from a real
    /// drawing (the same local names occur in shape XML elsewhere).
    pub drawing_depth: u32,
    pub in_run: bool,
    pub in_rpr: bool,
    pub bold: bool,
    pub italic: bool,
    /// Some of the paragraph's text is hidden.
    pub hidden: bool,
    // ── rich capture for the JSON document (see rich.rs) ──
    /// The current run's text VERBATIM — not trimmed, not space-joined.
    pub run_raw: String,
    pub underline: bool,
    pub strike: bool,
    pub superscript: bool,
    pub subscript: bool,
    /// `w:anchor` of the enclosing hyperlink (an internal bookmark target).
    pub link_anchor: Option<String>,
    pub spans: Vec<super::rich::RichSpan>,
    pub bookmarks: Vec<String>,
    pub comments: Vec<String>,
    pub control: Option<super::rich::RichControl>,
    /// The open `<w:ruby>`'s reading, and where its base's spans start.
    pub revisions: Vec<crate::document::Revision>,
    pub ruby: String,
    pub ruby_from: usize,
    /// `w:framePr w:dropCap`: the paragraph is the next one's first letters.
    pub drop_cap: bool,
    /// Page of the paragraph's first content (text or drawing), when seen.
    pub page: Option<u32>,
}

impl ParaState {
    /// A footnote or endnote is referred to here.
    pub fn note_reference(&mut self, end: bool, id: String) {
        self.note_refs.push(super::notes::NoteRef {
            at: self.runs.text().len(),
            end,
            id: id.clone(),
        });
        match end {
            true => self.endnote_refs.push(id),
            false => self.footnote_refs.push(id),
        }
    }
}
