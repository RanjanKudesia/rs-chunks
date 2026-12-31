//! The structured-document contract: one JSON shape for every format.
//!
//! Markdown is a rendering; this is the data. Each format fills it from its
//! OWN native parse — DOCX from the OOXML parts, PDF from its pages, a
//! spreadsheet from its cells — never by re-parsing its markdown, because
//! markdown loses exactly what this exists to keep: table cell grids, merged
//! cells, inline formatting, comments, properties, and where a block came from.
//!
//! The contract is deliberately generic and deliberately sparse. Every field a
//! format cannot honestly fill is `None` and is omitted from the JSON, so a
//! consumer written against one format reads another without special cases,
//! and nothing is ever invented to make two formats look alike.

use serde::{Deserialize, Deserializer, Serialize};

/// Bumped on any breaking change, so stored JSON can be read back safely.
pub const SCHEMA: &str = "chunk-engine/document@1";

/// Reading a document back accepts only this schema: a document written to a
/// different contract is refused, never half-read.
fn schema_of<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if s == SCHEMA {
        Ok(s)
    } else {
        Err(serde::de::Error::custom(format!(
            "unsupported schema '{s}' (expected '{SCHEMA}')"
        )))
    }
}

fn basis_of<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if ["layout", "breaks", "physical", "estimated"].contains(&s.as_str()) {
        Ok(s)
    } else {
        Err(serde::de::Error::custom(format!(
            "unknown pagination basis '{s}'"
        )))
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_one(n: &u32) -> bool {
    *n == 1
}
fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    #[serde(deserialize_with = "schema_of")]
    pub schema: String,
    pub format: String,
    pub metadata: Metadata,
    /// How `location.page` was obtained. Absent when the format has no page
    /// information at all — then no block carries a page either.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pagination: Option<Pagination>,
    pub blocks: Vec<Block>,
    #[serde(default, skip_serializing_if = "Annotations::is_empty")]
    pub annotations: Annotations,
}

/// Well-known properties are typed so they mean the same thing in every
/// format. Anything a format carries beyond these goes in `custom`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Metadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub application: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub company: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    /// Counts the producing application recorded (pages, words, …). These are
    /// the author's tool's figures, not ours — reported, never recomputed.
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub stats: serde_json::Map<String, serde_json::Value>,
    /// Format-specific or user-defined properties, typed where the source is.
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub custom: serde_json::Map<String, serde_json::Value>,
}

/// Where the page numbers come from, and whether they can be trusted as-is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pagination {
    /// `layout`: the producing application's saved layout (Word's
    /// `lastRenderedPageBreak`). `breaks`: only page breaks the author forced.
    /// `physical`: the format has real pages (PDF). `estimated`: no saved
    /// layout, so pages are estimated from breaks and paragraph counts.
    #[serde(deserialize_with = "basis_of")]
    pub basis: String,
    /// Page count under that basis.
    pub pages: u32,
    /// True when pages are inferred rather than read (a word-processing file
    /// has no pages until it is laid out).
    pub estimated: bool,
}

/// Where a block sits in formats with a physical or logical container.
/// Absent entirely when a format has no such structure — never guessed.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Location {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slide: Option<u32>,
    /// The chapter (an EPUB spine document), from 1 in reading order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chapter: Option<u32>,
    /// The shape on the slide whose text frame the block came from, from 1
    /// in drawing order: blocks with the same slide and shape are one frame.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    /// The cells a spreadsheet block covers, A1-style (`"B5:K200"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    /// The message of a mailbox, as `annotations.messages` numbers it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<u32>,
    /// The record of a JSON / JSON Lines file the block came from, from 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<u32>,
    /// The first line of a `.txt` or `.md` file the block was read from,
    /// from 1. Lines are those of the whole file once decoded (front matter
    /// and blank lines count): CR LF, LF and a lone CR each end one line;
    /// nothing else does, a form feed included. Informational: chunking and
    /// rendering ignore it, so an edited document may carry a stale one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The block's last line, inclusive; absent when it is `line`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
}

impl Location {
    pub fn is_empty(&self) -> bool {
        *self == Location::default()
    }
}

/// A run of text with uniform formatting. `text` on the owning block is the
/// plain concatenation; spans are present only when formatting or links exist.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Span {
    pub text: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub underline: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub strike: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub superscript: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub subscript: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub code: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Field this run is the displayed result of (PAGE, TOC, REF, DATE, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// The phonetic reading printed above `text` (Japanese furigana, Chinese
    /// pinyin). Not part of the block's text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ruby: Option<String>,
    /// Word: text formatted as hidden. PowerPoint: text of a hidden shape.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
}

impl Span {
    /// True when the span carries nothing beyond its text.
    pub fn is_plain(&self) -> bool {
        *self
            == Span {
                text: self.text.clone(),
                ..Span::default()
            }
    }
}

/// A form field / content control wrapping a block.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Control {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The control still shows its placeholder: the text is a prompt, not data.
    #[serde(default, skip_serializing_if = "is_false")]
    pub placeholder: bool,
}

/// Fields shared by every block kind.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Common {
    /// Unique within the document and increasing in reading order (not
    /// necessarily contiguous). A chunk's `metadata.blocks` lists these.
    pub id: usize,
    /// Ids of the headings this block sits under, outermost first — its
    /// section in the document outline. Empty before the first heading. A
    /// heading's path holds its ancestors, not itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub heading_path: Vec<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    /// HTML and EPUB only: `header`, `navigation`, `footer` or `sidebar` when
    /// the block is in that part of the page and not in its content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(skip_serializing_if = "Location::is_empty")]
    pub location: Location,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bookmarks: Vec<String>,
    /// Ids of `annotations.footnotes` / `endnotes` / `comments` anchored here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footnotes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endnotes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control: Option<Control>,
    /// Id of an earlier block from the SAME source paragraph: a picture or a
    /// break that sits in a paragraph with text (or with another picture)
    /// rather than in a paragraph of its own. Absent on a paragraph's first
    /// block. Word only; it is what lets the document be chunked exactly as
    /// the file is (`chunk_document`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paragraph: Option<usize>,
    /// Only on a block nested in [`Cell::blocks`] that is not after all of the
    /// cell's text: the number of lines of `Cell::text` that come before it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cell_line: Option<u32>,
    /// Only on the first picture (`image` or `drawing`) of a heading that has
    /// no text, so no `heading` block of its own: that heading's level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading_level: Option<u32>,
    /// The block as written in a Markdown or plain-text file: the file's text
    /// from where the block starts to where the next one starts. Joined in
    /// order, the sources are the file's body. When present it is what
    /// `chunk_document` / `render_markdown` read for the block, so remove it
    /// after editing the block's other fields.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cell {
    pub text: String,
    /// What the cell holds when `text` does not say it: `number`, `boolean`,
    /// `date`, `duration`, `error`, or `string` for an empty string. Absent
    /// on a non-empty string and on an empty cell. Spreadsheets only.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub colspan: u32,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub rowspan: u32,
    /// Blocks nested inside the cell (tables within tables), in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<Block>,
    /// Word: some of `text` is formatted as hidden. PowerPoint: the table is
    /// in a hidden shape.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    /// Spreadsheets only: the plain number, where the sheet's format makes
    /// `text` show it otherwise (`25%` for `0.25`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Row {
    /// Grid columns the row skips ahead of its first cell (DOCX
    /// `w:gridBefore`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub before: u32,
    pub cells: Vec<Cell>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub header: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListItem {
    pub level: u32,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    /// Given only where `marker` alone reads as another number: the item's
    /// own, or `null` where it has none.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub number: Option<Option<u32>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<Span>,
    #[serde(flatten)]
    pub common: Common,
}

/// A field that is there, `null` included.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<u32>>, D::Error> {
    Option::deserialize(d).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Heading {
        #[serde(flatten)]
        common: Common,
        level: u32,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        spans: Vec<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        numbering: Option<String>,
    },
    Paragraph {
        #[serde(flatten)]
        common: Common,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        spans: Vec<Span>,
    },
    List {
        #[serde(flatten)]
        common: Common,
        ordered: bool,
        items: Vec<ListItem>,
    },
    Table {
        #[serde(flatten)]
        common: Common,
        rows: Vec<Row>,
    },
    Image {
        #[serde(flatten)]
        common: Common,
        #[serde(skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// A drawing with no picture behind it — a chart, a shape, SmartArt —
    /// with its author-given description.
    Drawing {
        #[serde(flatten)]
        common: Common,
        #[serde(skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
        /// ProgID of the embedded object the drawing stands for
        /// ("Excel.Sheet.12"). The object's own file is not read.
        #[serde(skip_serializing_if = "Option::is_none")]
        object: Option<String>,
        /// What the drawing holds as content: a chart's data table,
        /// SmartArt's text.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        blocks: Vec<Block>,
        /// A bare shape: no picture, content or description, so Markdown and
        /// chunks show no placeholder for it.
        #[serde(default, skip_serializing_if = "is_false")]
        shape: bool,
    },
    Code {
        #[serde(flatten)]
        common: Common,
        #[serde(skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        text: String,
    },
    /// Content living outside the main flow but belonging to it (text boxes).
    TextBox {
        #[serde(flatten)]
        common: Common,
        blocks: Vec<Block>,
    },
    PageBreak {
        #[serde(flatten)]
        common: Common,
    },
    SectionBreak {
        #[serde(flatten)]
        common: Common,
    },
}

impl Block {
    /// The fields every block kind carries.
    pub fn common(&self) -> &Common {
        match self {
            Block::Heading { common, .. }
            | Block::Paragraph { common, .. }
            | Block::List { common, .. }
            | Block::Table { common, .. }
            | Block::Image { common, .. }
            | Block::Drawing { common, .. }
            | Block::Code { common, .. }
            | Block::TextBox { common, .. }
            | Block::PageBreak { common }
            | Block::SectionBreak { common } => common,
        }
    }

    pub fn common_mut(&mut self) -> &mut Common {
        match self {
            Block::Heading { common, .. }
            | Block::Paragraph { common, .. }
            | Block::List { common, .. }
            | Block::Table { common, .. }
            | Block::Image { common, .. }
            | Block::Drawing { common, .. }
            | Block::Code { common, .. }
            | Block::TextBox { common, .. }
            | Block::PageBreak { common }
            | Block::SectionBreak { common } => common,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub text: String,
    /// Block that references this note, when it could be resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<usize>,
    /// Where in that block's text the reference sits, in characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    /// Word only: some of `text` is formatted as hidden.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Comment {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initials: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    pub text: String,
    /// Blocks the comment's range covers, in document order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<usize>,
    /// Id of the comment this replies to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub resolved: bool,
    /// Word only: some of `text` is formatted as hidden.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    /// Spreadsheets: the sheet, and the cell ("B7").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cell: Option<String>,
}

/// A tracked change. The document is the accepted view: inserted and moved-in
/// text is in the blocks too, deleted and moved-away text is only here.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Revision {
    /// `inserted`, `deleted`, `moved_from` or `moved_to`.
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    pub text: String,
    /// Block the change sits in; absent when nothing is left of it there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<usize>,
}

/// A running header or footer. `kind` is `default`, `first` or `even`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeaderFooter {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<u32>,
    pub text: String,
    /// Present in the file, but the document's own settings mean it is never
    /// displayed — e.g. an `even` header in a document that never enables
    /// odd/even pages. Reported rather than dropped (the text is real), but
    /// flagged so it is not mistaken for something a reader sees.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unused: bool,
    /// Word only: some of `text` is formatted as hidden.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
}

/// A named table in a sheet (an OOXML table part).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SheetTable {
    pub name: String,
    /// A1-style, e.g. `"A1:D20"`.
    pub range: String,
    /// The column names the table declares.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
}

/// A named cell range (ODS).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NamedRange {
    pub name: String,
    pub range: String,
}

/// One message of a mailbox (`.mbox`), in file order.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Message {
    /// Its number in the mailbox, as the markdown's `Message N` heading.
    pub number: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub in_reply_to: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<String>,
}

/// One content document of a book (an EPUB spine item), in reading order.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Chapter {
    pub number: u32,
    /// Its path inside the package.
    pub href: String,
    /// The book's own table of contents, not content.
    #[serde(default, skip_serializing_if = "is_false")]
    pub navigation: bool,
}

/// A worksheet's own facts, one per sheet of the workbook, in order.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Sheet {
    pub name: String,
    /// Why the sheet could not be read (a chart sheet, a macro sheet).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<SheetTable>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named_ranges: Vec<NamedRange>,
    /// A1-style ranges set as the print area.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub print_areas: Vec<String>,
    /// `"hidden"` or `"very_hidden"` when the sheet is not shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<String>,
    /// Hidden or filtered-out rows, numbered from 1: `"3"`, `"5:9"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_rows: Vec<String>,
    /// Hidden columns by letter: `"B"`, `"D:F"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_columns: Vec<String>,
    /// Merged ranges ("A2:A5"). The grid holds a merge's value in its first
    /// cell only, as the file does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged_cells: Vec<String>,
}

/// A slide's own facts: what belongs to the slide rather than to a block.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Slide {
    pub number: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Hidden from the slide show; its content is still in `blocks`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// Speaker notes, one line per paragraph.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Annotations {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footnotes: Vec<Note>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endnotes: Vec<Note>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<Comment>,
    /// Tracked insertions and deletions, in document order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revisions: Vec<Revision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<HeaderFooter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footers: Vec<HeaderFooter>,
    /// One record per slide, in order, empty slides included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slides: Vec<Slide>,
    /// One record per worksheet, in order, empty and unreadable ones included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sheets: Vec<Sheet>,
    /// One record per chapter, in reading order, empty ones included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chapters: Vec<Chapter>,
    /// One record per message of a mailbox, in file order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<Message>,
}

impl Annotations {
    pub fn is_empty(&self) -> bool {
        self.footnotes.is_empty()
            && self.endnotes.is_empty()
            && self.comments.is_empty()
            && self.revisions.is_empty()
            && self.headers.is_empty()
            && self.footers.is_empty()
            && self.slides.is_empty()
            && self.sheets.is_empty()
            && self.chapters.is_empty()
            && self.messages.is_empty()
    }
}

impl Document {
    /// Read a document back from its JSON. Fails on anything that is not a
    /// `chunk-engine/document@1` document, and on an unknown block type.
    pub fn from_json(json: &str) -> Result<Document, String> {
        serde_json::from_str(json).map_err(|e| format!("not a {SCHEMA} document: {e}"))
    }

    /// Compact JSON. Field order is fixed by these structs, so the output is
    /// byte-identical for the same input on every platform and binding.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("Document is always serialisable")
    }
}
