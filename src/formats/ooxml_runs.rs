//! One paragraph's runs, and the ONE function that turns them into chunk text.
//!
//! Shared by the OOXML formats that split text into formatting runs: DOCX (as
//! `docx::runs`) and PPTX. Within a format, both producers of the chunkers'
//! input use it: the fast walker (from the XML) and `lower()` (from the JSON
//! document's spans). Text rendered by the same function from the same runs
//! cannot drift.
//!
//! What it replaced: each run was trimmed, emphasis-wrapped and space-joined
//! onto the paragraph (`push_text`). A word split across formatting runs got
//! a space inside it (`юбо қ риш`, `Hope this works .`) and the markers were
//! per run (`**юбо** **қ** **риш**`). Here runs are joined verbatim, adjacent
//! runs with the same emphasis are merged before marking, and markers wrap
//! only a run's non-whitespace core — `** x**` is not emphasis in CommonMark.

pub(super) const BOLD: u8 = 1;
pub(super) const ITALIC: u8 = 2;

/// A paragraph's text, verbatim, plus where each formatting run ends.
/// One buffer instead of a String per run: the walker builds one of these for
/// every paragraph, so allocation matters.
#[derive(Debug, Default, Clone)]
pub(super) struct Runs {
    text: String,
    /// `(end offset, emphasis bits)`, in order. Adjacent equal runs merged.
    marks: Vec<(usize, u8)>,
}

/// Whose emphasis a character put into [`Runs`] takes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Stands {
    /// The run that ends there, or goes on past it.
    RunBefore,
    /// The run that holds what follows.
    RunAfter,
    /// None: it is a run of its own.
    Alone,
}

impl Runs {
    pub fn clear(&mut self) {
        self.text.clear();
        self.marks.clear();
    }

    pub fn push_str(&mut self, s: &str) {
        self.text.push_str(s);
    }

    pub fn push(&mut self, c: char) {
        self.text.push(c);
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// A copy with each `(at, c, stands)` of `marks`, sorted by place, put at
    /// byte `at` (a char boundary).
    pub fn with(&self, mut marks: Vec<(usize, char, Stands)>) -> Runs {
        // Beside a mark that stands alone, a mark does too.
        for i in 1..marks.len() {
            if marks[i - 1].0 == marks[i].0
                && (marks[i - 1].2, marks[i].2) == (Stands::Alone, Stands::RunBefore)
            {
                marks[i].2 = Stands::Alone;
            }
        }
        for i in (1..marks.len()).rev() {
            if marks[i - 1].0 == marks[i].0
                && (marks[i - 1].2, marks[i].2) == (Stands::RunAfter, Stands::Alone)
            {
                marks[i - 1].2 = Stands::Alone;
            }
        }
        let mut out = Runs::default();
        let mut ends = self.marks.iter().copied().peekable();
        let mut done = 0;
        for (at, c, stands) in marks {
            while let Some((end, bits)) =
                ends.next_if(|m| m.0 < at || m.0 == at && stands != Stands::RunBefore)
            {
                out.text.push_str(&self.text[done..end]);
                out.marks.push((out.text.len(), bits));
                done = end;
            }
            out.text.push_str(&self.text[done..at]);
            done = at;
            if stands == Stands::Alone {
                // The run around it goes on after it.
                if out.text.len() > start_of_tail(&out.marks) {
                    let bits = ends.peek().map_or(0, |m| m.1);
                    out.marks.push((out.text.len(), bits));
                }
                out.text.push(c);
                out.marks.push((out.text.len(), 0));
            } else {
                out.text.push(c);
            }
        }
        for (end, bits) in ends {
            out.text.push_str(&self.text[done..end]);
            out.marks.push((out.text.len(), bits));
            done = end;
        }
        out.text.push_str(&self.text[done..]);
        out
    }

    /// Whether the words between `from` and `to` all have the same emphasis.
    pub fn uniform(&self, from: usize, to: usize) -> bool {
        let first = self.marks.partition_point(|m| m.0 <= from);
        let mut start = from;
        let mut seen = None;
        let tail = (self.text.len(), 0);
        for &(end, bits) in self.marks[first..].iter().chain([&tail]) {
            if start >= to {
                break;
            }
            let end = end.min(to);
            if !self.text[start..end].trim().is_empty() && *seen.get_or_insert(bits) != bits {
                return false;
            }
            start = end;
        }
        true
    }

    /// End the current run: everything pushed since the previous close has
    /// this emphasis.
    pub fn close(&mut self, bold: bool, italic: bool) {
        let start = self.marks.last().map_or(0, |m| m.0);
        let end = self.text.len();
        if end == start {
            return;
        }
        let bits = (bold as u8 * BOLD) | (italic as u8 * ITALIC);
        match self.marks.last_mut() {
            Some(last) if last.1 == bits => last.0 = end,
            _ => self.marks.push((end, bits)),
        }
    }

    /// Chunk text: one string per soft-line segment (`<w:br/>` arrives as
    /// "\n"), each with emphasis markers, repeated spaces collapsed, and edge
    /// whitespace trimmed. Empty segments are dropped.
    pub fn segments(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seg = String::new();
        let mut start = 0;
        // Text after the last close (a run never closed) counts as plain.
        let tail = (self.text.len() > start_of_tail(&self.marks)).then_some((self.text.len(), 0u8));
        for (end, bits) in self.marks.iter().copied().chain(tail) {
            let mut lines = self.text[start..end].split('\n');
            if let Some(first) = lines.next() {
                emit(&mut seg, first, bits);
            }
            for line in lines {
                finish(&mut seg, &mut out);
                emit(&mut seg, line, bits);
            }
            start = end;
        }
        finish(&mut seg, &mut out);
        out
    }
}

fn start_of_tail(marks: &[(usize, u8)]) -> usize {
    marks.last().map_or(0, |m| m.0)
}

/// Append one run fragment, wrapping its non-whitespace core in markers.
/// A whitespace-only fragment is never wrapped (`**\t**` is literal
/// asterisks).
pub(super) fn emit(seg: &mut String, s: &str, bits: u8) {
    let core = s.trim();
    if bits == 0 || core.is_empty() {
        seg.push_str(s);
        return;
    }
    let marker = match bits {
        3 => "***",
        BOLD => "**",
        _ => "*",
    };
    let lead = &s[..s.len() - s.trim_start().len()];
    let trail = &s[s.trim_end().len()..];
    seg.push_str(lead);
    seg.push_str(marker);
    // A literal `*` inside emphasis would fuse with the marker
    // (`Стрелец A*` -> `**Стрелец A***`): escape it.
    if core.contains('*') {
        seg.push_str(&core.replace('*', "\\*"));
    } else {
        seg.push_str(core);
    }
    seg.push_str(marker);
    seg.push_str(trail);
}

/// Plain text with the same rules as chunk text, for text that carries no
/// emphasis (table cells, headers, footers, notes): repeated spaces collapse,
/// edges trim. Callers join pieces VERBATIM first — never with an inserted
/// space, which is what split `юбоқриш` into three words.
pub(super) fn plain(s: &str) -> String {
    let mut out = Vec::new();
    let mut seg = s.to_string();
    finish(&mut seg, &mut out);
    out.pop().unwrap_or_default()
}

/// Close a segment: collapse runs of spaces (the JSON keeps them; chunk text
/// does not), trim the edges — a kept tab can never start a line, which
/// would be an indented code block in GFM — and keep it if anything is left.
fn finish(seg: &mut String, out: &mut Vec<String>) {
    if !seg.contains("  ") {
        let trimmed = seg.trim();
        if trimmed.len() == seg.len() {
            // Nothing to trim or collapse: hand over the buffer, no copy.
            if !seg.is_empty() {
                out.push(std::mem::take(seg));
            }
        } else {
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
            seg.clear();
        }
        return;
    }
    let mut collapsed = String::with_capacity(seg.len());
    let mut prev_space = false;
    for c in seg.chars() {
        if c == ' ' {
            if !prev_space {
                collapsed.push(c);
            }
            prev_space = true;
        } else {
            collapsed.push(c);
            prev_space = false;
        }
    }
    let trimmed = collapsed.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    seg.clear();
}

/// [`crate::shared::cap_parts`] for text that holds emphasis.
pub(super) fn cap_parts(parts: &[(usize, &str)], sep: &str) -> Vec<(String, Vec<usize>)> {
    let parts: Vec<_> = parts.iter().map(|&(id, text)| (id, text, sep)).collect();
    cap_joined(&parts)
}

/// [`crate::shared::cap_joined`] for text that holds emphasis.
pub(super) fn cap_joined(parts: &[(usize, &str, &str)]) -> Vec<(String, Vec<usize>)> {
    let (mut texts, ids): (Vec<_>, Vec<_>) = crate::shared::cap_joined(parts).into_iter().unzip();
    if texts.len() > 1 {
        rebalance_emphasis(&mut texts);
    }
    texts.into_iter().zip(ids).collect()
}

/// After a paragraph's chunk text is cut into pieces (sentences, size
/// limits), an emphasis span can straddle a cut: `**1. ПРЕДМЕТ КОНТРАКТА**`
/// split after "1." left `**1.` and `ПРЕДМЕТ КОНТРАКТА** 1.1…` — broken
/// markdown on both sides. Close an open span at the end of a piece and
/// reopen it at the start of the next.
///
/// A run of 1–3 `*` counts as a marker only where CommonMark would let it
/// open (followed by non-space) or close (preceded by non-space), so literal
/// asterisks in document text (`2 * 3`, `^&*(*)`) are not mistaken for one.
pub(super) fn rebalance_emphasis(pieces: &mut [String]) {
    // Almost all text has no marker at all: don't scan it.
    if !pieces.iter().any(|p| p.contains('*')) {
        return;
    }
    let mut open: Option<usize> = None;
    for piece in pieces.iter_mut() {
        if let Some(n) = open {
            piece.insert_str(0, &"*".repeat(n));
        }
        open = open_at_end(piece, open);
        if let Some(n) = open {
            piece.push_str(&"*".repeat(n));
        }
    }
}

/// The emphasis still open at the end of `s`, given it started with `open`.
/// Emphasis never crosses a line (the renderer closes it per segment), so the
/// state resets at every "\n" — one stray `*` must not leak into later lines.
/// Flanking as CommonMark defines it: a run opens when the next character is
/// not whitespace and (is not punctuation, or the run follows whitespace /
/// punctuation / the start); it closes symmetrically. Intraword markers
/// (`**юбо**қ`, which the renderer emits for a partly bold word) qualify.
fn open_at_end(s: &str, mut open: Option<usize>) -> Option<usize> {
    let punct = |c: char| !c.is_alphanumeric() && !c.is_whitespace();
    // `*`, `\` and `\n` are ASCII, so scanning bytes is exact; neighbours are
    // decoded as chars only around a marker.
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                open = None;
                i += 1;
                continue;
            }
            // Not a marker: anything but `*`, or an escaped `\*`.
            b'*' if !(i > 0 && bytes[i - 1] == b'\\') => {}
            _ => {
                i += 1;
                continue;
            }
        }
        let start = i;
        while i < bytes.len() && bytes[i] == b'*' {
            i += 1;
        }
        let n = i - start;
        let before = s[..start].chars().next_back();
        let after = s[i..].chars().next();
        let opens = after.is_some_and(|a| !a.is_whitespace())
            && (after.is_some_and(|a| !punct(a))
                || before.is_none_or(|b| b.is_whitespace() || punct(b)));
        let closes = before.is_some_and(|b| !b.is_whitespace())
            && (before.is_some_and(|b| !punct(b))
                || after.is_none_or(|a| a.is_whitespace() || punct(a)));
        match open {
            Some(m) if m == n && closes => open = None,
            None if (1..=3).contains(&n) && opens => open = Some(n),
            _ => {}
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::Runs;

    fn runs(parts: &[(&str, bool, bool)]) -> Runs {
        let mut r = Runs::default();
        for &(t, b, i) in parts {
            r.push_str(t);
            r.close(b, i);
        }
        r
    }

    #[test]
    fn a_word_split_across_runs_stays_one_word() {
        // poi_WordWithAttachments.docx: three bold runs of one word.
        let r = runs(&[
            ("юбо", true, false),
            ("қ", true, false),
            ("риш", true, false),
        ]);
        assert_eq!(r.segments(), ["**юбоқриш**"]);
        // ole_05_dde-test.docm: the full stop is its own run.
        let r = runs(&[("Hope this works", false, false), (".", false, false)]);
        assert_eq!(r.segments(), ["Hope this works."]);
    }

    #[test]
    fn markers_wrap_the_words_not_the_spaces() {
        let r = runs(&[("Bold ", true, false), ("text", false, false)]);
        assert_eq!(r.segments(), ["**Bold** text"]);
        let r = runs(&[
            ("see ", false, false),
            (" this", false, true),
            (" now", false, false),
        ]);
        assert_eq!(r.segments(), ["see *this* now"]);
        let r = runs(&[("both", true, true)]);
        assert_eq!(r.segments(), ["***both***"]);
    }

    #[test]
    fn whitespace_only_runs_are_never_wrapped() {
        let r = runs(&[
            ("a", false, false),
            ("\t", true, false),
            ("b", false, false),
        ]);
        assert_eq!(r.segments(), ["a\tb"]);
    }

    #[test]
    fn soft_breaks_split_segments_even_inside_one_run() {
        // The old walker flushed the paragraph at <w:br/> before the run's
        // own text was added, so "a" landed after the break.
        let r = runs(&[("a\nb", false, false), (" c", true, false)]);
        assert_eq!(r.segments(), ["a", "b **c**"]);
        let r = runs(&[("bold\nstill", true, false)]);
        assert_eq!(r.segments(), ["**bold**", "**still**"]);
    }

    #[test]
    fn spaces_collapse_edges_trim_and_empty_segments_drop() {
        let r = runs(&[
            ("  нами –  придут \t", false, false),
            ("\n\n", false, false),
        ]);
        assert_eq!(r.segments(), ["нами – придут"]);
        assert!(Runs::default().segments().is_empty());
    }

    #[test]
    fn a_cut_inside_emphasis_is_closed_and_reopened() {
        // poi_bug65649.docx, sentence mode after a split at "1.".
        let mut p = vec![
            "**1.".to_string(),
            "ПРЕДМЕТ КОНТРАКТА** 1.1. По Контракту".to_string(),
        ];
        super::rebalance_emphasis(&mut p);
        assert_eq!(p, ["**1.**", "**ПРЕДМЕТ КОНТРАКТА** 1.1. По Контракту"]);
        let mut p = vec!["*a. b.".to_string(), "c.".to_string(), "d* e".to_string()];
        super::rebalance_emphasis(&mut p);
        assert_eq!(p, ["*a. b.*", "*c.*", "*d* e"]);
    }

    #[test]
    fn literal_asterisks_inside_emphasis_are_escaped() {
        // poi_02_45690.docm: the star's name "Стрелец A*" is one bold run.
        let r = runs(&[("Стрелец A*", true, false), (" — мощный", false, false)]);
        assert_eq!(r.segments(), [r"**Стрелец A\*** — мощный"]);
    }

    #[test]
    fn open_state_never_crosses_a_line() {
        // A stray literal `*` on one line of a multi-paragraph section piece.
        let mut p = vec![
            "Sagittarius A *) is\n**next** line".to_string(),
            "more".to_string(),
        ];
        super::rebalance_emphasis(&mut p);
        assert_eq!(p, ["Sagittarius A *) is\n**next** line", "more"]);
    }

    #[test]
    fn literal_asterisks_are_not_markers() {
        for text in [
            "2 * 3 = 6.",
            "12345456677890!@# $% ^&*(*)",
            "**done** and **this**.",
            "в дальнейшем «**Государственный заказчик**», в лице",
            "**юбо**қриш",
        ] {
            let mut p = vec![text.to_string(), "next.".to_string()];
            super::rebalance_emphasis(&mut p);
            assert_eq!(p, [text, "next."], "{text}");
        }
    }

    #[test]
    fn unclosed_trailing_text_is_plain() {
        let mut r = runs(&[("x", true, false)]);
        r.push_str(" tail");
        assert_eq!(r.segments(), ["**x** tail"]);
    }
}
