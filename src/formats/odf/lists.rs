//! What number each list item shows: `text:list-style` says the form, the
//! `text:list` elements say where a count starts and goes on.

use std::collections::HashMap;

use quick_xml::events::{BytesStart, Event};

use super::text::{attr, local};
use crate::list_number::{columns, letters, roman};

/// ODF defines no more levels than this.
const LEVELS: usize = 10;
/// The longest number written.
const MAX_NUMBER_BYTES: usize = 255;
/// The longest prefix or suffix kept, in characters.
const MAX_AFFIX: usize = 32;

/// A numbered level of a list style.
#[derive(Debug, Clone, Default)]
struct Level {
    format: String,
    prefix: String,
    suffix: String,
    start: u32,
    /// How many levels the number shows: `2.1` shows two.
    display: usize,
    /// `aa`, `bb` rather than `aa`, `ab`.
    sync: bool,
    /// `Section %1%.%2%`: the whole number, in place of the affixes.
    template: Option<String>,
    /// Letters and Roman numerals show as digits.
    legal: bool,
}

impl Level {
    /// `n` in this level's format, `None` for one we cannot write.
    fn count(&self, n: u32) -> Option<String> {
        let word = |s: fn(u32) -> String| if n == 0 { n.to_string() } else { s(n) };
        let letter = word(if self.sync { letters } else { columns });
        Some(match self.format.as_str() {
            "1" => n.to_string(),
            "a" => letter,
            "A" => letter.to_ascii_uppercase(),
            "i" => roman(n),
            "I" => roman(n).to_ascii_uppercase(),
            // `01, 02, 03, ...`
            f => {
                let first = f.split(',').next().unwrap_or_default();
                let zeros = first.strip_suffix('1')?;
                let padded = (1..=4).contains(&zeros.len()) && zeros.bytes().all(|b| b == b'0');
                padded.then(|| format!("{n:0width$}", width = first.len()))?
            }
        })
    }
}

/// Where each level of one list stands.
type Counts = [Option<u32>; LEVELS];

/// What a numbered level looks like: a text box counts on while it lasts.
type Form = (String, String, String, u32);

/// What a list line shows.
pub(super) struct Item {
    /// Its level numbers it.
    pub ordered: bool,
    /// The count, for markdown.
    pub number: Option<u32>,
    /// The number as the document shows it, on the item's first paragraph.
    pub marker: Option<String>,
}

/// What a `text:h` says of its own count.
#[derive(Default, Clone, Copy)]
pub(super) struct HeadingCount {
    pub header: bool,
    pub restart: bool,
    pub start: Option<u32>,
}

/// Whether the outline style numbers any level: most name one and number none.
pub(super) fn outline_numbered(styles: &str) -> bool {
    styles.split("outline-level-style ").skip(1).any(|rest| {
        let tag = rest.split('>').next().unwrap_or(rest);
        let empty = tag.contains("num-format=\"\"") || tag.contains("num-format=''");
        tag.contains("num-format=") && !empty
    })
}

#[derive(Default)]
pub(super) struct Lists {
    /// `text:outline-style`'s name, and where its headings stand.
    outline: Option<String>,
    outline_counts: Counts,
    /// Style name -> its levels, `None` where one is not numbered.
    styles: HashMap<String, Vec<Option<Level>>>,
    /// The style the levels being read belong to.
    style: Option<String>,
    /// The open lists' style names, outermost first.
    open: Vec<Option<String>>,
    counts: Counts,
    id: Option<String>,
    by_id: HashMap<String, Counts>,
    by_style: HashMap<String, Counts>,
    /// In a presentation, the form last numbered at each level of the text
    /// box. A slide counts its paragraphs, not its `text:list` elements.
    boxed: Option<[Option<Form>; LEVELS]>,
    /// An item whose first paragraph is still to come, with its
    /// `text:start-value`.
    pending: Option<Option<u32>>,
}

fn start_value(e: &BytesStart) -> Option<u32> {
    attr(e, b"text:start-value").and_then(|v| v.parse().ok())
}

fn affix(e: &BytesStart, key: &[u8]) -> String {
    let value = attr(e, key).unwrap_or_default();
    value.chars().take(MAX_AFFIX).collect()
}

impl Lists {
    /// Add the list styles of `styles.xml`; those of `content.xml` come to
    /// [`Self::style`] as the walk meets them, and replace these.
    pub(super) fn read(&mut self, xml: &str) {
        // A part without a numbered level changes nothing: not worth a parse.
        if !xml.contains("list-level-style-number") && !outline_numbered(xml) {
            return;
        }
        let mut reader = quick_xml::Reader::from_str(xml);
        while let Ok(event) = reader.read_event() {
            match &event {
                Event::Start(e) | Event::Empty(e) => self.style(e),
                Event::Eof => break,
                _ => {}
            }
        }
    }

    /// An element that may be a list style or one of its numbered levels.
    pub(super) fn style(&mut self, e: &BytesStart) {
        match local(e.name().as_ref()) {
            name @ (b"list-style" | b"outline-style") => {
                self.style = attr(e, b"style:name");
                if name == b"outline-style" {
                    self.outline = self.style.clone();
                }
                if let Some(name) = &self.style {
                    self.styles.insert(name.clone(), vec![None; LEVELS]);
                }
            }
            b"list-level-style-number" | b"outline-level-style" => {
                let level = attr(e, b"text:level").and_then(|v| v.parse::<usize>().ok());
                let format = attr(e, b"style:num-format").unwrap_or_default();
                let slot = self
                    .style
                    .as_ref()
                    .and_then(|n| self.styles.get_mut(n))
                    .zip(level.and_then(|l| l.checked_sub(1)))
                    .and_then(|(levels, l)| levels.get_mut(l));
                let Some(slot) = slot.filter(|_| !format.is_empty()) else {
                    return;
                };
                let display = attr(e, b"text:display-levels").and_then(|v| v.parse().ok());
                *slot = Some(Level {
                    format,
                    prefix: affix(e, b"style:num-prefix"),
                    suffix: affix(e, b"style:num-suffix"),
                    start: start_value(e).unwrap_or(1),
                    display: display.unwrap_or(1),
                    sync: attr(e, b"style:num-letter-sync").is_some_and(|v| v == "true"),
                    template: attr(e, b"style:num-list-format")
                        .filter(|t| t.len() <= MAX_NUMBER_BYTES),
                    legal: attr(e, b"loext:is-legal").is_some_and(|v| v == "true"),
                });
            }
            _ => {}
        }
    }

    /// A presentation's `draw:text-box` opens.
    pub(super) fn text_box(&mut self) {
        self.boxed = Some(Default::default());
        self.counts = Default::default();
    }

    /// A `text:list` opens.
    pub(super) fn open(&mut self, e: &BytesStart) {
        let own = attr(e, b"text:style-name");
        // A nested list without a style of its own has its parent's.
        let style = own.or_else(|| self.open.last().cloned().flatten());
        if self.open.is_empty() && self.boxed.is_none() {
            let continued = attr(e, b"text:continue-list").and_then(|id| self.by_id.get(&id));
            let same = attr(e, b"text:continue-numbering")
                .is_some_and(|v| v == "true")
                .then(|| style.as_ref().and_then(|s| self.by_style.get(s)))
                .flatten();
            self.counts = continued.or(same).copied().unwrap_or_default();
            self.id = attr(e, b"xml:id");
        }
        self.open.push(style);
    }

    pub(super) fn close(&mut self) {
        let style = self.open.pop().flatten();
        if !self.open.is_empty() {
            return;
        }
        if let Some(id) = self.id.take() {
            self.by_id.insert(id, self.counts);
        }
        if let Some(style) = style {
            self.by_style.insert(style, self.counts);
        }
    }

    pub(super) fn item(&mut self, e: &BytesStart) {
        self.pending = Some(start_value(e));
    }

    /// A `text:list-header`, or the end of an item: nothing left to number.
    pub(super) fn no_item(&mut self) {
        self.pending = None;
    }

    /// A paragraph or heading of a list item: the item's first one takes the
    /// count.
    pub(super) fn paragraph(&mut self) -> Item {
        let plain = Item {
            ordered: false,
            number: None,
            marker: None,
        };
        let Some(depth) = self.open.len().checked_sub(1) else {
            return plain;
        };
        let at = depth.min(LEVELS - 1);
        let first = self.pending.take();
        let levels = self.open[depth].as_ref().and_then(|s| self.styles.get(s));
        let level = levels.and_then(|l| l[at].as_ref());
        if let Some(start) = first {
            // Sub-lists count afresh under each item.
            self.counts[at + 1..].fill(None);
            if let Some(forms) = &mut self.boxed {
                let form = level.map(|l| {
                    let affixes = (l.prefix.clone(), l.suffix.clone());
                    (l.format.clone(), affixes.0, affixes.1, l.start)
                });
                if forms[at] != form {
                    self.counts[at] = None;
                }
                forms[at + 1..].fill(None);
                forms[at] = form;
            }
            if let Some(level) = level {
                let next = self.counts[at].map(|n| n.saturating_add(1));
                self.counts[at] = Some(start.or(next).unwrap_or(level.start));
            }
        }
        let (Some(levels), Some(level)) = (levels, level) else {
            return plain;
        };
        let marker = first.and_then(|_| marker(levels, level, at, &self.counts));
        Item {
            ordered: true,
            number: self.counts[at],
            marker,
        }
    }

    /// A heading outside any list, at outline level `level` (from 1): the
    /// number the outline style gives it.
    pub(super) fn heading(&mut self, level: u8, count: HeadingCount) -> Option<String> {
        let levels = self.outline.as_ref().and_then(|n| self.styles.get(n))?;
        if count.header {
            return None;
        }
        let at = usize::from(level.max(1) - 1).min(LEVELS - 1);
        self.outline_counts[at + 1..].fill(None);
        let level = levels[at].as_ref()?;
        let next = self.outline_counts[at].map(|n| n.saturating_add(1));
        let start = match count.restart {
            true => Some(count.start.unwrap_or(level.start)),
            false => next,
        };
        self.outline_counts[at] = Some(start.unwrap_or(level.start));
        marker(levels, level, at, &self.outline_counts)
    }
}

fn marker(levels: &[Option<Level>], level: &Level, at: usize, counts: &Counts) -> Option<String> {
    level.count(1)?;
    let shown = |k: usize| {
        let shown = levels[k].as_ref()?;
        let n = counts[k].unwrap_or(shown.start);
        match level.legal && !shown.format.starts_with('0') {
            true => Some(n.to_string()),
            false => shown.count(n),
        }
    };
    let mut marker = match &level.template {
        Some(template) => (0..=at).fold(template.clone(), |out, k| {
            let place = format!("%{}%", k + 1);
            match out.contains(&place) {
                true => out.replace(&place, &shown(k).unwrap_or_default()),
                false => out,
            }
        }),
        None => {
            let from = (at + 1).saturating_sub(level.display.max(1));
            let parts: Vec<String> = (from..=at).filter_map(shown).collect();
            format!("{}{}{}", level.prefix, parts.join("."), level.suffix)
        }
    };
    marker = crate::list_number::own_text(&marker).replace(['\n', '\r'], "");
    let mut end = marker.len().min(MAX_NUMBER_BYTES);
    while !marker.is_char_boundary(end) {
        end -= 1;
    }
    let marker = marker[..end].trim();
    (!marker.is_empty()).then(|| marker.to_string())
}
