//! Markdown list lines, for the formats that write lists level by level.
//!
//! CommonMark nests a list item only when it is indented to its parent's
//! CONTENT column: 2 under `- `, 3 under `1. `, 4 under `10. `. A fixed two
//! spaces per level therefore nests bullets but silently flattens every
//! numbered sub-list into siblings, so the indent is taken from the marker
//! actually written for the parent.

use std::borrow::Cow;
use std::collections::HashMap;

use super::inline::literal;
use crate::list_number::{is_marked, multilevel};

#[derive(Default)]
pub(crate) struct MdList {
    /// `(numId, ilvl)` -> last number written.
    counters: HashMap<(u32, u8), u32>,
    /// Open ancestors: `(ilvl, content column)`, shallowest first.
    open: Vec<(u8, usize)>,
    /// The same of the list a paragraph or other content broke off.
    above: Vec<(u8, usize)>,
}

impl MdList {
    /// A non-list block ends the list: numbering restarts, and so does the
    /// nesting, but for an item that was under another before the block.
    pub(crate) fn clear(&mut self) {
        self.counters.clear();
        if let Some(&(first, _)) = self.open.first() {
            self.above.retain(|&(l, _)| l < first);
            self.above.append(&mut self.open);
        }
    }

    /// `number`: Word's counter value for the item when its numbering is
    /// known; otherwise a local count is used (and restarts with the list).
    /// `marker`: what the document prints, where that is a number.
    pub(crate) fn line(
        &mut self,
        num_id: u32,
        level: u8,
        ordered: bool,
        number: Option<u32>,
        marker: Option<&str>,
        text: &str,
    ) -> String {
        // `10.48.` is no Markdown number: a bullet that says it.
        let said = marker.filter(|m| multilevel(m));
        let ordered = ordered && said.is_none();
        let text = match said {
            // A copy for chunking marks the number itself.
            Some(m) if !is_marked(text) => format!("{} {text}", literal(m)).into(),
            _ => Cow::Borrowed(text),
        };
        // The parent is the nearest open item at a SHALLOWER level. A level
        // with none above it (a list that opens at "List Bullet 2") is a
        // top-level item: markdown has no way to nest under nothing.
        while self.open.last().is_some_and(|&(l, _)| l >= level) {
            self.open.pop();
        }
        // Under an item on the far side of what broke the list off: at most 3
        // spaces, as 4 would make a code block.
        self.above.retain(|&(l, _)| l < level);
        let indent = match self.open.last() {
            Some(&(_, col)) => col,
            None => self.above.last().map_or(0, |&(_, col)| col.min(3)),
        };
        if number.is_none() {
            // Counted here: a new item starts any list under it afresh, and a
            // bullet ends the numbering at its own level.
            self.counters
                .retain(|&(_, l), _| l < level || ordered && l == level);
        }
        let marker = if ordered {
            let n = self.counters.entry((num_id, level)).or_insert(0);
            *n = number.unwrap_or(*n + 1);
            format!("{n}. ")
        } else {
            "- ".to_string()
        };
        self.open.push((level, indent + marker.len()));
        format!("{}{marker}{text}\n", " ".repeat(indent))
    }

    /// A further line of the current item (a soft line break inside it):
    /// indented to the item's content column, so it stays in that item.
    pub(crate) fn continuation(&mut self, text: &str) -> String {
        let indent = self.open.last().map_or(0, |&(_, col)| col);
        format!("{}{text}\n", " ".repeat(indent))
    }

    /// One more paragraph of the last item at `level`, after any list in it.
    pub(crate) fn paragraph(&mut self, level: u8, text: &str) -> String {
        while self.open.last().is_some_and(|&(l, _)| l > level) {
            self.open.pop();
        }
        format!("\n{}", self.continuation(text))
    }
}

/// Reads the number back out of each marker of one list, `"12."`, `"c)"` or
/// `"iv."`, since Markdown writes them all in decimal.
#[derive(Default)]
pub(crate) struct MarkerValues([Option<u32>; 9]);

impl MarkerValues {
    /// The number of an item of a JSON document.
    pub(crate) fn of(
        &mut self,
        level: u8,
        marker: Option<&str>,
        number: Option<Option<u32>>,
    ) -> Option<u32> {
        let read = marker.and_then(|m| self.read(level, m));
        number.unwrap_or(read)
    }

    /// What the JSON must say of an item numbered `number`, so that [`Self::of`]
    /// finds it: nothing where its marker reads so.
    pub(crate) fn said(
        &mut self,
        level: u8,
        marker: Option<&str>,
        number: Option<u32>,
    ) -> Option<Option<u32>> {
        let read = marker.and_then(|m| self.read(level, m));
        (read != number).then_some(number)
    }

    /// `None` where the marker holds no number.
    pub(crate) fn read(&mut self, level: u8, marker: &str) -> Option<u32> {
        let last = &mut self.0[usize::from(level).min(8)];
        // `2` of `1.2.`, `iv` of `(iv)`, `第3章`.
        let core = marker
            .trim_end_matches(|c: char| !c.is_alphanumeric())
            .rsplit(|c: char| !c.is_alphanumeric())
            .next()
            .filter(|core| !core.is_empty())?;
        let value = if core.bytes().all(|b| b.is_ascii_alphabetic()) {
            let lower = core.to_ascii_lowercase();
            let first = lower.as_bytes()[0];
            // After `z`, HTML writes `aa`, `ab` and Word `aa`, `bb`.
            let html = lower.bytes().try_fold(0u32, |n, b| {
                n.checked_mul(26)?.checked_add(u32::from(b - b'a') + 1)
            });
            let word = (lower.bytes().all(|b| b == first))
                .then(|| (lower.len() as u32 - 1) * 26 + u32::from(first - b'a') + 1);
            let roman = roman_value(&lower);
            // `i.`, `v.`, `c.`, `bb.`: the reading that follows the last one,
            // else the usual one.
            let next = last.map(|n| n.saturating_add(1));
            let usual = roman.filter(|_| lower.len() > 1 || "ivx".contains(&lower));
            [html, word, roman]
                .into_iter()
                .find(|n| n.is_some() && *n == next)
                .flatten()
                .or(usual)
                .or(word)
                .or(html)
        } else {
            core.rsplit(|c: char| !c.is_ascii_digit())
                .find(|digits| !digits.is_empty())
                .and_then(|digits| digits.parse().ok())
        };
        *last = value.or(*last);
        value
    }
}

/// Whether Markdown reads `n.` as a list number: nine digits at most.
pub(crate) fn writable(n: &u32) -> bool {
    *n < 1_000_000_000
}

fn roman_value(s: &str) -> Option<u32> {
    let mut total = 0u32;
    let mut above = 0;
    for b in s.bytes().rev() {
        let v: u32 = match b {
            b'i' => 1,
            b'v' => 5,
            b'x' => 10,
            b'l' => 50,
            b'c' => 100,
            b'd' => 500,
            b'm' => 1000,
            _ => return None,
        };
        total = if v < above {
            total.checked_sub(v)?
        } else {
            total.checked_add(v)?
        };
        above = v;
    }
    (crate::list_number::roman(total) == s).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::{MarkerValues, MdList};

    #[test]
    fn numbers_read_back_from_markers() {
        let read = |markers: &[&str]| -> Vec<u32> {
            let mut values = MarkerValues::default();
            markers
                .iter()
                .map(|m| values.read(0, m).unwrap_or(0))
                .collect()
        };
        assert_eq!(read(&["9.", "1.12.", "第3章", "•"]), [9, 12, 3, 0]);
        assert_eq!(read(&["i.", "ii.", "iii)", "(iv)"]), [1, 2, 3, 4]);
        assert_eq!(read(&["g.", "h.", "i.", "j."]), [7, 8, 9, 10]);
        assert_eq!(read(&["z.", "aa.", "ab."]), [26, 27, 28]);
        assert_eq!(read(&["(aa)", "(bb)"]), [27, 28]);
        assert_eq!(read(&["c)", "Article IV."]), [3, 4]);
    }

    #[test]
    fn numbered_children_indent_to_the_parent_content_column() {
        let mut l = MdList::default();
        assert_eq!(l.line(1, 0, true, None, None, "a"), "1. a\n");
        assert_eq!(l.line(2, 1, true, None, None, "b"), "   1. b\n");
        assert_eq!(l.line(2, 2, false, None, None, "c"), "      - c\n");
        assert_eq!(l.line(1, 0, true, None, None, "d"), "2. d\n");
        // A sub-list under the next item is a new one, as in Word.
        assert_eq!(l.line(2, 1, true, None, None, "e"), "   1. e\n");
    }

    #[test]
    fn word_numbers_win_and_continuation_lines_stay_in_the_item() {
        let mut l = MdList::default();
        // lists.docx: the numbered list resumes after a heading at 9.
        assert_eq!(l.line(5, 0, true, Some(9), None, "Prepare"), "9. Prepare\n");
        assert_eq!(l.continuation("second line"), "   second line\n");
        assert_eq!(l.line(5, 0, true, Some(10), None, "Load"), "10. Load\n");
        // No numbering known (a list by style name only): local count.
        let mut l = MdList::default();
        assert_eq!(l.line(0, 0, true, None, None, "a"), "1. a\n");
        assert_eq!(l.line(0, 0, true, None, None, "b"), "2. b\n");
    }

    #[test]
    fn wide_markers_and_bullets() {
        let mut l = MdList::default();
        for _ in 0..9 {
            l.line(1, 0, true, None, None, "x");
        }
        assert_eq!(l.line(1, 0, true, None, None, "ten"), "10. ten\n");
        assert_eq!(l.line(0, 1, false, None, None, "kid"), "    - kid\n");
        let mut b = MdList::default();
        assert_eq!(b.line(0, 0, false, None, None, "a"), "- a\n");
        assert_eq!(b.line(0, 1, false, None, None, "b"), "  - b\n");
    }

    #[test]
    fn orphan_levels_do_not_invent_indentation() {
        let mut l = MdList::default();
        // Opens at level 1: nothing to nest under, so it is a top-level item.
        assert_eq!(l.line(0, 1, false, None, None, "a"), "- a\n");
        assert_eq!(l.line(0, 2, false, None, None, "b"), "  - b\n");
        assert_eq!(l.line(0, 1, false, None, None, "c"), "- c\n");
        // Broken off, and deeper than the top: still under it.
        l.clear();
        assert_eq!(l.line(0, 3, false, None, None, "d"), "  - d\n");
    }
}
