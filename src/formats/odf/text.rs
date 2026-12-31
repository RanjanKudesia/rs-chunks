//! Shared ODF `content.xml` walker → markdown. Handles both the text-document
//! flow (`.odt`) and the slide loop (`.odp`) with one stateful pass. ODF stores
//! text in `text:p`/`text:h`, lists in `text:list`, tables in `table:table`,
//! links in `text:a`, footnotes in `text:note`, and (odp) slides in `draw:page`.

use crate::entities::read_event_folding_entities;
use quick_xml::events::Event;
use quick_xml::Reader as XmlReader;

use super::breaks::BreakStyles;
use super::changes::Changes;
use super::container::OdfKind;
use super::extras::{inline_image, read_element};
use super::lists::{outline_numbered, HeadingCount, Lists};
use super::table::{cell_repeat, cell_span, row_repeat, Merge, TableState};
use crate::document::{Comment, Revision};
use crate::formats::md::common::is_list_item_line;
use crate::formats::md::inline::{escape_block_start, literal, mark, settle};
use crate::formats::md::list::MdList;
use crate::shared::{row_width, MAX_REPEATED_BYTES};

/// Collapse runs of whitespace to a single space and trim. ODF flow text treats
/// inter-element indentation whitespace (from pretty-printed content.xml) as
/// insignificant, exactly like HTML — so we normalise it the same way. Explicit
/// spacing comes from `text:s`/`text:tab` (→ space) and `text:line-break`.
pub(super) fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_space = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    out.trim().to_string()
}

/// Minimal XML entity decoder for the few places we scan raw XML (meta.xml).
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

struct Walker {
    blocks: Vec<String>,
    /// Inline text of the current paragraph/heading/cell.
    text: String,
    heading_level: Option<u8>,
    list_depth: usize,
    in_list_item: bool,
    lists: Lists,
    /// The attributes of the open `text:h` that say how it counts.
    heading: HeadingCount,
    /// The number of each block that is a numbered list's line, or heading.
    numbers: Vec<(usize, String)>,
    /// Numbers and indents list items so nested ones stay nested.
    list: MdList,
    /// The open frame's picture: its block, file name, and whether that names
    /// an extracted image.
    image: Option<(usize, String, bool)>,
    /// The frame's `svg:title` / `svg:desc` text, and whether one is open.
    description: String,
    in_description: bool,
    in_frame: bool,
    /// The open frame holds a table: its picture is only a preview of it.
    framed_table: bool,
    /// Original basename → hashed image key, from the container.
    image_names: std::collections::HashMap<String, String>,
    /// Open tables, innermost last.
    ///
    /// Was `Option<TableState>`: a nested `table:table` OVERWROTE the outer
    /// one, so the outer table's completed rows were dropped, the inner table
    /// was emitted as a top-level block outside its parent cell, and every
    /// remaining outer cell leaked into body text because `table` was then
    /// `None`. A stack flattens the inner table into its parent cell instead,
    /// which is what docx already does (`docx/table_render.rs`).
    tables: Vec<TableState>,
    // Note definitions, in order of reference, written after the body.
    notes: Vec<String>,
    note_counts: [usize; 2],
    /// The open note is an endnote; its citation text is being skipped.
    endnote: bool,
    in_note_citation: bool,
    in_note_body: bool,
    note_buf: String,
    // ODP speaker notes for the current slide.
    in_pres_notes: bool,
    slide_notes: String,
    // Pending hyperlink: (href, index into `text` where the link text began).
    link: Option<(String, usize)>,
    slide_count: usize,
    changes: Changes,
    repeat_budget: usize,
    extras: Extras,
}

/// What the walk finds that is not body markdown.
#[derive(Default)]
pub(super) struct Extras {
    /// Each comment with the block (then byte) it sits at.
    pub comments: Vec<(Comment, Option<usize>)>,
    /// Each top-level table's merged cells, with the block (then byte) it is.
    pub merges: Vec<(Vec<Merge>, Option<usize>)>,
    /// The block (then byte) each new page of a text document starts at, and
    /// last, when there is any, where the notes after the body do.
    pub breaks: Vec<((), Option<usize>)>,
    /// Pictures stored inline in `content.xml`.
    pub images: crate::chunk::ExtractedImages,
    /// Where a presentation's slides show each picture.
    pub shown: Vec<super::slide_images::Shown>,
    /// The markdown with its list numbers marked, where it has any.
    pub marked: Option<String>,
    /// The header and footer declarations of a presentation.
    pub headers: Vec<String>,
    pub footers: Vec<String>,
}

pub(super) fn local(name: &[u8]) -> &[u8] {
    name.rsplit(|b| *b == b':').next().unwrap_or(name)
}

pub(super) fn attr(e: &quick_xml::events::BytesStart, key: &[u8]) -> Option<String> {
    for a in e.attributes().flatten() {
        if a.key.as_ref() == key || local(a.key.as_ref()) == local(key) {
            // Escaped in the file like every attribute value; `xlink:href` is
            // rendered straight into `[label](url)`, so it must be decoded.
            return Some(crate::entities::decode_attr(&a));
        }
    }
    None
}

impl Walker {
    fn new() -> Self {
        Walker {
            blocks: Vec::new(),
            text: String::new(),
            heading_level: None,
            heading: HeadingCount::default(),
            list_depth: 0,
            in_list_item: false,
            lists: Lists::default(),
            numbers: Vec::new(),
            list: MdList::default(),
            image: None,
            description: String::new(),
            in_description: false,
            in_frame: false,
            framed_table: false,
            image_names: std::collections::HashMap::new(),
            tables: Vec::new(),
            notes: Vec::new(),
            note_counts: [0; 2],
            endnote: false,
            in_note_citation: false,
            in_note_body: false,
            note_buf: String::new(),
            in_pres_notes: false,
            slide_notes: String::new(),
            link: None,
            slide_count: 0,
            changes: Changes::default(),
            repeat_budget: MAX_REPEATED_BYTES,
            extras: Extras::default(),
        }
    }

    /// Text from the document: `content_to_markdown` escapes any of it that
    /// would read as markup.
    fn push_text(&mut self, s: &str) {
        // The citation is the producer's label; ours is written instead.
        if !self.in_note_citation {
            self.changes.text(s);
            self.sink().push_str(&mark(s));
        }
    }

    /// Where text read now goes.
    fn sink(&mut self) -> &mut String {
        if self.in_note_body {
            &mut self.note_buf
        } else if let Some(t) = self.tables.last_mut().filter(|t| t.in_cell) {
            &mut t.cell_text
        } else if self.in_pres_notes {
            &mut self.slide_notes
        } else {
            &mut self.text
        }
    }

    /// Put the closed note's mark where it was referred to, `[^1]` or
    /// `[^e1]`, and keep its text for the end.
    fn end_note(&mut self) {
        let note = collapse_ws(&self.note_buf);
        self.note_buf.clear();
        if note.is_empty() {
            return;
        }
        let n = &mut self.note_counts[usize::from(self.endnote)];
        *n += 1;
        let label = format!("[^{}{n}]", if self.endnote { "e" } else { "" });
        self.notes
            .push(format!("{label}: {}", escape_block_start(&note)));
        self.sink().push_str(&label);
    }

    /// A new page starts with block `at`. Two breaks that say so are one.
    fn page_break(&mut self, at: usize) {
        if at > 0 && self.extras.breaks.last() != Some(&((), Some(at))) {
            self.extras.breaks.push(((), Some(at)));
        }
    }

    /// A break where the writer's layout had one. A paragraph or table begun
    /// before it starts on the old page.
    fn soft_page_break(&mut self) {
        let begun =
            !self.text.trim().is_empty() || self.tables.first().is_some_and(TableState::has_rows);
        self.page_break(self.blocks.len() + usize::from(begun));
    }

    /// Flush the current inline `text` as a block (paragraph / heading / list item).
    fn flush_paragraph(&mut self) {
        let content = collapse_ws(&self.text);
        self.text.clear();
        // `link` holds a byte index into `text`; clearing `text` invalidates it.
        // A `text:a` left open across a paragraph boundary — which happens for
        // real, because `office:annotation` and `text:note` legally contain
        // their own `text:p` — would otherwise resolve against the NEXT
        // paragraph's bytes, slicing unrelated text as the link label and
        // panicking outright when the stale index lands mid-codepoint.
        self.link = None;
        let level = self.heading_level.take();
        // Counted with or without text: the document numbers an empty item.
        let listed = self.in_list_item && self.list_depth > 0;
        let item = (listed && self.tables.is_empty() && !self.in_note_body)
            .then(|| self.lists.paragraph());
        let heading = std::mem::take(&mut self.heading);
        // A heading outside a list counts by the outline, with or without text.
        let outline = level
            .filter(|_| !listed && !self.in_note_body)
            .and_then(|l| self.lists.heading(l, heading));
        // A cell's or a note's paragraph is no block of its own.
        if self.tables.is_empty() && !self.in_note_body {
            let at = (!content.is_empty()).then_some(self.blocks.len());
            self.changes.close_block(at);
        }
        if content.is_empty() {
            return;
        }
        if let Some(lvl) = level {
            // Nothing after a heading is under an item before it.
            self.list = MdList::default();
            let hashes = "#".repeat((lvl as usize).clamp(1, 6));
            let number = outline.or_else(|| item.and_then(|i| i.marker));
            if let Some(number) = number {
                let line = format!("{hashes} {} {content}", literal(&number));
                self.numbers.push((self.blocks.len(), number));
                self.blocks.push(line);
            } else {
                self.blocks.push(format!("{hashes} {content}"));
            }
        } else if listed {
            let (ordered, number, marker) =
                item.map_or((false, None, None), |i| (i.ordered, i.number, i.marker));
            let level = self.list_depth.min(u8::MAX as usize) as u8 - 1;
            let content = escape_block_start(&content);
            let line = self
                .list
                .line(0, level, ordered, number, marker.as_deref(), &content);
            if ordered {
                let number = marker.unwrap_or_default();
                self.numbers.push((self.blocks.len(), number));
            }
            self.blocks.push(line.trim_end().to_string());
            return;
        } else {
            self.blocks.push(escape_block_start(&content).into_owned());
        }
        self.list.clear();
    }

    fn flush_table(&mut self) {
        // `pop`, not `take`: an unbalanced `</table:table>` is then a no-op
        // rather than clobbering an outer table.
        let Some(mut t) = self.tables.pop() else {
            return;
        };
        t.end_row(&mut self.repeat_budget);
        let (rows, merges) = t.expand(&mut self.repeat_budget);
        if rows.is_empty() {
            return;
        }
        // A nested table belongs INSIDE its parent's cell, flattened, which is
        // the rule docx already applies (`render_table_inline`). Replacing the
        // parent lost its rows and leaked the remainder into body text.
        if let Some(parent) = self.tables.last_mut() {
            let inline = rows
                .iter()
                .filter(|r| r.iter().any(|c| !c.trim().is_empty()))
                .map(|r| r.join(" | "))
                .collect::<Vec<_>>()
                .join("; ");
            if !inline.is_empty() {
                if !parent.cell_text.is_empty() && !parent.cell_text.ends_with(' ') {
                    parent.cell_text.push(' ');
                }
                parent.cell_text.push_str(&inline);
            }
            return;
        }
        let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if cols == 0 {
            return;
        }
        let mut md = String::new();
        for (i, row) in rows.iter().enumerate() {
            md.push('|');
            for c in 0..row_width(row.len(), rows.len(), cols) {
                let cell = row.get(c).map(String::as_str).unwrap_or("");
                md.push(' ');
                md.push_str(&cell.replace('|', "\\|").replace('\n', " "));
                md.push_str(" |");
            }
            md.push('\n');
            if i == 0 {
                md.push('|');
                for _ in 0..cols {
                    md.push_str(" --- |");
                }
                md.push('\n');
            }
        }
        self.changes.close_block(Some(self.blocks.len()));
        if !merges.is_empty() {
            self.extras.merges.push((merges, Some(self.blocks.len())));
        }
        self.blocks.push(md.trim_end().to_string());
    }

    /// An image contributes nothing to the text otherwise, so a reader cannot
    /// tell one was there. A real Markdown image reference, not a literal
    /// "[Image]": the Markdown chunker strips `[` and `]` as link syntax, so a
    /// bare placeholder arrives as the word "Image".
    ///
    /// Several pictures in one frame are the same picture in several forms:
    /// one is written, the first this library can name.
    fn image(&mut self, e: &quick_xml::events::BytesStart) {
        if self.framed_table {
            return;
        }
        let href = attr(e, b"xlink:href").unwrap_or_default();
        let base = href.rsplit('/').next().unwrap_or(&href);
        let known = self.image_names.get(base);
        // A Markdown destination holds no space (`ObjectReplacements/Object 1`).
        let name = match known {
            Some(name) => name.clone(),
            None if base.contains(char::is_whitespace) => String::new(),
            None => base.to_string(),
        };
        let known = known.is_some();
        let at = match self.image {
            Some((at, _, false)) if known => {
                self.blocks[at] = format!("![]({name})");
                at
            }
            Some(_) => return,
            None => {
                self.blocks.push(format!("![]({name})"));
                self.blocks.len() - 1
            }
        };
        self.image = Some((at, name, known));
    }

    /// The bytes of the open picture, written in place of a link.
    fn inline_picture(&mut self, base64: &str) {
        let Some((at, _, false)) = self.image else {
            return;
        };
        if let Some((name, bytes)) = inline_image(base64) {
            self.blocks[at] = format!("![]({name})");
            self.image = Some((at, name.clone(), true));
            self.extras.images.push((name, bytes));
        }
    }

    fn comment(&mut self, reader: &mut XmlReader<&[u8]>) -> Result<(), String> {
        let element = read_element(reader)?;
        if !element.text.is_empty() {
            let comment = Comment {
                id: self.extras.comments.len().to_string(),
                author: element.author,
                date: element.date,
                text: element.text,
                ..Comment::default()
            };
            // The block being read is the next one written.
            self.extras
                .comments
                .push((comment, Some(self.blocks.len())));
        }
        Ok(())
    }

    fn start_slide(&mut self) {
        self.slide_count += 1;
        self.list = MdList::default();
        self.blocks.push(format!("## Slide {}", self.slide_count));
    }

    fn end_slide(&mut self) {
        let notes = collapse_ws(&self.slide_notes);
        self.slide_notes.clear();
        if !notes.is_empty() {
            self.blocks.push(format!("**Notes:** {notes}"));
        }
    }
}

/// Blocks a blank line apart; the items of one list, one line apart. A blank
/// line between items would make each a list of its own.
fn join_blocks(blocks: &[String]) -> String {
    let mut out = String::new();
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            let tight = is_list_item_line(&blocks[i - 1]) && is_list_item_line(b);
            out.push_str(if tight { "\n" } else { "\n\n" });
        }
        out.push_str(b);
    }
    out
}

/// The markdown as the chunk modes read it: each numbered line's number marked.
fn marked(blocks: &[String], numbers: &[(usize, String)]) -> Option<String> {
    if numbers.is_empty() {
        return None;
    }
    let mut blocks: Vec<String> = blocks.iter().map(|b| settle(b)).collect();
    for (at, number) in numbers {
        let line = match blocks[*at].starts_with('#') {
            true => crate::list_number::mark_heading(&blocks[*at], number),
            false => crate::list_number::mark_item(&blocks[*at], number),
        };
        if let Some(line) = line {
            blocks[*at] = line;
        }
    }
    Some(join_blocks(&blocks).trim().to_string())
}

/// The markdown, the slide count, and each tracked change with the byte of the
/// markdown it sits at.
pub type Walked = (String, usize, Vec<(Revision, Option<usize>)>);

/// Byte offsets of the markdown blocks `found` names, in the settled text.
fn offsets<T>(blocks: &[String], found: Vec<(T, Option<usize>)>) -> Vec<(T, Option<usize>)> {
    if found.is_empty() {
        return found;
    }
    let mut at = 0;
    let starts: Vec<usize> = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| {
            if i > 0 {
                let tight = is_list_item_line(&blocks[i - 1]) && is_list_item_line(b);
                at += if tight { 1 } else { 2 };
            }
            let start = at;
            at += settle(b).len();
            start
        })
        .collect();
    found
        .into_iter()
        .map(|(r, block)| (r, block.and_then(|b| starts.get(b).copied())))
        .collect()
}

fn heading_count(e: &quick_xml::events::BytesStart) -> HeadingCount {
    let flag = |key: &[u8]| attr(e, key).is_some_and(|v| v == "true");
    HeadingCount {
        header: flag(b"text:is-list-header"),
        restart: flag(b"text:restart-numbering"),
        start: attr(e, b"text:start-value").and_then(|v| v.parse().ok()),
    }
}

fn heading_level(e: &quick_xml::events::BytesStart) -> Option<u8> {
    attr(e, b"text:outline-level")
        .and_then(|s| s.parse::<u8>().ok())
        .or(Some(1))
}

/// Walk `content.xml` into markdown.
///
/// Returns `Err` on malformed XML rather than the prefix parsed so far. A
/// mid-document syntax error means everything after it is unread and the amount
/// lost is unknowable, so returning the prefix with `Ok` made a document that
/// parsed 5% of the way indistinguishable from one that is 5% long. That is the
/// same contract — "structurally invalid raises, nothing-to-chunk returns `[]`" —
/// applied to ODF.
pub fn content_to_markdown(
    content_xml: &str,
    kind: OdfKind,
    image_names: &std::collections::HashMap<String, String>,
) -> Result<Walked, String> {
    Ok(walk(content_xml, kind, image_names, "")?.0)
}

pub(super) fn walk(
    content_xml: &str,
    kind: OdfKind,
    image_names: &std::collections::HashMap<String, String>,
    styles_xml: &str,
) -> Result<(Walked, Extras), String> {
    let mut reader = XmlReader::from_str(content_xml);
    reader.config_mut().trim_text(false);
    let mut w = Walker::new();
    let listed = content_xml.contains("<text:list ") || content_xml.contains("<text:list>");
    if listed || content_xml.contains("<text:h ") && outline_numbered(styles_xml) {
        w.lists.read(styles_xml);
    }
    let paged = kind == OdfKind::Text;
    let mut styles = BreakStyles::default();
    // Most files have no style that breaks a page.
    let breaks = |xml: &str| xml.contains(":break-before") || xml.contains(":break-after");
    if paged && (breaks(styles_xml) || breaks(content_xml)) {
        styles.read(styles_xml);
        styles.read(content_xml);
    }
    // Whether each open paragraph or heading breaks the page after it.
    let mut after: Vec<bool> = Vec::new();
    w.image_names = image_names.clone();
    let mut buf = Vec::new();
    // Open-element depth. quick-xml reports EOF, not an error, when input stops
    // between elements, so a file truncated at an element boundary — the common
    // real case, a partial download or upload — parsed "successfully" and
    // returned its prefix. Only a cut landing mid-markup raised. Counting the
    // depth catches both.
    let mut depth: i64 = 0;

    loop {
        // Read before the match: the scrutinee holds `reader` mutably borrowed
        // for the whole match, so an arm cannot ask it where it got to.
        let pos = reader.buffer_position();
        // Entity references arrive as their own event; fold them back into text.
        let mut spill = String::new();
        match read_event_folding_entities!(reader, &mut buf, &mut spill) {
            // Read here, whole: its text is not the document's.
            Ok(Event::Start(e)) if e.name().as_ref() == b"text:tracked-changes" => {
                w.changes.declare(&mut reader)?;
            }
            // Read here, whole, as tracked changes are.
            Ok(Event::Start(e)) if e.name().as_ref() == b"office:annotation" => {
                w.comment(&mut reader)?;
            }
            Ok(Event::Start(e)) if e.name().as_ref() == b"office:binary-data" => {
                let end = e.to_end().into_owned();
                let data = reader
                    .read_text(end.name())
                    .map_err(|e| format!("ODF content.xml is malformed at byte {pos}: {e}"))?;
                w.inline_picture(&data);
            }
            Ok(Event::Start(e))
                if matches!(
                    e.name().as_ref(),
                    b"presentation:header-decl"
                        | b"presentation:footer-decl"
                        | b"presentation:date-time-decl"
                ) =>
            {
                let header = e.name().as_ref() == b"presentation:header-decl";
                let text = read_element(&mut reader)?.text;
                if !text.is_empty() {
                    let to = match header {
                        true => &mut w.extras.headers,
                        false => &mut w.extras.footers,
                    };
                    to.push(text);
                }
            }
            Ok(Event::Start(e)) => {
                depth += 1;
                let name = e.name();
                w.lists.style(&e);
                match local(name.as_ref()) {
                    name @ (b"change" | b"change-start" | b"change-end") => {
                        w.changes.mark(name, &e)
                    }
                    b"p" | b"h" if paged && !w.in_note_body => {
                        let (before, then) = styles.of(attr(&e, b"text:style-name"));
                        if before {
                            w.page_break(w.blocks.len());
                        }
                        after.push(then);
                        if name.as_ref() == b"text:h" {
                            w.heading_level = heading_level(&e);
                            w.heading = heading_count(&e);
                        }
                    }
                    b"h" => {
                        w.heading_level = heading_level(&e);
                        w.heading = heading_count(&e);
                    }
                    b"image" => w.image(&e),
                    b"frame" => {
                        w.in_frame = true;
                        w.framed_table = false;
                        w.image = None;
                        w.description.clear();
                    }
                    // What the author wrote about the frame. `draw:name` is an
                    // automatic "Image1", so it is not alt text.
                    b"title" | b"desc" if w.in_frame => w.in_description = true,
                    b"text-box" if kind == OdfKind::Presentation => w.lists.text_box(),
                    b"list" => {
                        w.list_depth += 1;
                        w.lists.open(&e);
                    }
                    b"list-item" => {
                        w.in_list_item = true;
                        w.lists.item(&e);
                    }
                    b"list-header" => w.lists.no_item(),
                    b"table" => {
                        if paged && w.tables.is_empty() {
                            let (before, _) = styles.of(attr(&e, b"table:style-name"));
                            if before {
                                w.page_break(w.blocks.len());
                            }
                        }
                        w.framed_table |= w.in_frame;
                        w.tables.push(TableState::default());
                    }
                    b"table-row" => {
                        if let Some(t) = w.tables.last_mut() {
                            t.start_row(row_repeat(&e));
                        }
                    }
                    b"table-cell" | b"covered-table-cell" => {
                        if let Some(t) = w.tables.last_mut() {
                            t.in_cell = true;
                            t.cell_text.clear();
                            t.cell_repeat = cell_repeat(&e);
                            t.cell_span = cell_span(&e);
                        }
                    }
                    b"note" => {
                        w.endnote = attr(&e, b"text:note-class").is_some_and(|c| c == "endnote");
                    }
                    b"note-citation" => w.in_note_citation = true,
                    b"note-body" => w.in_note_body = true,
                    b"notes" => w.in_pres_notes = true,
                    b"page" if kind == OdfKind::Presentation => w.start_slide(),
                    b"a" => {
                        let href = attr(&e, b"xlink:href").unwrap_or_default();
                        w.link = Some((href, w.text.len()));
                    }
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                depth -= 1;
                let name = e.name();
                match local(name.as_ref()) {
                    // A note's paragraphs stay out of the one that refers to it.
                    b"p" | b"h" if w.in_note_body => w.note_buf.push(' '),
                    b"p" | b"h" => {
                        w.flush_paragraph();
                        if paged && after.pop() == Some(true) && w.tables.is_empty() {
                            w.page_break(w.blocks.len());
                        }
                    }
                    b"title" | b"desc" => {
                        w.in_description = false;
                        w.description.push(' ');
                    }
                    b"frame" => {
                        let alt = collapse_ws(&w.description);
                        w.description.clear();
                        w.in_frame = false;
                        w.framed_table = false;
                        if let Some((_, name, _)) = w.image.as_ref().filter(|_| w.slide_count > 0) {
                            let shown = (name.clone(), w.slide_count, alt.clone());
                            w.extras.shown.push(shown);
                        }
                        match w.image.take() {
                            Some((at, name, _)) if !alt.is_empty() => {
                                w.blocks[at] = format!("![{}]({name})", mark(&alt));
                            }
                            // No picture to carry it: it stays as words.
                            None => w.push_text(&alt),
                            _ => {}
                        }
                    }
                    b"a" => {
                        if let Some((href, start)) = w.link.take() {
                            if start <= w.text.len()
                                && w.text.is_char_boundary(start)
                                && !href.is_empty()
                            {
                                let label = w.text[start..].to_string();
                                w.text.truncate(start);
                                w.text.push_str(&format!("[{label}]({href})"));
                            }
                        }
                    }
                    b"list" => {
                        w.list_depth = w.list_depth.saturating_sub(1);
                        w.lists.close();
                        if w.list_depth == 0 {
                            w.in_list_item = false;
                        }
                    }
                    b"list-item" => {
                        w.in_list_item = w.list_depth > 0;
                        w.lists.no_item();
                    }
                    b"table-cell" | b"covered-table-cell" => {
                        if let Some(t) = w.tables.last_mut() {
                            let cell = collapse_ws(&t.cell_text);
                            let (rep, span) = (t.cell_repeat, t.cell_span);
                            t.push_cell(cell, rep, span, &mut w.repeat_budget);
                            t.in_cell = false;
                            t.cell_text.clear();
                            t.cell_repeat = 1;
                            t.cell_span = (1, 1);
                        }
                    }
                    b"table-row" => {
                        if let Some(t) = w.tables.last_mut() {
                            t.end_row(&mut w.repeat_budget);
                        }
                    }
                    b"table" => w.flush_table(),
                    b"note-citation" => w.in_note_citation = false,
                    b"note-body" => w.in_note_body = false,
                    b"note" => w.end_note(),
                    b"notes" => w.in_pres_notes = false,
                    b"page" if kind == OdfKind::Presentation => w.end_slide(),
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => match local(e.name().as_ref()) {
                b"tab" | b"s" => w.push_text(" "),
                b"soft-page-break" if paged && !w.in_note_body => w.soft_page_break(),
                b"list-style" | b"list-level-style-number" => w.lists.style(&e),
                // An empty heading still takes its count.
                b"h" if !w.in_note_body && w.tables.is_empty() => {
                    if w.in_list_item && w.list_depth > 0 {
                        w.lists.paragraph();
                    } else if let Some(level) = heading_level(&e) {
                        w.lists.heading(level, heading_count(&e));
                    }
                }
                b"line-break" => w.push_text("\n"),
                // An empty paragraph is still an item's first.
                b"p" if w.in_list_item && w.list_depth > 0 && w.tables.is_empty() => {
                    if !w.in_note_body {
                        w.lists.paragraph();
                    }
                }
                b"image" => w.image(&e),
                name @ (b"change" | b"change-start" | b"change-end") => w.changes.mark(name, &e),
                // An empty ODF cell is written `<table:table-cell/>`, which
                // quick-xml reports as Empty, not Start+End — so it never
                // reached the cell arms and no cell was pushed at all. Every
                // later cell in the row then shifted left into the wrong
                // column. Measured on odftoolkit_Presentation2.odp, where a
                // 3-column table rendered as one column.
                b"table-cell" | b"covered-table-cell" => {
                    if let Some(t) = w.tables.last_mut() {
                        let (rep, span) = (cell_repeat(&e), cell_span(&e));
                        t.push_cell(String::new(), rep, span, &mut w.repeat_budget);
                    }
                }
                _ => {}
            },
            Ok(Event::Text(t)) => {
                let decoded = t.decode().unwrap_or_default();
                if !decoded.is_empty() {
                    let txt = decode_entities(&decoded);
                    match w.in_description {
                        true => w.description.push_str(&txt),
                        false => w.push_text(&txt),
                    }
                }
            }
            Ok(Event::Eof) => {
                if depth > 0 {
                    return Err(format!(
                        "ODF content.xml ends with {depth} unclosed element(s) \
                         at byte {pos}: the document is truncated"
                    ));
                }
                if !crate::text_encoding::root_closes(content_xml.as_bytes()) {
                    return Err("the main document part is broken: content.xml is not XML".into());
                }
                break;
            }
            // Was `break`, which kept the prefix and reported success.
            Err(e) => return Err(format!("ODF content.xml is malformed at byte {pos}: {e}")),
            _ => {}
        }
        buf.clear();
    }

    let body = w.blocks.len();
    w.blocks.append(&mut w.notes);

    let changes = offsets(&w.blocks, std::mem::take(&mut w.changes).finish());
    let mut extras = w.extras;
    extras.marked = marked(&w.blocks, &w.numbers);
    extras.comments = offsets(&w.blocks, extras.comments);
    extras.merges = offsets(&w.blocks, extras.merges);
    if !extras.breaks.is_empty() {
        extras.breaks.push(((), Some(body)));
        extras.breaks = offsets(&w.blocks, extras.breaks);
    }
    Ok((
        (
            settle(&join_blocks(&w.blocks)).trim().to_string(),
            w.slide_count,
            changes,
        ),
        extras,
    ))
}
