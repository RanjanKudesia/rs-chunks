//! Structure the walker captures for the JSON document, alongside — never
//! instead of — the text every existing mode reads.
//!
//! Kept in one `rich` field on `DocxBlock` so the chunking modes are
//! untouched: they read `.text` exactly as before, and the golden snapshot
//! proves it. Only the JSON emitter looks in here.
//!
//! Text in here is VERBATIM: runs are concatenated exactly as Word stores
//! them (the chunking path now joins them verbatim too — runs.rs). Plain
//! concatenation is not enough on its own — "1×10" + superscript "7" must
//! stay 10⁷, not become 107 — so the formatting rides along in spans.

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct RichSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub superscript: bool,
    pub subscript: bool,
    /// Relationship id of the enclosing `<w:hyperlink>`; resolved to a URL by
    /// the emitter, which holds the relationships part.
    pub link_rid: Option<String>,
    /// Internal target of a `<w:hyperlink w:anchor="…">` (a bookmark name).
    pub link_anchor: Option<String>,
    /// Type of the field this run displays the result of (PAGE, TOC, …).
    pub field: Option<String>,
    /// Target of a HYPERLINK *field* (`HYPERLINK "url" \l "anchor"`). Unlike a
    /// `<w:hyperlink>` element, its URL lives in the instruction text, not in
    /// the relationships part.
    pub link_url: Option<String>,
    /// The `<w:rt>` reading of the `<w:rubyBase>` this run is.
    pub ruby: Option<String>,
    /// Hidden text (`w:vanish`): kept, and marked.
    pub hidden: bool,
}

impl RichSpan {
    /// Two spans with identical formatting can be merged into one.
    pub(super) fn same_format(&self, o: &RichSpan) -> bool {
        self.bold == o.bold
            && self.italic == o.italic
            && self.underline == o.underline
            && self.strike == o.strike
            && self.superscript == o.superscript
            && self.subscript == o.subscript
            && self.link_rid == o.link_rid
            && self.link_anchor == o.link_anchor
            && self.field == o.field
            && self.link_url == o.link_url
            && self.hidden == o.hidden
            // A reading belongs to its own characters only.
            && self.ruby.is_none()
            && o.ruby.is_none()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum VMerge {
    #[default]
    None,
    Restart,
    Continue,
}

#[derive(Debug, Clone)]
pub(super) enum CellBlock {
    Table(RichTable),
    /// Relationship id and alt text.
    Image(String, Option<String>),
}

#[derive(Debug, Clone, Default)]
pub(super) struct RichCell {
    pub text: String,
    pub colspan: u32,
    pub vmerge: VMerge,
    /// First grid column this cell occupies. Needed because vertical merges
    /// are matched by GRID column, and `gridBefore` / earlier spans mean a
    /// cell's index in its row is not its column.
    pub col: u32,
    /// Nested tables and pictures in document order, each with the number of
    /// lines of `text` that come before it.
    pub blocks: Vec<(u32, CellBlock)>,
    pub hidden: bool,
    /// Notes referred to in `text`: `(end, id, chars before)`.
    pub notes: Vec<(bool, String, usize)>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct RichRow {
    pub cells: Vec<RichCell>,
    /// `<w:tblHeader/>` was set on this row.
    pub header: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct RichTable {
    pub rows: Vec<RichRow>,
}

/// A content control (`<w:sdt>`).
#[derive(Debug, Clone, Default)]
pub(super) struct RichControl {
    pub kind: Option<String>,
    pub tag: Option<String>,
    pub alias: Option<String>,
    /// `<w:showingPlcHdr/>`: the content is a prompt, not user data.
    pub placeholder: bool,
}

impl RichControl {
    /// A copy for one more paragraph in the control, while `budget` lasts.
    pub fn copy(&self, budget: &mut usize) -> Option<RichControl> {
        let text = [&self.kind, &self.tag, &self.alias];
        let len: usize = text
            .iter()
            .filter_map(|t| t.as_ref())
            .map(String::len)
            .sum();
        *budget = budget.checked_sub(len + 16)?;
        Some(self.clone())
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct Rich {
    pub spans: Vec<RichSpan>,
    pub table: Option<RichTable>,
    pub bookmarks: Vec<String>,
    /// Comment ids whose range covers or is anchored in this block.
    pub comments: Vec<String>,
    pub control: Option<RichControl>,
    /// Tracked changes in this block; `block` is filled by the emitter.
    pub revisions: Vec<crate::document::Revision>,
}

/// Merge adjacent spans with identical formatting. Word splits runs on every
/// editing session and spell-check pass, so one bold word is often several
/// runs; the JSON reports it as one span.
pub(super) fn coalesce(spans: Vec<RichSpan>) -> Vec<RichSpan> {
    let mut out: Vec<RichSpan> = Vec::with_capacity(spans.len());
    for s in spans {
        if s.text.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.same_format(&s) => last.text.push_str(&s.text),
            _ => out.push(s),
        }
    }
    out
}

/// Running page estimate for the JSON document.
///
/// A Word file stores no pages: layout happens when it is opened. What it
/// does store is where pages were forced (`<w:br w:type="page"/>`,
/// `<w:pageBreakBefore/>`) and, if Word saved it, where Word's last layout
/// broke pages (`<w:lastRenderedPageBreak/>`, which Word writes at the first
/// run of each new page). Counting those in document order is the best
/// available estimate, and it is reported as an estimate.
///
/// A rendered marker is counted only if content has appeared since the last
/// flip: Word writes one right after an explicit break too, and that is the
/// same page, not a second one. The same guard stops `pageBreakBefore`
/// double-counting after a break. Measured against Word's own saved page
/// count (docProps/app.xml) this matches or comes closer than counting
/// signals per top-level paragraph did (poi_bug59058: Word 52, per-paragraph
/// 25, this 49 — markers inside table cells were being ignored).
///
/// Known overcount: in a multi-column section Word writes the same marker at
/// column breaks, and a streaming walk cannot know a section's column count
/// until its `<w:sectPr>` closes it (all_round.docx: Word 2 pages, this 4).
///
/// ponytail: section breaks and style-level pageBreakBefore are not counted;
/// Word-saved files carry rendered markers for those pages anyway. Count them
/// if a fixture without markers needs it.
#[derive(Debug, Default)]
pub(super) struct Pager {
    flips: u32,
    content_since_flip: bool,
    pub saw_explicit: bool,
    pub saw_rendered: bool,
}

impl Pager {
    pub fn explicit(&mut self) {
        self.flips += 1;
        self.content_since_flip = false;
        self.saw_explicit = true;
    }

    pub fn break_before(&mut self) {
        self.saw_explicit = true;
        if self.content_since_flip {
            self.flips += 1;
            self.content_since_flip = false;
        }
    }

    pub fn rendered(&mut self) {
        self.saw_rendered = true;
        if self.content_since_flip {
            self.flips += 1;
            self.content_since_flip = false;
        }
    }

    /// Content seen: returns the 1-based page it sits on.
    pub fn content(&mut self) -> u32 {
        self.content_since_flip = true;
        self.flips + 1
    }

    pub fn pages(&self) -> u32 {
        self.flips + 1
    }

    /// The document's page basis: `layout` when Word saved its layout,
    /// `breaks` when only forced breaks exist, `None` with no page signal at
    /// all. Anything but `layout` is replaced by `page_estimate`.
    pub fn pagination(&self) -> Option<crate::document::Pagination> {
        (self.saw_rendered || self.saw_explicit).then(|| crate::document::Pagination {
            basis: if self.saw_rendered {
                "layout"
            } else {
                "breaks"
            }
            .into(),
            pages: self.pages(),
            estimated: true,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rendered_marker_after_an_explicit_break_is_the_same_page() {
        let mut p = Pager::default();
        assert_eq!(p.content(), 1);
        p.explicit(); // <w:br w:type="page"/>
        p.rendered(); // Word's marker at the start of the next page
        assert_eq!(p.content(), 2);
        p.rendered(); // a real layout break later on
        assert_eq!(p.content(), 3);
        p.explicit();
        p.explicit(); // a blank page between two forced breaks
        assert_eq!(p.content(), 5);
        assert_eq!(p.pages(), 5);
    }

    #[test]
    fn nothing_flips_before_any_content() {
        let mut p = Pager::default();
        p.rendered();
        p.break_before();
        assert_eq!(p.content(), 1);
    }

    use super::*;

    fn span(t: &str, bold: bool) -> RichSpan {
        RichSpan {
            text: t.into(),
            bold,
            ..RichSpan::default()
        }
    }

    #[test]
    fn split_word_rejoins_without_a_phantom_space() {
        // poi_drawing.docx: "П" + "ОЛИТ" + ".Р" + "У" all bold.
        let out = coalesce(vec![
            span("П", true),
            span("ОЛИТ", true),
            span(".Р", true),
            span("У", true),
        ]);
        assert_eq!(out, vec![span("ПОЛИТ.РУ", true)]);
    }

    #[test]
    fn superscript_stays_its_own_span() {
        // poi_02_45690.docm: "1×10" + superscript "7" is 10⁷, not 107.
        let sup = RichSpan {
            text: "7".into(),
            superscript: true,
            ..RichSpan::default()
        };
        let out = coalesce(vec![span("1×10", false), sup.clone()]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1], sup);
    }
}
