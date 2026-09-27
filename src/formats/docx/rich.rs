//! Structure the walker captures for the JSON document, alongside — never
//! instead of — the text every existing mode reads.
//!
//! Kept in one `rich` field on `DocxBlock` so the chunking modes are
//! untouched: they read `.text` exactly as before, and the golden snapshot
//! proves it. Only the JSON emitter looks in here.
//!
//! Text in here is VERBATIM: runs are concatenated exactly as Word stores
//! them. The chunking path's `push_text` space-joins runs, which puts a phantom
//! space inside any word split across formatting runs ("П" + "ОЛИТ" ->
//! "П ОЛИТ"). Plain concatenation is not enough either — "1×10" + superscript
//! "7" must stay 10⁷, not become 107 — so the formatting rides along in spans.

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
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum VMerge {
    #[default]
    None,
    Restart,
    Continue,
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
    /// Tables nested inside this cell, in order.
    pub nested: Vec<RichTable>,
    /// Images inside this cell: `(rid, alt)`, in order.
    pub images: Vec<(String, Option<String>)>,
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

#[derive(Debug, Clone, Default)]
pub(super) struct Rich {
    pub spans: Vec<RichSpan>,
    pub table: Option<RichTable>,
    pub bookmarks: Vec<String>,
    /// Comment ids whose range covers or is anchored in this block.
    pub comments: Vec<String>,
    pub control: Option<RichControl>,
    /// The block came from inside a text box.
    pub in_text_box: bool,
    /// A soft-line-break continuation of the previous block. The walker splits
    /// such a paragraph into one block per line for chunking; its full content
    /// (with "\n" for each break) is already in the FIRST block's spans, so the
    /// JSON skips these rather than duplicate or fragment the paragraph.
    pub continuation: bool,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn span(t: &str, bold: bool) -> RichSpan {
        RichSpan { text: t.into(), bold, ..RichSpan::default() }
    }

    #[test]
    fn split_word_rejoins_without_a_phantom_space() {
        // poi_drawing.docx: "П" + "ОЛИТ" + ".Р" + "У" all bold.
        let out = coalesce(vec![span("П", true), span("ОЛИТ", true), span(".Р", true), span("У", true)]);
        assert_eq!(out, vec![span("ПОЛИТ.РУ", true)]);
    }

    #[test]
    fn superscript_stays_its_own_span() {
        // poi_02_45690.docm: "1×10" + superscript "7" is 10⁷, not 107.
        let sup = RichSpan { text: "7".into(), superscript: true, ..RichSpan::default() };
        let out = coalesce(vec![span("1×10", false), sup.clone()]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1], sup);
    }
}
