//! The block model for PPTX markdown.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockKind {
    Paragraph,
    ListItem,
    Table,
    Image,
}

#[derive(Debug, Clone)]
pub(super) struct SlideBlock {
    pub(super) kind: BlockKind,
    /// Plain or inline-formatted text (for Paragraph, ListItem, Image).
    pub(super) text: String,
    /// Indent level 0-based (for ListItem).
    pub(super) level: u8,
    /// True = ordered/numbered list, false = bullet (for ListItem).
    pub(super) is_numbered: bool,
    /// The item's count, where the slide numbers it.
    pub(super) number: Option<u32>,
    /// Table rows: outer = rows, inner = cells (for Table).
    pub(super) table_rows: Vec<Vec<String>>,
    /// Relationship id from `<a:blip r:embed="rIdN"/>` for image blocks.
    pub(super) image_rid: Option<String>,
}

impl SlideBlock {
    pub(super) fn paragraph(text: String) -> Self {
        Self {
            kind: BlockKind::Paragraph,
            text,
            level: 0,
            is_numbered: false,
            number: None,
            table_rows: Vec::new(),
            image_rid: None,
        }
    }

    pub(super) fn list_item(text: String, level: u8, is_numbered: bool) -> Self {
        Self {
            kind: BlockKind::ListItem,
            text,
            level,
            is_numbered,
            number: None,
            table_rows: Vec::new(),
            image_rid: None,
        }
    }

    pub(super) fn table(rows: Vec<Vec<String>>) -> Self {
        Self {
            kind: BlockKind::Table,
            text: String::new(),
            level: 0,
            is_numbered: false,
            number: None,
            table_rows: rows,
            image_rid: None,
        }
    }

    pub(super) fn image(alt: Option<String>, rid: Option<String>) -> Self {
        let text = match alt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(a) => format!("[Image: {a}]"),
            None => "[Image]".to_string(),
        };
        Self {
            kind: BlockKind::Image,
            text,
            level: 0,
            is_numbered: false,
            number: None,
            table_rows: Vec::new(),
            image_rid: rid,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct SlideMarkdownContent {
    pub title: Option<String>,
    pub blocks: Vec<SlideBlock>,
    pub notes: Option<String>,
}

/// Squash any run of whitespace (including the newlines `&#xA;` decodes to)
/// into single spaces, so the text can be rendered on one line.
pub(super) fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
