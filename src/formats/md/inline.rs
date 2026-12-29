//! Inline Markdown: taking it out of text (`strip_inline`), and keeping text
//! that was never Markdown from being taken for it (`mark` / `settle`).
//!
//! The rules are CommonMark's, so ordinary characters stay: `5 * 3`, `[12]`,
//! `a < b`, a lone backtick. One deliberate leniency: emphasis may close
//! against a letter (`**标题：**内容`, `**Note:**text`), as people write it.

use super::common::{closes_fence, fence_opened};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;

thread_local! {
    /// Labels of the link and footnote definitions of the text being read.
    static LABELS: RefCell<HashSet<String>> = RefCell::default();
}

fn label(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Read inline markup with `text`'s own definitions (`[label]: url`) known:
/// `[label]` is a link only where one exists, and plain text otherwise.
pub(crate) fn with_definitions<T>(text: &str, read: impl FnOnce() -> T) -> T {
    let labels = text
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix('['))
        .filter_map(|l| l.split_once("]:"))
        .map(|(l, _)| label(l))
        .collect();
    let outer = LABELS.with(|l| l.replace(labels));
    let out = read();
    LABELS.with(|l| l.replace(outer));
    out
}

fn defined(chars: &[char]) -> bool {
    LABELS.with(|l| {
        let l = l.borrow();
        !l.is_empty() && l.contains(&label(&chars.iter().collect::<String>()))
    })
}

/// Text with its inline Markdown removed, as a reader would see it.
pub fn strip_inline(s: &str) -> String {
    // Nothing that could be markup: the text is its own answer.
    if !s.contains(['\\', '`', '<', '[', '*', '_', '~']) {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    strip(&chars, &mut out);
    out
}

fn strip(c: &[char], out: &mut String) {
    let n = c.len();
    let mut i = 0;
    // Set once a scan to the end found nothing to close on: no later one can.
    let (mut no_star, mut no_line, mut no_bracket) = (false, false, false);
    while i < n {
        match c[i] {
            // Only ASCII punctuation can be escaped: `C:\new\dir` is itself.
            '\\' if i + 1 < n && c[i + 1].is_ascii_punctuation() => {
                out.push(c[i + 1]);
                i += 2;
            }
            '`' => {
                let len = run(c, i);
                match code_end(c, i) {
                    Some(end) => {
                        let inner: String = c[i + len..end].iter().collect();
                        out.push_str(inner.trim());
                        i = end + len;
                    }
                    None => {
                        out.extend(&c[i..i + len]);
                        i += len;
                    }
                }
            }
            '<' => {
                // An autolink is its own text.
                if let Some(end) = autolink_end(c, i) {
                    out.extend(&c[i + 1..end]);
                    i = end + 1;
                } else if let Some(end) = tag_end(c, i) {
                    // Raw `<img>` is as much a picture as `![](…)`.
                    let tag: String = c[i..end].iter().collect();
                    if let Some(alt) = html_img_alt(&tag) {
                        push_image(alt.trim(), out);
                    }
                    i = end;
                } else {
                    out.push('<');
                    i += 1;
                }
            }
            '!' if i + 1 < n && c[i + 1] == '[' => match link(c, i + 1, true) {
                Some((text_end, end)) => {
                    let alt: String = c[i + 2..text_end].iter().collect();
                    push_image(strip_inline(&alt).trim(), out);
                    i = end;
                }
                None => {
                    out.push('!');
                    i += 1;
                }
            },
            '[' if i + 1 < n && c[i + 1] == '^' && footnote_end(c, i).is_some() => {
                let definition = i == 0 || c[i - 1] == '\n';
                i = footnote_end(c, i).unwrap_or(n);
                // A note's own line is its text, without the label.
                if definition && c.get(i) == Some(&':') {
                    i += 1;
                    while c.get(i) == Some(&' ') {
                        i += 1;
                    }
                }
            }
            '[' if !no_bracket => match link(c, i, false) {
                Some((text_end, end)) => {
                    strip(&c[i + 1..text_end], out);
                    i = end;
                }
                None => {
                    no_bracket = !c[i..].contains(&']');
                    out.push('[');
                    i += 1;
                }
            },
            '~' if run(c, i) >= 2 => {
                let from = i + 2;
                let end = (from + 1..n.saturating_sub(1))
                    .find(|&j| c[j] == '~' && c[j + 1] == '~' && !c[j - 1].is_whitespace());
                match end.filter(|_| !c[from].is_whitespace()) {
                    Some(end) => {
                        strip(&c[from..end], out);
                        i = end + 2;
                    }
                    None => {
                        out.push_str("~~");
                        i = from;
                    }
                }
            }
            ch @ ('*' | '_') => {
                let len = run(c, i);
                let dead = if ch == '*' {
                    &mut no_star
                } else {
                    &mut no_line
                };
                match (!*dead).then(|| emphasis(c, i, len)) {
                    Some(Emphasis::Closed { want, at }) => {
                        out.extend(&c[i..i + len - want]);
                        strip(&c[i + len..at], out);
                        i = at + want;
                    }
                    other => {
                        *dead |= matches!(other, Some(Emphasis::NoCloserLeft));
                        out.extend(&c[i..i + len]);
                        i += len;
                    }
                }
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
}

fn push_image(alt: &str, out: &mut String) {
    // The placeholder docx and pptx use: a reader can tell one was there.
    if alt.is_empty() {
        out.push_str("[Image]");
    } else {
        out.push_str("[Image: ");
        out.push_str(alt);
        out.push(']');
    }
}

/// Length of the run of `c[i]` starting at `i`.
fn run(c: &[char], i: usize) -> usize {
    c[i..].iter().take_while(|x| **x == c[i]).count()
}

/// Where the code span opened at `i` closes: the next backtick run of the
/// same length.
fn code_end(c: &[char], i: usize) -> Option<usize> {
    let len = run(c, i);
    let mut j = i + len;
    while j < c.len() {
        if c[j] == '`' {
            let r = run(c, j);
            if r == len {
                return Some(j);
            }
            j += r;
        } else {
            j += 1;
        }
    }
    None
}

/// Can the run at `i..i + len` open / close emphasis? Against whitespace it
/// cannot; and `_` inside a word is a letter (`snake_case`).
fn flanks(c: &[char], i: usize, len: usize) -> (bool, bool) {
    let before = i.checked_sub(1).map(|j| c[j]);
    let after = c.get(i + len).copied();
    let open = after.is_some_and(|a| !a.is_whitespace());
    let close = before.is_some_and(|b| !b.is_whitespace());
    if c[i] == '_' {
        let word = |x: Option<char>| x.is_some_and(char::is_alphanumeric);
        return (open && !word(before), close && !word(after));
    }
    (open, close)
}

enum Emphasis {
    /// `want` markers open here and close at `at`.
    Closed {
        want: usize,
        at: usize,
    },
    Literal,
    /// Literal, and nothing after it could close any other run either.
    NoCloserLeft,
}

fn emphasis(c: &[char], i: usize, len: usize) -> Emphasis {
    if !flanks(c, i, len).0 {
        return Emphasis::Literal;
    }
    // The runs after this one that can close, past any that open and close
    // in between, code spans and escapes.
    let mut best: Option<(usize, usize)> = None;
    let mut depth = 0;
    let mut any = false;
    let mut j = i + len;
    while j < c.len() {
        match c[j] {
            '\\' => j += 2,
            '`' => {
                j = code_end(c, j).map_or(j + run(c, j), |end| end + run(c, j));
            }
            x if x == c[i] => {
                let r = run(c, j);
                let (open, close) = flanks(c, j, r);
                any |= close;
                if close && depth == 0 {
                    let want = r.min(len).min(3);
                    if best.is_none_or(|(w, _)| want > w) {
                        best = Some((want, j));
                    }
                    if want == len.min(3) {
                        break;
                    }
                } else if close {
                    depth -= 1;
                } else if open {
                    depth += 1;
                }
                j += r;
            }
            _ => j += 1,
        }
    }
    match best {
        Some((want, at)) => Emphasis::Closed { want, at },
        None if !any => Emphasis::NoCloserLeft,
        None => Emphasis::Literal,
    }
}

/// The `]` closing the `[` at `i`, brackets inside it balanced.
fn bracket_end(c: &[char], i: usize) -> Option<usize> {
    let mut depth = 0;
    let mut j = i;
    while j < c.len() {
        match c[j] {
            '\\' => j += 1,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// A link (or an image's brackets) opened by the `[` at `i`: where its text
/// ends and where all of it does. `None`: the bracket is a bracket.
fn link(c: &[char], i: usize, image: bool) -> Option<(usize, usize)> {
    let close = bracket_end(c, i)?;
    let text = &c[i + 1..close];
    match c.get(close + 1) {
        Some('(') => {
            let mut depth = 0;
            let mut j = close + 1;
            while j < c.len() {
                match c[j] {
                    '\\' => j += 1,
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some((close, j + 1));
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
        }
        Some('[') => {
            if let Some(end) = bracket_end(c, close + 1) {
                let named = &c[close + 2..end];
                if defined(if named.is_empty() { text } else { named }) {
                    return Some((close, end + 1));
                }
            }
        }
        _ => {}
    }
    // `![alt]` alone has always read as a picture here.
    (image || defined(text)).then_some((close, close + 1))
}

/// Past a footnote reference (`[^1]`) whose note the text defines.
fn footnote_end(c: &[char], i: usize) -> Option<usize> {
    let close = c[i..].iter().position(|x| *x == ']')? + i;
    defined(&c[i + 1..close]).then_some(close + 1)
}

/// If `c[start]` opens an autolink, the index of its `>`: `<scheme:rest>` or
/// `<local@domain>`, with no space or `<` inside.
fn autolink_end(c: &[char], start: usize) -> Option<usize> {
    if c.get(start) != Some(&'<') {
        return None;
    }
    let len = c[start + 1..]
        .iter()
        .position(|x| *x == '>' || *x == '<' || x.is_whitespace())?;
    let end = start + 1 + len;
    if c[end] != '>' {
        return None;
    }
    let inner = &c[start + 1..end];
    let scheme = inner.iter().position(|x| *x == ':').is_some_and(|at| {
        at >= 2
            && inner[0].is_ascii_alphabetic()
            && inner[..at]
                .iter()
                .all(|x| x.is_ascii_alphanumeric() || matches!(x, '+' | '.' | '-'))
    });
    let email = inner
        .iter()
        .position(|x| *x == '@')
        .is_some_and(|at| at > 0 && at + 1 < inner.len());
    (scheme || email).then_some(end)
}

/// If `c[i]` opens raw inline HTML — a tag, a comment, a declaration — the
/// index past its `>`. `List<String>` is one to Markdown; `Map<K, V>` and
/// `x <y and z` are not.
fn tag_end(c: &[char], i: usize) -> Option<usize> {
    let n = c.len();
    let find = |from: usize, what: &str| {
        let what: Vec<char> = what.chars().collect();
        (from..=n.checked_sub(what.len())?)
            .find(|&j| c[j..j + what.len()] == what[..])
            .map(|j| j + what.len())
    };
    let space = |mut j: usize| {
        while j < n && c[j].is_whitespace() {
            j += 1;
        }
        j
    };
    let name = |mut j: usize| {
        while j < n && (c[j].is_ascii_alphanumeric() || c[j] == '-') {
            j += 1;
        }
        j
    };
    match c.get(i + 1)? {
        '!' if c.get(i + 2) == Some(&'-') && c.get(i + 3) == Some(&'-') => find(i + 4, "-->"),
        '!' if c.get(i + 2).is_some_and(|x| x.is_ascii_alphabetic()) => find(i + 3, ">"),
        '?' => find(i + 2, "?>"),
        '/' if c.get(i + 2).is_some_and(|x| x.is_ascii_alphabetic()) => {
            let j = space(name(i + 2));
            (c.get(j) == Some(&'>')).then_some(j + 1)
        }
        x if x.is_ascii_alphabetic() => {
            let mut j = name(i + 1);
            loop {
                let after = space(j);
                match c.get(after)? {
                    '>' => return Some(after + 1),
                    '/' if c.get(after + 1) == Some(&'>') => return Some(after + 2),
                    x if after > j && (x.is_ascii_alphabetic() || matches!(x, '_' | ':')) => {
                        j = after;
                        while j < n
                            && (c[j].is_ascii_alphanumeric()
                                || matches!(c[j], '_' | ':' | '.' | '-'))
                        {
                            j += 1;
                        }
                        let eq = space(j);
                        if c.get(eq) == Some(&'=') {
                            let v = space(eq + 1);
                            j = match c.get(v)? {
                                q @ ('"' | '\'') => c[v + 1..].iter().position(|x| x == q)? + v + 2,
                                _ => {
                                    let len = c[v..]
                                        .iter()
                                        .take_while(|x| {
                                            !x.is_whitespace()
                                                && !matches!(x, '"' | '\'' | '=' | '<' | '>' | '`')
                                        })
                                        .count();
                                    if len == 0 {
                                        return None;
                                    }
                                    v + len
                                }
                            };
                        }
                    }
                    _ => return None,
                }
            }
        }
        _ => None,
    }
}

/// `Some(alt)` when `tag` is an `<img …>` start tag; the alt text may be
/// empty. `src` is a path, not something a reader wants in the text.
fn html_img_alt(tag: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let name = lower.trim_start_matches('<').trim_start();
    if !(name.starts_with("img ") || name.starts_with("img>") || name.starts_with("img/")) {
        return None;
    }
    for attr in ["alt", "title"] {
        for quote in ['"', '\''] {
            let needle = format!("{attr}={quote}");
            if let Some(start) = lower.find(&needle) {
                let from = start + needle.len();
                if let Some(len) = tag[from..].find(quote) {
                    return Some(tag[from..from + len].to_string());
                }
            }
        }
    }
    Some(String::new())
}

// ── Text that was never Markdown ──────────────────────────────────────────────

/// The characters inline Markdown gives a meaning, and the noncharacters that
/// stand for them, literally meant, until [`settle`]. Noncharacters occur in
/// no document, so nothing else can be mistaken for one.
const LITERALS: [(char, char); 7] = [
    ('\\', '\u{FDD0}'),
    ('`', '\u{FDD1}'),
    ('<', '\u{FDD2}'),
    ('[', '\u{FDD3}'),
    ('*', '\u{FDD4}'),
    ('_', '\u{FDD5}'),
    ('~', '\u{FDD6}'),
];

/// `s`, for writing into Markdown that [`settle`] finishes: its special
/// characters are text, not markup.
pub(crate) fn mark(s: &str) -> Cow<'_, str> {
    let s = crate::list_number::own_text(s);
    if !s.contains(LITERALS.map(|l| l.0)) {
        return s;
    }
    s.chars().map(mark_char).collect::<String>().into()
}

pub(crate) fn mark_char(c: char) -> char {
    LITERALS.iter().find(|l| l.0 == c).map_or(c, |l| l.1)
}

/// Markdown with every [`mark`]ed character written out: as itself, or
/// escaped where a Markdown reader would take it for markup. So ordinary
/// text gains no backslashes, and none of it is lost.
pub(crate) fn settle(md: &str) -> String {
    if !md.contains(LITERALS.map(|l| l.1)) {
        return md.to_string();
    }
    let marked: Vec<char> = md.chars().collect();
    // What a reader would see were nothing escaped.
    let plain: Vec<char> = marked
        .iter()
        .map(|c| LITERALS.iter().find(|l| l.1 == *c).map_or(*c, |l| l.0))
        .collect();
    let mut out = String::with_capacity(md.len() + 16);
    for (i, &c) in plain.iter().enumerate() {
        // Beside markup of our own, a literal `*` would lengthen its run.
        let beside_markup = || {
            let start = i - plain[..i].iter().rev().take_while(|x| **x == c).count();
            c == '*' && marked[start..start + run(&plain, start)].contains(&'*')
        };
        if c != marked[i] && (needs_escape(&plain, i) || beside_markup()) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn needs_escape(c: &[char], i: usize) -> bool {
    match c[i] {
        '\\' => c.get(i + 1).is_some_and(|x| x.is_ascii_punctuation()),
        '`' => true,
        '~' => c.get(i + 1) == Some(&'~') || i > 0 && c[i - 1] == '~',
        // `<ann@example.com>` and `<https://…>` read as themselves.
        '<' => {
            tag_end(c, i).is_some()
                || autolink_end(c, i).is_some_and(|end| {
                    let inner: String = c[i + 1..end].iter().collect();
                    !(inner.contains('@') || inner.contains("://"))
                })
        }
        '[' => {
            c.get(i + 1) == Some(&'^')
                || i > 0 && c[i - 1] == '!'
                || bracket_end(c, i)
                    .is_some_and(|end| matches!(c.get(end + 1), Some('(' | '[' | ':')))
        }
        '*' | '_' => {
            let start = i - c[..i].iter().rev().take_while(|x| **x == c[i]).count();
            let (open, close) = flanks(c, start, run(c, start));
            // Only `*` is ever written as our own markup, so a lone `_` that
            // could merely close has nothing to close.
            open || close && c[i] == '*'
        }
        _ => false,
    }
}

/// [`mark`] and [`settle`] in one, for text that stands on its own.
pub(crate) fn literal(s: &str) -> String {
    match mark(s) {
        Cow::Borrowed(s) => s.to_string(),
        Cow::Owned(m) => settle(&m),
    }
}

/// [`literal`] for a cell of plain data: only what a reader would not show is
/// escaped, a `<` that opens a tag and a backslash before punctuation.
pub(crate) fn literal_cell(s: &str) -> Cow<'_, str> {
    if !s.contains(['<', '\\']) {
        return Cow::Borrowed(s);
    }
    let marked = s.chars().map(|c| match c {
        '<' | '\\' => mark_char(c),
        _ => c,
    });
    settle(&marked.collect::<String>()).into()
}

/// Text that starts a line, kept from opening a block there: what would read
/// as a heading, quote, list, table, fence or rule gets a backslash. Works on
/// [`mark`]ed text too.
pub(crate) fn escape_block_start(text: &str) -> Cow<'_, str> {
    let mut first = true;
    let starts: Vec<_> = text
        .split('\n')
        .map(|line| block_start(line, std::mem::take(&mut first)))
        .collect();
    if starts.iter().all(Option::is_none) {
        return Cow::Borrowed(text);
    }
    let lines: Vec<String> = text
        .split('\n')
        .zip(starts)
        .map(|(line, start)| {
            let mut out = line.to_string();
            if let Some(at) = start {
                if let Some(c) = line[at..].chars().next() {
                    out.replace_range(at..at + c.len_utf8(), &format!("\\{}", unmark(c)));
                }
            }
            out
        })
        .collect();
    lines.join("\n").into()
}

/// Plain text put into a markdown document, escaped only where a line start
/// would be eaten or misread: a `#` that reads as a heading, a number that is
/// not part of a list counted from 1 one by one, and a line of `-` or `=`
/// under text, which would make a heading of it. Quotes and bullet lists stay
/// what they look like.
pub(crate) fn plain_lines(text: &str) -> Cow<'_, str> {
    let lines: Vec<&str> = text.split('\n').collect();
    // The byte of each line to put a backslash before.
    let mut escapes: Vec<Option<usize>> = vec![None; lines.len()];
    // Numbered lists still open, the deepest last.
    let mut runs: Vec<Numbered> = Vec::new();
    let mut fence = None;
    let (mut blank, mut under_text) = (false, false);
    for (i, line) in lines.iter().enumerate() {
        let rest = line.trim_start_matches([' ', '\t']);
        let indent = line.len() - rest.len();
        let body = rest.trim_end();
        if let Some(open) = fence {
            if closes_fence(body, open) {
                fence = None;
            }
            continue;
        }
        fence = fence_opened(body);
        if body.is_empty() {
            (blank, under_text) = (true, false);
            continue;
        }
        let digits = body.len() - body.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let mut after = body[digits..].chars();
        let delimiter = after.next().filter(|c| matches!(c, '.' | ')'));
        let number = body[..digits.min(9)].parse::<u32>().ok();
        match (number, delimiter) {
            (Some(n), Some(delimiter))
                if digits <= 9 && after.next().is_none_or(char::is_whitespace) =>
            {
                while runs
                    .last()
                    .is_some_and(|r| (r.indent, r.delimiter) != (indent, delimiter))
                    && runs.last().is_some_and(|r| r.indent >= indent)
                {
                    close(&mut runs, &mut escapes);
                }
                let at = (i, indent + digits);
                match runs.last_mut().filter(|r| r.indent == indent) {
                    Some(run) => {
                        run.counts &= n == run.next;
                        run.next = n.saturating_add(1);
                        run.items.push(at);
                    }
                    None => runs.push(Numbered {
                        indent,
                        delimiter,
                        next: n.saturating_add(1),
                        counts: n == 1,
                        items: vec![at],
                    }),
                }
            }
            // Prose set apart by a blank line ends every list.
            _ if blank && indent == 0 => {
                while !runs.is_empty() {
                    close(&mut runs, &mut escapes);
                }
            }
            _ => {}
        }
        let hashes = body.len() - body.trim_start_matches('#').len();
        let heading = (1..=6).contains(&hashes)
            && body[hashes..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace);
        let underline = under_text
            && body.len() >= 2
            && (body.bytes().all(|b| b == b'-') || body.bytes().all(|b| b == b'='));
        if heading || underline {
            escapes[i] = Some(indent);
        }
        (blank, under_text) = (false, true);
    }
    while !runs.is_empty() {
        close(&mut runs, &mut escapes);
    }
    if escapes.iter().all(Option::is_none) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for (i, (line, at)) in lines.iter().zip(escapes).enumerate() {
        if i > 0 {
            out.push('\n');
        }
        match at {
            Some(at) => {
                out.push_str(&line[..at]);
                out.push('\\');
                out.push_str(&line[at..]);
            }
            None => out.push_str(line),
        }
    }
    out.into()
}

/// A numbered list being read by [`plain_lines`].
struct Numbered {
    indent: usize,
    delimiter: char,
    next: u32,
    /// Whether it started at 1 and has gone up by one.
    counts: bool,
    /// (line, byte of its delimiter).
    items: Vec<(usize, usize)>,
}

/// End the deepest list. One item alone, or numbers a list would not keep, are
/// text.
fn close(runs: &mut Vec<Numbered>, escapes: &mut [Option<usize>]) {
    if let Some(run) = runs.pop() {
        if !run.counts || run.items.len() < 2 {
            for (line, at) in run.items {
                escapes[line] = Some(at);
            }
        }
    }
}

fn unmark(c: char) -> char {
    LITERALS.iter().find(|l| l.1 == c).map_or(c, |l| l.0)
}

/// The byte of `line` to escape, if the line would open a block. `first` is
/// whether no line of the same text is above it: under one, any run of `-` or
/// `=` makes that one a heading.
fn block_start(line: &str, first_line: bool) -> Option<usize> {
    let rest = line.trim_start_matches([' ', '\t']);
    let at = line.len() - rest.len();
    let mut chars = rest.chars().map(unmark).peekable();
    let first = chars.next()?;
    let gap = |c: Option<char>| c.is_none_or(|c| matches!(c, ' ' | '\t' | '\r'));
    // The line is nothing but `first`, `min` times or more, and spaces.
    let rule = |min: usize| {
        let mut n = 0;
        rest.chars().map(unmark).all(|c| {
            n += usize::from(c == first);
            c == first || c.is_whitespace()
        }) && n >= min
    };
    let opens = match first {
        '>' | '|' => true,
        '#' => {
            let hashes = 1 + std::iter::from_fn(|| chars.next_if_eq(&'#')).count();
            hashes <= 6 && gap(chars.next())
        }
        '-' => gap(chars.next()) || rule(if first_line { 3 } else { 1 }),
        '+' => gap(chars.next()),
        '*' => gap(chars.next()) || rule(3),
        '_' => rule(3),
        '=' => rule(if first_line { 3 } else { 1 }),
        '~' => rest.chars().map(unmark).take(3).eq("~~~".chars()),
        // A backtick later in the line makes it inline code, not a fence.
        '`' => {
            let after = rest.chars().map(unmark).skip_while(|&c| c == '`');
            let run = rest.chars().map(unmark).take_while(|&c| c == '`').count();
            run >= 3 && !after.into_iter().any(|c| c == '`')
        }
        '0'..='9' => {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            let mut after = rest[digits..].chars();
            let numbered = digits <= 9 && matches!(after.next(), Some('.' | ')'));
            return (numbered && gap(after.next())).then_some(at + digits);
        }
        _ => false,
    };
    opens.then_some(at)
}

/// [`literal`] for an address header: `Name <a@b.c>` keeps its brackets,
/// where a Markdown reader would take them for an autolink's.
pub(crate) fn literal_address(s: &str) -> String {
    let c: Vec<char> = literal(s).chars().collect();
    let mut out = String::with_capacity(c.len());
    let mut escaped = false;
    for (i, &x) in c.iter().enumerate() {
        if x == '<' && !escaped && autolink_end(&c, i).is_some() {
            out.push('\\');
        }
        escaped = x == '\\' && !escaped;
        out.push(x);
    }
    out
}

/// Backslash escapes undone, nothing else: for text a chunk shows with its
/// Markdown on (a heading's, and with `keep_pipes` a table's).
pub(crate) fn unescape(s: &str, keep_pipes: bool) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(&next)
                if c == '\\' && next.is_ascii_punctuation() && !(keep_pipes && next == '|') =>
            {
                out.push(next);
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_goes_and_text_stays() {
        for (md, text) in [
            ("**bold** and *it* and ***both***", "bold and it and both"),
            (
                "**Note:**text and **标题：**内容",
                "Note:text and 标题：内容",
            ),
            ("5 * 3 and 2 * 4", "5 * 3 and 2 * 4"),
            ("a *b **c** d* e", "a b c d e"),
            ("snake_case _it_ __init", "snake_case it __init"),
            (
                "see [12] and [13][14] and arr[0]",
                "see [12] and [13][14] and arr[0]",
            ),
            ("[text](http://x/a_(b)) end", "text end"),
            ("![alt](x.png) ![](y.png)", "[Image: alt] [Image]"),
            ("a < b, Map<K, V>, x<y and z", "a < b, Map<K, V>, x<y and z"),
            ("a <b>c</b> <br/> <a href=\"u\">d</a>", "a c  d"),
            ("<ann@x.org> <https://x.org>", "ann@x.org https://x.org"),
            ("`code` ``a`b`` lone ` tick", "code a`b lone ` tick"),
            ("~~gone~~ ~~ not", "gone ~~ not"),
            ("C:\\new\\dir \\*star\\*", "C:\\new\\dir *star*"),
            ("**unclosed and *a", "**unclosed and *a"),
            (
                "An unterminated <a href= tag",
                "An unterminated <a href= tag",
            ),
        ] {
            assert_eq!(strip_inline(md), text, "{md}");
        }
    }

    #[test]
    fn a_bracket_is_a_link_only_where_it_is_defined() {
        let text =
            "[docs] and [the docs][docs] and [x] and a note[^1]\n\n[docs]: http://x\n[^1]: n";
        let read = |s: &str| with_definitions(text, || strip_inline(s));
        assert_eq!(
            read("[docs] and [the docs][docs] and [x]"),
            "docs and the docs and [x]"
        );
        assert_eq!(read("a note[^1] and [^2]"), "a note and [^2]");
        assert_eq!(strip_inline("[docs]"), "[docs]");
    }

    #[test]
    fn literal_text_survives_and_plain_text_is_untouched() {
        for s in [
            "M*A*S*H",
            "__init__",
            "List<String>",
            "Map<key, value>",
            "*a: b*",
            "a~~b~~c",
            "`x` and `",
            "[a](b)",
            "[a]: b",
            "[^1]",
            "![x]",
            "C:\\_x\\",
            "\\*",
            "std<a:b>",
            "***",
            "*",
            "_ _",
            "<!-- x -->",
            "2**10**3",
            "a_b_ _c",
            "\\\\server\\*",
        ] {
            assert_eq!(strip_inline(&literal(s)), s, "{s} -> {}", literal(s));
        }
        for s in [
            "5 * 3",
            "snake_case_name",
            "see [12]",
            "a < b",
            "Name: ____",
            "C:\\new",
            "a & b!",
        ] {
            assert_eq!(literal(s), s);
        }
    }

    #[test]
    fn a_line_start_that_would_open_a_block_is_escaped() {
        for s in [
            "# a",
            "## a",
            "#",
            "1. a",
            "12) a",
            "> a",
            ">5",
            "- a",
            "-",
            "+ a",
            "* a",
            "| a | b",
            "```rust",
            "~~~",
            "---",
            "- - -",
            "===",
            "***",
            "___",
            "  - a",
            "text\n- a",
            "text\n--",
            "text\n=",
        ] {
            let out = escape_block_start(&literal(s)).into_owned();
            assert!(
                out.contains('\\') && block_start(&out, true).is_none(),
                "{out}"
            );
            assert_eq!(strip_inline(&out), s, "{out}");
            let md = settle(&escape_block_start(&mark(s)));
            assert_eq!(strip_inline(&md), s, "{md}");
        }
        for s in [
            "-5 degrees",
            "#hashtag",
            "3.5 kg",
            "1.a",
            "####### a",
            "a - b",
            "-- flags",
            "= x",
            "+1",
            "*word*",
            "2024 was a year",
            "--",
            "==",
            "```a``` b",
        ] {
            assert_eq!(escape_block_start(s), s);
        }
    }

    /// Every short string over the special characters comes back whole, on
    /// its own and between our own bold markers.
    #[test]
    fn every_combination_survives() {
        let alphabet = [
            '*', '_', '`', '<', '[', ']', '(', ')', '\\', '~', '>', 'a', ' ', '!', ':',
        ];
        let mut stack = vec![String::new()];
        let mut n = 0;
        while let Some(s) = stack.pop() {
            if !s.is_empty() {
                assert_eq!(strip_inline(&literal(&s)), s, "{:?}", literal(&s));
                if !s.starts_with(' ') && !s.ends_with(' ') {
                    let md = settle(&format!("**{}** x", mark(&s)));
                    assert_eq!(strip_inline(&md), format!("{s} x"), "{md:?}");
                }
                n += 1;
            }
            if s.chars().count() < 4 {
                stack.extend(alphabet.iter().map(|c| format!("{s}{c}")));
            }
        }
        assert!(n > 50_000);
    }
}
