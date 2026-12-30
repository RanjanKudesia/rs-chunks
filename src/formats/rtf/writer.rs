//! Emphasis-aware markdown writer for the RTF tokenizer.
//!
//! RTF marks formatting as state (`\b` on, `\b0` off) rather than as spans, so
//! the writer tracks what is currently *open* in the output and reconciles it
//! whenever the incoming run's formatting differs. It also owns the "line prefix"
//! used for headings and list markers, so those are emitted exactly once, at a
//! line start, and dropped again if the paragraph turns out to be empty.

use std::borrow::Cow;

use crate::formats::md::common::is_list_item_line;
use crate::formats::md::inline::{escape_block_start, mark, settle};
use crate::formats::md::origins::ink;
use crate::list_number::{
    mark as mark_number, mark_item, own_line, show_headings, split_mark, unnumbered,
};

/// Character formatting carried by a run.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Fmt {
    pub bold: bool,
    pub italic: bool,
}

impl Fmt {
    pub const NONE: Fmt = Fmt {
        bold: false,
        italic: false,
    };

    fn is_none(self) -> bool {
        self == Fmt::NONE
    }

    fn marker_len(self) -> usize {
        usize::from(self.bold) * 2 + usize::from(self.italic)
    }
}

#[derive(Default)]
pub struct Out {
    text: String,
    /// Formatting currently open (markers already written) in `text`.
    open: Fmt,
    /// Byte index in `text` just past the open markers.
    open_pos: usize,
    /// Emitted at the next line start, before any visible text.
    prefix: Option<String>,
    /// The number of the list item that prefix starts.
    number: Option<String>,
    /// The number painted for this paragraph, shown if it is a heading. It
    /// lasts until the paragraph's first text, whichever prefix gets there.
    heading_number: Option<String>,
    /// Byte index in `text` where an open link's label begins.
    link_label_start: Option<usize>,
    /// Where the document's own text starts on the current line.
    line_text: Option<usize>,
    /// Where in `text` each new page starts.
    breaks: Vec<usize>,
}

impl Out {
    /// Queue a heading marker or list marker for the current paragraph. Replaces
    /// any prefix not yet emitted.
    pub fn set_line_prefix(&mut self, prefix: String) {
        self.prefix = Some(prefix);
        self.number = None;
    }

    /// Queue a list marker whose line chunk text starts with `number`.
    pub fn set_item_prefix(&mut self, prefix: String, number: Option<String>) {
        self.prefix = Some(prefix);
        self.number = number;
    }

    pub fn set_heading_number(&mut self, number: Option<String>) {
        self.heading_number = number;
    }

    pub fn has_line_prefix(&self) -> bool {
        self.prefix.is_some()
    }

    /// Drop a prefix queued but not yet emitted.
    pub fn clear_line_prefix(&mut self) {
        self.prefix = None;
    }

    /// Append visible text carrying `want` formatting. Its characters are
    /// text: `finish` escapes any that would read as markup.
    pub fn push_text(&mut self, s: &str, want: Fmt) {
        let s = &*mark(s);
        if s.is_empty() {
            return;
        }
        self.flush_prefix();
        // A table row's text cannot open a block.
        let line = &self.text[self.text.rfind('\n').map_or(0, |i| i + 1)..];
        if self.line_text.is_none() && !line.starts_with('|') {
            self.line_text = Some(self.text.len());
        }
        if want == self.open {
            self.text.push_str(s);
            return;
        }
        // A span must not open on, or close around, whitespace — `** bold**` is
        // not emphasis to a markdown parser.
        let trimmed = s.trim_start_matches(char::is_whitespace);
        if trimmed.is_empty() {
            self.text.push_str(s);
            return;
        }
        let lead = &s[..s.len() - trimmed.len()];
        self.close_span();
        self.text.push_str(lead);
        self.open_span(want);
        self.text.push_str(trimmed);
    }

    pub fn push_char(&mut self, c: char, want: Fmt) {
        let mut buf = [0u8; 4];
        self.push_text(c.encode_utf8(&mut buf), want);
    }

    /// Append structural text (cell separators, markers) with no formatting.
    pub fn push_structural(&mut self, s: &str) {
        self.end_text();
        self.text.push_str(s);
    }

    /// Append a note's mark, ours and not the document's text.
    pub fn push_mark(&mut self, mark: &str) {
        self.flush_prefix();
        self.text.push_str(mark);
    }

    /// Open a markdown link: `[`, remembering where the label starts.
    pub fn open_link(&mut self) {
        self.close_span();
        self.text.push('[');
        self.link_label_start = Some(self.text.len());
    }

    /// Close a markdown link with its target.
    ///
    /// If nothing but whitespace was written since `open_link`, the `[` is
    /// taken back off and the bare url emitted instead — an empty `\fldrslt`
    /// would otherwise produce `[](url)`.
    pub fn close_link(&mut self, url: &str) {
        self.close_span();
        let Some(start) = self.link_label_start.take() else {
            return;
        };
        if self.text[start..].trim().is_empty() {
            self.text.truncate(start.saturating_sub(1));
            self.text.push_str(url);
        } else {
            self.text.push_str("](");
            self.text.push_str(url);
            self.text.push(')');
        }
    }

    /// Begin a markdown table row: `| ` at the start of a fresh line.
    ///
    /// A dedicated method rather than `set_line_prefix`, deliberately: the
    /// prefix slot is shared with headings and `\listtext`, and a `\pard`
    /// inside a cell can reach `clear_line_prefix`. A row opener must not be
    /// clobberable that way.
    pub fn open_row(&mut self) {
        self.end_text();
        self.prefix = None;
        self.heading_number = None;
        if !self.ends_with_newline() {
            self.text.push('\n');
        }
        self.text.push_str("| ");
    }

    /// Write `s` as a line of its own.
    pub fn push_line(&mut self, s: &str) {
        self.end_text();
        if !self.ends_with_newline() {
            self.text.push('\n');
        }
        self.text.push_str(s);
        self.text.push('\n');
    }

    /// End the current line. Any prefix queued for an empty paragraph is dropped.
    pub fn break_line(&mut self) {
        self.end_text();
        self.prefix = None;
        self.heading_number = None;
        self.text.push('\n');
    }

    pub fn ends_with_newline(&self) -> bool {
        self.text.is_empty() || self.text.ends_with('\n')
    }

    /// A new page starts here, at a line's start. `again` is false for a
    /// break that says no more than one already here.
    pub fn page_break(&mut self, again: bool) {
        self.end_text();
        let at = self.text.len();
        if again || self.breaks.last() != Some(&at) {
            self.breaks.push(at);
        }
    }

    /// Take back a break just made: the section after it starts no page.
    pub fn undo_page_break(&mut self, at: usize) {
        if self.breaks.last() == Some(&at) {
            self.breaks.pop();
        }
    }

    /// Bytes written so far.
    pub fn written(&self) -> usize {
        self.text.len()
    }

    /// The text, the same with its list numbers marked where it has any, and
    /// how many non-whitespace characters come before each new page.
    pub fn finish(mut self) -> (String, Option<String>, Vec<usize>) {
        self.end_text();
        let (mut from, mut inked) = (0, 0);
        let breaks = self
            .breaks
            .iter()
            .map(|&at| {
                inked += ink(&settle(&unnumbered(&show_headings(&self.text[from..at]))));
                from = at;
                inked
            })
            .collect();
        let text = normalize(&settle(&unnumbered(&show_headings(&self.text))));
        if split_mark(&self.text).is_none() {
            return (text, None, breaks);
        }
        // Escaped as written, then each mark moved to the same line of `text`:
        // a mark adds no line and leaves none blank.
        let marked = normalize(&settle(&self.text));
        let (mut list, mut blank) = (false, false);
        let marked = text
            .split('\n')
            .zip(marked.split('\n'))
            .map(|(line, marked)| {
                // Where the list the line is in ends.
                if is_list_item_line(line) {
                    list = true;
                } else if blank && !line.is_empty() && own_line(line).is_none() {
                    list = false;
                }
                blank = line.is_empty();
                if marked.starts_with('#') && split_mark(marked).is_some() {
                    return marked.to_string();
                }
                split_mark(marked)
                    .and_then(|(_, number, _)| mark_item(line, number))
                    .or_else(|| list.then(|| own_line(line)).flatten())
                    .unwrap_or_else(|| line.to_string())
            })
            .collect::<Vec<_>>()
            .join("\n");
        (text, Some(marked), breaks)
    }

    /// The line, or the document's part of it, is complete: close what is
    /// open and escape a start that would open a block.
    fn end_text(&mut self) {
        self.close_span();
        let Some(at) = self.line_text.take() else {
            return;
        };
        if let Some(Cow::Owned(escaped)) = self.text.get(at..).map(escape_block_start) {
            self.text.truncate(at);
            self.text.push_str(&escaped);
        }
    }

    fn flush_prefix(&mut self) {
        let heading_number = self.heading_number.take();
        let Some(prefix) = self.prefix.take() else {
            return;
        };
        self.close_span();
        if !self.ends_with_newline() {
            self.text.push('\n');
        }
        self.text.push_str(&prefix);
        let number = self.number.take();
        let number = if prefix.starts_with('#') {
            heading_number
        } else {
            number
        };
        if let Some(number) = number {
            self.text.push_str(&mark_number(&number, ""));
        }
    }

    fn open_span(&mut self, want: Fmt) {
        if want.bold {
            self.text.push_str("**");
        }
        if want.italic {
            self.text.push('*');
        }
        self.open = want;
        self.open_pos = self.text.len();
    }

    /// Close whatever is open, keeping the markers tight against the text.
    fn close_span(&mut self) {
        if self.open.is_none() {
            return;
        }
        let body = &self.text[self.open_pos..];
        if body.trim().is_empty() {
            // Nothing was emphasised — drop the opening markers again.
            let ws = body.to_string();
            self.text.truncate(self.open_pos - self.open.marker_len());
            self.text.push_str(&ws);
        } else {
            let keep = self.open_pos + body.trim_end_matches(char::is_whitespace).len();
            let tail = self.text[keep..].to_string();
            self.text.truncate(keep);
            if self.open.italic {
                self.text.push('*');
            }
            if self.open.bold {
                self.text.push_str("**");
            }
            self.text.push_str(&tail);
        }
        self.open = Fmt::NONE;
        self.open_pos = self.text.len();
    }
}

/// Collapse excess blank lines / trailing whitespace into clean markdown-ish text.
fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blank_run = 0;
    for line in s.split('\n') {
        let t = line.trim_end();
        if t.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 2 {
                out.push('\n');
            }
        } else {
            blank_run = 0;
            out.push_str(t.trim_start_matches(' '));
            out.push('\n');
        }
    }
    out.trim().to_string()
}
