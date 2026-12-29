//! Markdown list lines, for the formats that write lists level by level.
//!
//! CommonMark nests a list item only when it is indented to its parent's
//! CONTENT column: 2 under `- `, 3 under `1. `, 4 under `10. `. A fixed two
//! spaces per level therefore nests bullets but silently flattens every
//! numbered sub-list into siblings, so the indent is taken from the marker
//! actually written for the parent.

use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct MdList {
    /// `(numId, ilvl)` -> last number written.
    counters: HashMap<(u32, u8), u32>,
    /// Open ancestors: `(ilvl, content column)`, shallowest first.
    open: Vec<(u8, usize)>,
}

impl MdList {
    /// A non-list block ends the list: numbering and nesting restart.
    pub(crate) fn clear(&mut self) {
        self.counters.clear();
        self.open.clear();
    }

    /// `number`: Word's counter value for the item when its numbering is
    /// known; otherwise a local count is used (and restarts with the list).
    pub(crate) fn line(
        &mut self,
        num_id: u32,
        level: u8,
        ordered: bool,
        number: Option<u32>,
        text: &str,
    ) -> String {
        // The parent is the nearest open item at a SHALLOWER level. A level
        // with none above it (a list that opens at "List Bullet 2") is a
        // top-level item: markdown has no way to nest under nothing.
        while self.open.last().is_some_and(|&(l, _)| l >= level) {
            self.open.pop();
        }
        let indent = self.open.last().map_or(0, |&(_, col)| col);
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
    /// `None` for a number Markdown cannot write: a negative one.
    pub(crate) fn read(&mut self, level: u8, marker: &str) -> Option<u32> {
        let last = &mut self.0[usize::from(level).min(8)];
        let core = marker.trim_start_matches('(').trim_end_matches(['.', ')']);
        let core = core.rsplit('.').next().unwrap_or(core);
        let value = if core.bytes().all(|b| b.is_ascii_digit()) {
            core.parse().ok()
        } else if core.bytes().all(|b| b.is_ascii_alphabetic()) {
            let lower = core.to_ascii_lowercase();
            // `aa` is 27 to HTML and to Word alike; `bb` is Word's 28.
            let letters = lower.bytes().try_fold(0u32, |n, b| {
                n.checked_mul(26)?.checked_add(u32::from(b - b'a') + 1)
            });
            // `i.`, `v.`, `c.`: the reading that follows the last one, else
            // the usual one.
            let roman = roman_value(&lower);
            let next = last.map(|n| n.saturating_add(1));
            match roman {
                Some(r) if letters == next => letters.or(Some(r)),
                Some(r) if Some(r) == next => Some(r),
                Some(r) if lower.len() > 1 || "ivx".contains(&lower) => Some(r),
                _ => letters,
            }
        } else {
            None
        };
        *last = value.or(*last);
        // CommonMark reads nine digits.
        value.filter(|&n| n < 1_000_000_000)
    }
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
    use super::MdList;

    #[test]
    fn numbered_children_indent_to_the_parent_content_column() {
        let mut l = MdList::default();
        assert_eq!(l.line(1, 0, true, None, "a"), "1. a\n");
        assert_eq!(l.line(2, 1, true, None, "b"), "   1. b\n");
        assert_eq!(l.line(2, 2, false, None, "c"), "      - c\n");
        assert_eq!(l.line(1, 0, true, None, "d"), "2. d\n");
        // A sub-list under the next item is a new one, as in Word.
        assert_eq!(l.line(2, 1, true, None, "e"), "   1. e\n");
    }

    #[test]
    fn word_numbers_win_and_continuation_lines_stay_in_the_item() {
        let mut l = MdList::default();
        // lists.docx: the numbered list resumes after a heading at 9.
        assert_eq!(l.line(5, 0, true, Some(9), "Prepare"), "9. Prepare\n");
        assert_eq!(l.continuation("second line"), "   second line\n");
        assert_eq!(l.line(5, 0, true, Some(10), "Load"), "10. Load\n");
        // No numbering known (a list by style name only): local count.
        let mut l = MdList::default();
        assert_eq!(l.line(0, 0, true, None, "a"), "1. a\n");
        assert_eq!(l.line(0, 0, true, None, "b"), "2. b\n");
    }

    #[test]
    fn wide_markers_and_bullets() {
        let mut l = MdList::default();
        for _ in 0..9 {
            l.line(1, 0, true, None, "x");
        }
        assert_eq!(l.line(1, 0, true, None, "ten"), "10. ten\n");
        assert_eq!(l.line(0, 1, false, None, "kid"), "    - kid\n");
        let mut b = MdList::default();
        assert_eq!(b.line(0, 0, false, None, "a"), "- a\n");
        assert_eq!(b.line(0, 1, false, None, "b"), "  - b\n");
    }

    #[test]
    fn orphan_levels_do_not_invent_indentation() {
        let mut l = MdList::default();
        // Opens at level 1: nothing to nest under, so it is a top-level item.
        assert_eq!(l.line(0, 1, false, None, "a"), "- a\n");
        assert_eq!(l.line(0, 2, false, None, "b"), "  - b\n");
        assert_eq!(l.line(0, 1, false, None, "c"), "- c\n");
        l.clear();
        assert_eq!(l.line(0, 3, false, None, "d"), "- d\n");
    }
}
