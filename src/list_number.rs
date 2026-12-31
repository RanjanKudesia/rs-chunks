//! List numbers as a document shows them, for the formats that store a counter
//! and a style instead of the printed number.

use std::borrow::Cow;

/// `a`..`z`, `aa`, `bb`: Word, PowerPoint and OpenDocument repeat the letter.
pub(crate) fn letters(n: u32) -> String {
    // Word stops at 30 letters.
    if n > 780 {
        return n.to_string();
    }
    let n = n.max(1) - 1;
    let ch = (b'a' + (n % 26) as u8) as char;
    ch.to_string().repeat((n / 26 + 1) as usize)
}

/// `a`..`z`, `aa`, `ab`: HTML counts as spreadsheet columns do.
pub(crate) fn columns(mut n: u32) -> String {
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push((b'a' + (n % 26) as u8) as char);
        n /= 26;
    }
    out.iter().rev().collect()
}

pub(crate) fn roman(mut n: u32) -> String {
    const T: &[(u32, &str)] = &[
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    // A numeral grows by a letter each thousand; Word counts to 32,767.
    if n == 0 || n > 32_767 {
        return n.to_string();
    }
    let mut s = String::new();
    for (v, r) in T {
        while n >= *v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}

/// A list item's line in chunk text: its number, then its text. A bullet says
/// nothing the text does not, so callers pass `None` for one.
pub(crate) fn line(number: Option<&str>, text: &str) -> String {
    match number {
        Some(n) if !n.is_empty() => format!("{n} {text}"),
        _ => text.to_string(),
    }
}

/// `10.48.`, `2.1`, `Article 3.a`: a marker that shows more than one level,
/// which no Markdown list number says.
pub(crate) fn multilevel(marker: &str) -> bool {
    marker.split_whitespace().any(|w| {
        w.trim_matches(|c: char| !c.is_alphanumeric())
            .contains(|c: char| !c.is_alphanumeric())
    })
}

/// Whether `text` starts with a marked number (see [`mark`]).
pub(crate) fn is_marked(text: &str) -> bool {
    text.starts_with(OPEN)
}

/// `t` when it reads as a number: `1.` `1.1` `(iv)` `viii.` `aa)`. A letter
/// needs its punctuation, as `o` alone is a bullet.
pub(crate) fn printed(t: &str) -> Option<&str> {
    let core = t.strip_prefix('(').unwrap_or(t);
    let bare = core.strip_suffix(['.', ')']);
    let punctuated = bare.is_some() || core != t;
    let core = bare.unwrap_or(core);
    if core.is_empty() || t.len() > 32 {
        return None;
    }
    let digits = core
        .split('.')
        .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let all = |f: &dyn Fn(u8) -> bool| core.bytes().all(f);
    let cased = all(&|b| b.is_ascii_lowercase()) || all(&|b| b.is_ascii_uppercase());
    let first = core.as_bytes()[0];
    let letters = all(&|b| b == first) && core.len() <= 3;
    let roman = all(&|b| b"ivxlcdm".contains(&b.to_ascii_lowercase()));
    (digits || punctuated && cased && (letters || roman)).then_some(t)
}

/// A line that starts with a printed number but no list marker (`a.`, `(1)`),
/// marked so that it is not wrapped onto the list item above it.
pub(crate) fn own_line(line: &str) -> Option<String> {
    let first = line.split_whitespace().next()?;
    let item = crate::formats::md::common::is_list_item_line(line);
    (!item && printed(first).is_some()).then(|| mark("", line))
}

/// A number held in text that is still to be chunked: with no space in it, no
/// splitter cuts it from its item, and what reads the words can leave it out.
/// Noncharacters: a document's own are dropped where its text is read
/// ([`own_text`]).
const OPEN: char = '\u{FDEE}';
const CLOSE: char = '\u{FDEF}';

/// Document text, which holds no marks of ours.
pub(crate) fn own_text(s: &str) -> Cow<'_, str> {
    if !s.contains([OPEN, CLOSE]) {
        return s.into();
    }
    s.replace([OPEN, CLOSE], "").into()
}

/// `text` with `number` before it; an empty number says it has none.
pub(crate) fn mark(number: &str, text: &str) -> String {
    format!("{OPEN}{number}{CLOSE}{text}")
}

/// What is before the first mark, its number, and what follows it.
pub(crate) fn split_mark(text: &str) -> Option<(&str, &str, &str)> {
    let (before, rest) = text.split_once(OPEN)?;
    let (number, after) = rest.split_once(CLOSE)?;
    Some((before, number, after))
}

/// Every mark of `text` replaced by what `write` makes of its number and the
/// text up to the next one.
fn marks(text: &str, write: impl Fn(&str, &str) -> String) -> Cow<'_, str> {
    if !text.contains(OPEN) {
        return text.into();
    }
    let mut parts = text.split(OPEN);
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        match part.split_once(CLOSE) {
            Some((number, after)) => out.push_str(&write(number, after)),
            None => out.push_str(part),
        }
    }
    out.into()
}

/// `text` as a chunk holds it: every number written out.
pub(crate) fn shown(text: &str) -> Cow<'_, str> {
    marks(text, |number, after| line(Some(number), after))
}

/// `text` without its numbers: what decides by the words reads this.
pub(crate) fn unnumbered(text: &str) -> Cow<'_, str> {
    marks(text, |_, after| after.to_string())
}

/// `text` as markdown has it: a number is in the list marker, but for one that
/// no marker says (see [`multilevel`]), which is written out.
pub(crate) fn in_markdown(text: &str) -> Cow<'_, str> {
    marks(text, |number, after| {
        let written = crate::formats::md::inline::literal(number);
        line(multilevel(number).then_some(written.as_str()), after)
    })
}

/// A markdown list line with its number marked after the list marker, which
/// stays as it is. `None` for a line that is not a list item.
pub(crate) fn mark_item(item: &str, number: &str) -> Option<String> {
    if !crate::formats::md::common::is_list_item_line(item) {
        return None;
    }
    // `100.000` reads as an item but has no marker to put a number after.
    let text = crate::formats::md::common::strip_list_prefix(item);
    if text.len() == item.trim_start().len() {
        return None;
    }
    let at = item.len() - text.len();
    // Written out in the line already (`MdList::line`): marked, not doubled.
    let text = Some(multilevel(number))
        .filter(|&written| written)
        .and_then(|_| text.strip_prefix(&crate::formats::md::inline::literal(number)))
        .map_or(text, str::trim_start);
    Some(format!("{}{}", &item[..at], mark(number, text)))
}

/// A numbered heading's markdown line with its number marked, for the JSON to
/// split from the text. `number` is as the document shows it, unescaped.
pub(crate) fn mark_heading(line: &str, number: &str) -> Option<String> {
    let (hashes, text) = line.split_once(' ')?;
    let written = crate::formats::md::inline::literal(number);
    let text = text.strip_prefix(&written)?.trim_start();
    Some(format!("{hashes} {}", mark(number, text)))
}

/// Heading lines with their marked numbers written out, list marks left as they
/// are: a heading is never cut, so chunking and Markdown need no mark for it.
pub(crate) fn show_headings(text: &str) -> Cow<'_, str> {
    if !text.contains(OPEN) {
        return text.into();
    }
    let shown = text.split('\n').map(|l| match split_mark(l) {
        Some((hashes, number, after)) if l.starts_with('#') => {
            let number = crate::formats::md::inline::literal(number);
            format!("{hashes}{}", line(Some(&number), after)).into()
        }
        _ => Cow::Borrowed(l),
    });
    shown.collect::<Vec<_>>().join("\n").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_as_the_document_shows_them() {
        assert_eq!([1, 26, 27, 28].map(letters), ["a", "z", "aa", "bb"]);
        assert_eq!(
            [1, 26, 27, 28, 703].map(columns),
            ["a", "z", "aa", "ab", "aaa"]
        );
        assert_eq!([4, 19, 2024].map(roman), ["iv", "xix", "mmxxiv"]);
        // A huge start value stays short.
        assert!([letters(u32::MAX), columns(u32::MAX), roman(u32::MAX)]
            .iter()
            .all(|s| s.len() < 12));
        assert_eq!(line(Some("2."), "x"), "2. x");
        assert_eq!(line(None, "x"), "x");
    }
}
