//! Where a sentence ends, for every splitter and size cut.
//!
//! Each format keeps its own rule for `.`, `!` and `?`. The ends of scripts that
//! put no space after a sentence are the same everywhere, and live here.

/// Ends that need no space after them.
const ENDS: [char; 8] = ['。', '！', '？', '．', '｡', '؟', '।', '॥'];

/// Marks that close what the sentence was said in, and stay with it.
const CLOSERS: [char; 12] = [
    '」', '』', '”', '’', '）', '】', '》', '〉', '〕', '］', '｝', ')',
];

/// Where a sentence over a size limit is cut if it holds no end.
pub(crate) const COMMAS: [char; 2] = ['、', '，'];

pub(crate) struct Sentence<'a> {
    pub text: &'a str,
    /// What joins it to the sentence before it: nothing where the text had no
    /// space between them.
    pub sep: &'static str,
}

/// Scripts written without spaces between sentences.
fn unspaced(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ff60}' | '\u{20000}'..='\u{3ffff}')
}

/// The byte past the sentence that the mark at `at` ends with no space needed,
/// closing marks included.
fn end_at(text: &str, at: usize) -> Option<usize> {
    let mark = text[at..].chars().next()?;
    if !ENDS.contains(&mark) && mark != '…' {
        return None;
    }
    let rest =
        text[at..].trim_start_matches(|c| ENDS.contains(&c) || matches!(c, '…' | '.' | '!' | '?'));
    // `３．１４` is a number.
    if mark == '．' && rest.starts_with(char::is_numeric) {
        return None;
    }
    let rest = rest.trim_start_matches(CLOSERS);
    // An emphasis mark here may close the sentence or open the next one.
    if rest.starts_with(['*', '_']) {
        return None;
    }
    // An ellipsis is also a pause, or stands for words left out.
    if mark == '…' {
        let said = text[..at]
            .chars()
            .rev()
            .take_while(|c| *c != '\n')
            .any(char::is_alphanumeric);
        let next = rest.trim_start_matches(['“', '‘']).chars().next();
        if !said || next.is_some_and(|c| !unspaced(c)) {
            return None;
        }
    }
    Some(text.len() - rest.len())
}

/// What joins two sentences of one paragraph that a size limit had already cut
/// into separate blocks.
pub(crate) fn rejoin(before: &str, after: &str) -> &'static str {
    let spaceless = last_end(before, before.len()) == Some(before.len());
    if spaceless && after.starts_with(unspaced) {
        ""
    } else {
        " "
    }
}

/// The last place at or before `limit` where [`split`] would end a sentence
/// that needs no space.
pub(crate) fn last_end(text: &str, limit: usize) -> Option<usize> {
    text[..limit]
        .char_indices()
        .rev()
        .find_map(|(i, _)| end_at(text, i).filter(|end| *end <= limit))
}

/// `text` cut into sentences. `latin` is the format's rule for the `.`, `!` or
/// `?` at a byte position: where the sentence ends, if it does.
pub(crate) fn split(text: &str, latin: impl Fn(&str, usize) -> Option<usize>) -> Vec<Sentence<'_>> {
    let mut out = Vec::new();
    let (mut start, mut sep) = (0, " ");
    for (i, c) in text.char_indices() {
        if i < start {
            continue;
        }
        let (end, spaceless) = match end_at(text, i) {
            Some(end) => (end, true),
            None => match matches!(c, '.' | '!' | '?').then(|| latin(text, i)) {
                Some(Some(end)) => (end, false),
                _ => continue,
            },
        };
        let sentence = text[start..end].trim();
        if !sentence.is_empty() {
            out.push(Sentence {
                text: sentence,
                sep,
            });
        }
        start = text.len() - text[end..].trim_start().len();
        sep = if spaceless && start == end { "" } else { " " };
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        out.push(Sentence { text: tail, sep });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(text: &str) -> Vec<(&str, &str)> {
        split(text, |_, _| None)
            .iter()
            .map(|s| (s.sep, s.text))
            .collect()
    }

    #[test]
    fn ends_that_need_no_space() {
        assert_eq!(
            parts("他说：“好。”然后呢？！走吧"),
            [(" ", "他说：“好。”"), ("", "然后呢？！"), ("", "走吧")]
        );
        assert_eq!(
            parts("हाँ। नहीं॥ هل؟ نعم"),
            [(" ", "हाँ।"), (" ", "नहीं॥"), (" ", "هل؟"), (" ", "نعم")]
        );
        assert_eq!(parts("他走了……我哭了"), [(" ", "他走了……"), ("", "我哭了")]);
        for whole in ["Wait… what", "……然后", "３．１４", "好。**重要**"] {
            assert_eq!(parts(whole).len(), 1, "{whole}");
        }
    }
}
