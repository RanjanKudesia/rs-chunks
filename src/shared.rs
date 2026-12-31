use crate::sentences;
/// Shared utilities used across all chunking format modules.
///
/// Single source of truth for stop-words, keyword helpers, sentence splitting,
/// and semantic-signal constants so batch and streaming paths are always in sync.
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

// ── Table bounds ──────────────────────────────────────────────────────────────

/// What merged and repeated table cells may add to one document. A cell's text
/// is written once freely; its copies come out of this.
pub(crate) const MAX_REPEATED_BYTES: usize = 16 << 20;

/// How deep tables in cells are read as tables; below that, as the text they
/// hold. The JSON nests six levels a table and reads back at most 128.
pub(crate) const MAX_NESTED_TABLES: usize = 16;

/// Another copy of a cell's text, or `None` once the document's copies have
/// used up [`MAX_REPEATED_BYTES`].
pub(crate) fn repeated(text: &str, budget: &mut usize) -> Option<String> {
    // The 16 is what a copy costs beyond its text, an empty one included.
    *budget = budget.checked_sub(text.len() + 16)?;
    Some(text.to_string())
}

/// How many cells to write for a row of `len` in a table of `rows` rows, the
/// widest `cols`: all of them, unless padding the short rows would dwarf the
/// table's own content.
pub(crate) fn row_width(len: usize, rows: usize, cols: usize) -> usize {
    if rows.saturating_mul(cols) > 1_000_000 {
        len
    } else {
        cols
    }
}

// ── Stop-word list ────────────────────────────────────────────────────────────

pub const STOPWORDS: &[&str] = &[
    "the", "and", "for", "are", "was", "were", "this", "that", "with", "from", "have", "been",
    "will", "they", "their", "which", "about", "into", "more", "also", "when", "than", "those",
    "these", "each", "such", "some", "can", "all", "any", "but", "not", "its", "has", "had", "you",
    "your", "our", "use", "used", "using", "may", "must", "should", "would", "could", "both",
    "over", "after", "then", "there", "here", "only", "just", "even", "very", "well", "now", "new",
    "way", "get", "set", "let", "run", "see", "per", "via", "etc", "one", "two", "three", "four",
    "five", "first", "last", "next", "same", "other", "while", "where", "how", "what", "who",
];

// ── Semantic merge-signal constants ───────────────────────────────────────────
// Single canonical source used by every format's semantic chunker.
// Batch and streaming paths import from here so they can never diverge.

pub const TRANSITION_BREAKS: &[&str] = &[
    "however",
    "nevertheless",
    "in contrast",
    "on the other hand",
    "meanwhile",
    "conversely",
    "that said",
    "in summary",
    "to summarize",
    "to conclude",
    "in conclusion",
    "to wrap up",
    "overall",
    "in closing",
];

/// Starts with a reference pronoun — signals the paragraph continues the
/// previous referent.  Entries deliberately include a trailing space so a
/// plain `starts_with` check avoids false matches on e.g. "theater".
pub const REFERENCE_STARTS: &[&str] = &[
    "this ",
    "it ",
    "they ",
    "these ",
    "that ",
    "those ",
    "its ",
    "their ",
    "such ",
    "the above",
    "the following",
    "the latter",
    "the former",
];

pub const ELABORATION_STARTS: &[&str] = &[
    "additionally",
    "furthermore",
    "moreover",
    "in addition",
    "what is more",
    "on top of that",
    "notably",
    "importantly",
    "it is worth",
    "it should be noted",
    "equally",
    "similarly",
    "likewise",
];

pub const EXAMPLE_STARTS: &[&str] = &[
    "for example",
    "for instance",
    "such as",
    "e.g.",
    "i.e.",
    "as an example",
    "to illustrate",
    "consider ",
    "as shown",
    "as seen",
    "as demonstrated",
    "take ",
    "imagine ",
];

pub const CAUSE_EFFECT_STARTS: &[&str] = &[
    "because",
    "therefore",
    "thus",
    "hence",
    "as a result",
    "consequently",
    "this means",
    "this leads",
    "this causes",
    "this results",
    "this implies",
    "this suggests",
    "so ",
];

pub const CONTRAST_CONTINUATION: &[&str] = &[
    "although",
    "even though",
    "despite",
    "whereas",
    "even if",
    "regardless",
    "notwithstanding",
    "while it",
    "while this",
];

/// Maximum chars for a semantic chunk.  Single source of truth — imported by
/// every semantic chunker so batch and streaming paths can never diverge.
pub const MAX_SEMANTIC_CHARS: usize = 1500;

/// Paragraphs at or below this length are candidates for absorption into the
/// previous chunk (signal 9 — short_paragraph).
pub const SHORT_PARA_CHARS: usize = 80;

// ── Case-insensitive prefix helper ────────────────────────────────────────────

/// Returns `true` if `text` starts with `prefix` (ASCII case-insensitive).
///
/// Uses `str::get` so it never panics on non-char-boundary slices.
#[inline]
/// Largest index <= `idx` that is a UTF-8 char boundary of `s`. Prevents a
/// panic when splitting a string on a byte budget that lands inside a multibyte
/// character (e.g. Cyrillic/CJK text at a chunk-size cutoff).
pub fn floor_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut i = idx;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub fn ci_starts_with(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .map(|s| s.eq_ignore_ascii_case(prefix))
        .unwrap_or(false)
}

// ── Keyword helpers ───────────────────────────────────────────────────────────

pub fn tokenize_keywords(text: &str) -> HashSet<String> {
    let lower = text.to_ascii_lowercase();
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 4 && !STOPWORDS.contains(w))
        .map(|s| s.to_string())
        .collect()
}

pub fn has_keyword_overlap(a: &HashSet<String>, b: &HashSet<String>) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a.intersection(b).next().is_some()
}

// ── Sentence splitting ────────────────────────────────────────────────────────

/// Splits `text` into sentences at `.`, `!`, or `?` followed by whitespace,
/// and at the ends that need none (`。`, `！`, `？`, `।`, `؟` and the like).
pub fn split_sentences(text: &str) -> Vec<String> {
    sentences(text).iter().map(|s| s.text.to_string()).collect()
}

/// [`split_sentences`], with what joins each sentence back to the one before.
pub(crate) fn sentences(text: &str) -> Vec<sentences::Sentence<'_>> {
    sentences::split(text, |text, i| {
        text[i + 1..]
            .starts_with(char::is_whitespace)
            .then_some(i + 1)
    })
}

/// Splits `text` into chunks of at most `max_chars`, breaking at sentence
/// boundaries where possible.
/// Split a block that is too large to be one chunk, on line boundaries.
///
/// Paragraphs were already bounded by [`split_at_sentences`], but lists, tables
/// and code blocks were emitted whole however big they got. A single TopoJSON
/// object rendered as one bullet list produced a 764,655-character chunk —
/// orders of magnitude past what any embedding model accepts, which makes the
/// chunk useless for the one job this library exists to do.
///
/// Lines are never broken mid-way, so a list item or table row stays intact. A
/// single line longer than `max_chars` is emitted alone rather than mangled.
/// `repeat_prefix` re-emits the leading lines (a table's header and separator)
/// at the top of every part, so each part stays readable on its own.
/// Split a block on line boundaries, then split any single line that is still
/// over the cap at its sentence boundaries.
///
/// `split_block_on_lines` deliberately never breaks a line, so one very long
/// line came out alone and over the cap (bounding the block
/// left this residue). Prose can be cut at a sentence without
/// losing meaning, so it is — and a line with no sentence boundary at all is
/// hard-split at a UTF-8 boundary, because the alternative is an unbounded
/// chunk.
///
/// Only the caller knows whether a line is divisible: a table row, a CSV
/// record and a rendered JSON object are single units whose halves mean
/// nothing, so it is cut only over [`MAX_PART_CHARS`]. So this is a separate
/// function rather than a change to `split_block_on_lines`.
pub fn split_block_on_lines_and_sentences(content: &str, max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    for part in split_block_on_lines(content, max_chars, 0) {
        if part.chars().count() <= max_chars {
            out.push(part);
            continue;
        }
        for piece in split_at_sentences(&part, max_chars) {
            if piece.chars().count() <= max_chars {
                if !piece.trim().is_empty() {
                    out.push(piece);
                }
                continue;
            }
            out.extend(hard_split(&piece, max_chars));
        }
    }
    if out.is_empty() {
        out.push(content.to_string());
    }
    out
}

/// Whether `text` is a list item's number and nothing else: `3.`, `b)`, `iv.`.
fn is_list_number(text: &str) -> bool {
    let text = text.trim();
    let Some(n) = text.strip_suffix(['.', ')']) else {
        return false;
    };
    let n = n.trim_start_matches(['(', '-']);
    !n.is_empty()
        && (n.len() <= 12 && n.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            || n.len() <= 8
                && (n.bytes().all(|b| b.is_ascii_lowercase())
                    || n.bytes().all(|b| b.is_ascii_uppercase())))
}

/// Last resort for text with no sentence boundary at all — a minified JSON
/// line, a base64 blob, a run of hyphenated tokens.
///
/// Breaks at the last word boundary in the window rather than at the character
/// the cap happens to land on, so `banana` does not come out as `bana` + `na`.
/// Falls back to a character cut only when the window holds no whitespace at
/// all, which is the genuinely indivisible case. Cuts are always on UTF-8 char
/// boundaries, so a multi-byte character is never halved.
fn hard_split(text: &str, max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while rest.chars().count() > max_chars {
        // Byte index one past the `max_chars`-th character.
        let cut = rest
            .char_indices()
            .nth(max_chars)
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        let window = &rest[..cut];
        let split_at = window
            .rfind(char::is_whitespace)
            .or_else(|| after_comma(window))
            .filter(|i| *i > 0 && !is_list_number(&window[..*i]))
            .unwrap_or(cut);
        let (head, tail) = rest.split_at(split_at);
        if !head.trim().is_empty() {
            out.push(head.trim_end().to_string());
        }
        rest = tail.trim_start();
        if rest.is_empty() {
            break;
        }
    }
    if !rest.trim().is_empty() {
        out.push(rest.to_string());
    }
    out
}

/// The byte past the last `、` or `，` of `text`.
pub(crate) fn after_comma(text: &str) -> Option<usize> {
    let comma = text.rfind(sentences::COMMAS)?;
    Some(comma + text[comma..].chars().next()?.len_utf8())
}

pub fn split_block_on_lines(content: &str, max_chars: usize, repeat_prefix: usize) -> Vec<String> {
    if content.chars().count() <= max_chars {
        return vec![content.to_string()];
    }
    let lines: Vec<&str> = content.lines().collect();
    let mut prefix: Vec<&str> = lines.iter().take(repeat_prefix).copied().collect();
    let mut prefix_len: usize = prefix.iter().map(|l| l.chars().count() + 1).sum();
    // Repeating a header this long would multiply the text, not label it.
    let repeat_prefix = if prefix_len > MAX_PART_CHARS / 2 {
        prefix.clear();
        prefix_len = 0;
        0
    } else {
        repeat_prefix
    };

    let mut parts: Vec<String> = Vec::new();
    let mut cur: Vec<&str> = prefix.clone();
    let mut cur_len = prefix_len;

    for line in lines.iter().skip(repeat_prefix) {
        let add = line.chars().count() + 1;
        if cur_len + add > max_chars && cur.len() > prefix.len() {
            parts.push(cur.join("\n"));
            cur = prefix.clone();
            cur_len = prefix_len;
        }
        cur.push(line);
        cur_len += add;
    }
    if cur.len() > prefix.len() || parts.is_empty() {
        parts.push(cur.join("\n"));
    }
    parts
}

/// The most characters any chunk holds, in every format and mode. Each mode
/// aims lower; this is what a single huge row, line, page or window is cut at.
pub(crate) const MAX_PART_CHARS: usize = 6000;

/// Where to cut `text` so that no part is over `max` characters: at a blank
/// line, else a line end, a sentence end, a space, a `、` or `，`, and only
/// then mid-word.
/// The whitespace at a cut belongs to neither part, except the indentation of
/// a line that starts one.
pub(crate) fn cut_ranges(text: &str, max: usize) -> Vec<Range<usize>> {
    cut_ranges_keeping(text, max, &[])
}

/// [`cut_ranges`], cutting before any of the `whole` spans (in order) rather
/// than inside it, where that is possible.
fn cut_ranges_keeping(text: &str, max: usize, whole: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some((end, _)) = text[at..].char_indices().nth(max) {
        let window = &text[at..at + end];
        // A cut this early would leave a sliver: try the next kind.
        let late = |i: &usize| *i >= end / 4;
        let cut = window
            .rfind("\n\n")
            .filter(late)
            .or_else(|| window.rfind('\n').filter(late))
            .or_else(|| {
                let ends = [". ", "! ", "? "].iter().filter_map(|s| window.rfind(s));
                let spaceless = sentences::last_end(&text[at..], end);
                ends.map(|i| i + 1).chain(spaceless).max().filter(late)
            })
            .or_else(|| window.rfind(char::is_whitespace).filter(late))
            .or_else(|| after_comma(window).filter(late))
            .unwrap_or(end);
        let cut = whole
            .iter()
            .find(|w| w.start < at + cut && at + cut < w.end && w.start > at)
            .map_or(cut, |w| w.start - at);
        let part = window[..cut].trim_end();
        if !part.is_empty() {
            out.push(at..at + part.len());
        }
        let rest = &text[at + cut..];
        let next = if rest.starts_with(['\n', '\r']) {
            rest.trim_start_matches(['\n', '\r'])
        } else {
            rest.trim_start()
        };
        at = text.len() - next.len();
    }
    if !text[at..].trim().is_empty() || out.is_empty() {
        out.push(at..text.len());
    }
    out
}

/// A table or code block cut at [`MAX_PART_CHARS`]. A Markdown table's header
/// and delimiter rows are repeated in each part.
pub(crate) fn cap_block(content: &str) -> Vec<String> {
    if !over_cap(content) {
        return vec![content.to_string()];
    }
    if content.starts_with("```") {
        return split_fenced(content, MAX_PART_CHARS);
    }
    // A chart's title lines stand above its table; they repeat with it.
    let table = match content.find("\n\n|") {
        Some(i) if !content.starts_with('|') => i + 2,
        _ => 0,
    };
    let header = content[table..]
        .match_indices('\n')
        .nth(1)
        .map(|(i, _)| &content[..table + i + 1])
        .filter(|h| {
            let rule = h[table..].lines().nth(1).unwrap_or_default();
            rule.contains("--") && rule.chars().all(|c| "|-: ".contains(c))
        })
        .filter(|h| h.chars().count() <= MAX_PART_CHARS / 2)
        .unwrap_or_default();
    let body = &content[header.len()..];
    cut_ranges(body, MAX_PART_CHARS - header.chars().count())
        .into_iter()
        .map(|r| format!("{header}{}", &body[r]))
        .collect()
}

/// A fenced code block cut at line ends into parts of at most `max`
/// characters, each a fenced block of its own: the opening line, language and
/// all, and a closing fence. A line is cut only when it alone is too long.
pub(crate) fn split_fenced(content: &str, max: usize) -> Vec<String> {
    if content.chars().count() <= max {
        return vec![content.to_string()];
    }
    let (open, body) = content.split_once('\n').unwrap_or((content, ""));
    let fence = &open[..open.len() - open.trim_start_matches('`').len()];
    let wrap = open.chars().count() + fence.len() + 2;
    // Room for what `cap_parts` keeps free; and repeating a fence line this
    // long would multiply the text, not label it.
    let most = MAX_PART_CHARS - 8;
    if fence.len() < 3 || wrap > max.min(most) / 2 {
        return split_block_on_lines(content, max, 0)
            .iter()
            .flat_map(|p| cut_ranges(p, MAX_PART_CHARS).into_iter().map(|r| &p[r]))
            .map(str::to_string)
            .collect();
    }
    let closes = |line: &str| crate::formats::md::common::closes_fence(line, fence.len());
    let body = match body.rsplit_once('\n') {
        Some((code, last)) if closes(last) => code,
        None if closes(body) => "",
        _ => body,
    };
    split_block_on_lines(body, max - wrap, 0)
        .iter()
        .flat_map(|p| cut_ranges(p, most - wrap).into_iter().map(|r| &p[r]))
        .map(|p| format!("{open}\n{p}\n{fence}"))
        .collect()
}

/// `parts` — each a block's id and its text — joined by `sep`, cut at
/// [`MAX_PART_CHARS`]: each piece with the ids of the blocks in it.
pub(crate) fn cap_parts(parts: &[(usize, &str)], sep: &str) -> Vec<(String, Vec<usize>)> {
    let parts: Vec<_> = parts.iter().map(|&(id, text)| (id, text, sep)).collect();
    cap_joined(&parts)
}

/// The sentences of one chunk, each as `(block, paragraph, text, separator)`,
/// ready for [`cap_joined`]: where the chunk goes into another paragraph, the
/// text keeps the paragraph break.
pub(crate) fn join_sentences<'a>(
    window: impl IntoIterator<Item = (usize, usize, &'a str, &'static str)>,
) -> Vec<(usize, &'a str, &'static str)> {
    let mut before: Option<(usize, usize, &str)> = None;
    window
        .into_iter()
        .map(|(block, paragraph, text, sep)| {
            let sep = match before.replace((block, paragraph, text)) {
                Some((_, p, _)) if p != paragraph => "\n\n",
                // A long paragraph arrives as several blocks.
                Some((b, _, t)) if b != block && sep != "\n" => sentences::rejoin(t, text),
                _ => sep,
            };
            (block, text, sep)
        })
        .collect()
}

/// [`cap_parts`] where each part says what joins it to the one before.
pub(crate) fn cap_joined(parts: &[(usize, &str, &str)]) -> Vec<(String, Vec<usize>)> {
    let mut content = String::new();
    for (i, (_, text, sep)) in parts.iter().enumerate() {
        if i > 0 {
            content.push_str(sep);
        }
        content.push_str(text);
    }
    if !over_cap(&content) {
        return vec![(content, parts.iter().map(|p| p.0).collect())];
    }
    let mut at = 0;
    let spans: Vec<(Range<usize>, usize)> = parts
        .iter()
        .enumerate()
        .map(|(i, (id, text, sep))| {
            let start = at + if i > 0 { sep.len() } else { 0 };
            at = start + text.len();
            (start..start + text.len(), *id)
        })
        .collect();
    // A fenced block is not cut apart from its fences.
    let fenced: Vec<Range<usize>> = spans
        .iter()
        .filter(|(s, _)| content[s.clone()].starts_with("```"))
        .map(|(s, _)| s.clone())
        .collect();
    // Room for the emphasis marks Word text gets back at a cut.
    cut_ranges_keeping(&content, MAX_PART_CHARS - 8, &fenced)
        .into_iter()
        .map(|r| {
            let first = spans.partition_point(|(s, _)| s.end <= r.start);
            let ids = spans[first..]
                .iter()
                .take_while(|(s, _)| s.start < r.end)
                .map(|(_, id)| *id)
                .collect();
            (content[r].to_string(), ids)
        })
        .collect()
}

fn over_cap(text: &str) -> bool {
    text.len() > MAX_PART_CHARS && text.chars().count() > MAX_PART_CHARS
}

/// A name longer than this, in a label or in `header_row`, is charged to the
/// [`Allowance`] for the rest, at each repeat.
const MAX_FREE_NAME: usize = 256;

/// Bytes a file's chunks may repeat that the file did not write there: empty
/// filled-out cells, column names no row fills, long names. It starts at 16 MB
/// and grows with the rows written, so output stays in proportion to the input.
/// When it is used up, chunks say less.
///
/// The second number is what names over 4 KB may take of it in all, however
/// many rows there are: no table has such column names, and one of 32,000
/// letters on every row would double all that is held.
pub(crate) struct Allowance(pub usize, pub usize);

impl Default for Allowance {
    fn default() -> Self {
        Allowance(16 << 20, 16 << 20)
    }
}

impl Allowance {
    /// A row was written: `bytes` of text in `cells` cells.
    pub fn earn(&mut self, bytes: usize, cells: usize) {
        let more = bytes.saturating_add(cells).saturating_mul(16);
        self.0 = self.0.saturating_add(more);
    }

    /// Spend `n` bytes, if that many are left.
    pub fn take(&mut self, n: usize) -> bool {
        let left = self.0.checked_sub(n);
        self.0 = left.unwrap_or(self.0);
        left.is_some()
    }

    /// `name` as it is repeated: whole while the allowance lasts, else cut.
    pub fn label<'a>(&mut self, name: &'a str) -> Cow<'a, str> {
        if name.len() <= MAX_FREE_NAME {
            return name.into();
        }
        let long = if name.len() > MAX_HEADER_BYTES {
            name.len()
        } else {
            0
        };
        if long <= self.1 && self.take(name.len() - MAX_FREE_NAME) {
            self.1 -= long;
            return name.into();
        }
        let mut end = MAX_FREE_NAME;
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}\u{2026}", &name[..end]).into()
    }

    /// The column names a chunk's `header_row` carries, 1,024 at most
    /// (`col_count` has the real number). `filled` is how many columns the
    /// chunk's widest row fills; names beyond it are charged.
    pub fn header_row<'a>(&mut self, names: &'a [String], filled: usize) -> Vec<Cow<'a, str>> {
        let names = &names[..names.len().min(1024)];
        let filled = filled.min(names.len());
        let beyond = names[filled..]
            .iter()
            .map(|n| n.len().min(MAX_FREE_NAME) + 64)
            .sum();
        let kept = if self.take(beyond) {
            names.len()
        } else {
            filled
        };
        names[..kept].iter().map(|n| self.label(n)).collect()
    }
}

/// Bytes of column names, or of a category's value, that each part of a cut
/// chunk may carry.
const MAX_HEADER_BYTES: usize = 4 << 10;
/// Column names in `header_row` of a part of a cut chunk.
const MAX_PART_NAMES: usize = 256;

/// Bytes of one name (a heading, a slide or section title) a chunk's metadata
/// carries: it is in every chunk under it.
pub(crate) const MAX_LABEL_BYTES: usize = MAX_HEADER_BYTES;
/// What one list (a contents list, addresses) may take in all the chunks that
/// copy it together, and what each may always have of it.
const LIST_BYTES: usize = 128 << 20;
const MIN_LIST_BYTES: usize = 16 << 10;
/// What ends a name that was cut.
const CUT: &str = " [\u{2026}]";

/// `text` as chunk metadata names it: cut past [`MAX_LABEL_BYTES`].
pub(crate) fn label(text: &str) -> String {
    if text.len() <= MAX_LABEL_BYTES {
        return text.to_string();
    }
    let mut end = MAX_LABEL_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{CUT}", &text[..end])
}

/// Metadata that `copies` chunks each get their own copy of, with each name
/// cut as [`label`] cuts it and each list at its share of [`LIST_BYTES`];
/// whether any was.
pub(crate) fn cut_copied(value: &serde_json::Value, copies: usize) -> (serde_json::Value, bool) {
    use serde_json::Value;
    fn walk(v: &Value, max: usize, cut: &mut bool) -> (Value, usize) {
        match v {
            Value::String(s) => {
                *cut |= s.len() > MAX_LABEL_BYTES;
                let s = label(s);
                let n = s.len();
                (s.into(), n)
            }
            Value::Array(all) => {
                let mut out = Vec::new();
                let mut size = 0;
                for item in all {
                    let (item, n) = walk(item, max, cut);
                    // With what a value costs beyond its text.
                    size += n + 64;
                    if size > max {
                        *cut = true;
                        break;
                    }
                    out.push(item);
                }
                (out.into(), size)
            }
            Value::Object(map) => {
                let mut size = 0;
                let out = map.iter().map(|(k, v)| {
                    let (v, n) = walk(v, max, cut);
                    size += k.len() + n;
                    (k.clone(), v)
                });
                let out = out.collect();
                (Value::Object(out), size)
            }
            other => (other.clone(), 8),
        }
    }
    let mut cut = false;
    let max = (LIST_BYTES / copies.max(1)).max(MIN_LIST_BYTES);
    (walk(value, max, &mut cut).0, cut)
}

/// Set `metadata_truncated` on each chunk that names something by a cut name.
pub(crate) fn flag_cut_names(chunks: &mut [crate::chunk::Chunk]) {
    let cut = |v: &serde_json::Value| {
        v.as_str()
            .is_some_and(|s| s.len() >= MAX_LABEL_BYTES && s.contains(CUT))
    };
    for c in chunks {
        let m = &c.metadata;
        let named = ["section_heading", "slide_title", "heading_path"]
            .iter()
            .any(|key| m.get(*key).is_some_and(cut))
            || m.get("headings")
                .and_then(|h| h.as_array())
                .is_some_and(|all| all.iter().any(|h| h.get("text").is_some_and(cut)));
        if named {
            c.metadata["metadata_truncated"] = true.into();
        }
    }
}

/// Whether the target of a link, `len` bytes, may be copied to `copies` more
/// runs: free when short, else out of `budget`.
pub(crate) fn link_fits(len: usize, copies: usize, budget: &mut usize) -> bool {
    let cost = len.saturating_sub(MAX_FREE_NAME).saturating_mul(copies);
    let left = budget.checked_sub(cost);
    *budget = left.unwrap_or(*budget);
    left.is_some()
}

/// Every part of a cut chunk gets its own copy of the metadata, so cell text
/// too long for that is shortened: a 65,000 letter "header" would else be held
/// once for every 6,000 characters of every row. For the same reason they keep
/// only the first [`MAX_PART_NAMES`] column names. A chunk that lost any of
/// this says `"metadata_truncated": true`.
fn cut_cell_text(metadata: &mut serde_json::Value) {
    use serde_json::Value;
    let mut truncated = false;
    let mut cut = |v: &mut Value, max: usize| {
        if let Value::String(s) = v {
            if s.len() > max {
                let mut end = max;
                while !s.is_char_boundary(end) {
                    end -= 1;
                }
                // A new string, so that the room of the old one is given back.
                *s = s[..end].to_string();
                truncated = true;
            }
        }
    };
    if let Some(value) = metadata.get_mut("category_value") {
        cut(value, MAX_HEADER_BYTES);
    }
    if let Some(names) = metadata.get_mut("header_row").and_then(Value::as_array_mut) {
        let dropped = names.len() > MAX_PART_NAMES;
        names.truncate(MAX_PART_NAMES);
        names.shrink_to_fit();
        let size = |v: &Value| v.as_str().map_or(0, str::len);
        if names.iter().map(size).sum::<usize>() > MAX_HEADER_BYTES {
            let share = (MAX_HEADER_BYTES / names.len()).max(32);
            names.iter_mut().for_each(|name| cut(name, share));
        }
        truncated |= dropped;
    }
    if truncated {
        metadata["metadata_truncated"] = true.into();
    }
}

/// Cut a chunk whose blocks do not depend on where it is cut (`max` is at
/// least [`MAX_PART_CHARS`]). The parts share its metadata; `added` counts
/// the extra chunks so far, so `chunk_index` stays the position.
pub(crate) fn cap_record(
    content: String,
    mut metadata: serde_json::Value,
    max: usize,
    added: &mut usize,
) -> Vec<(String, serde_json::Value)> {
    let max = max.max(MAX_PART_CHARS);
    let index = metadata.get("chunk_index").and_then(|v| v.as_u64());
    let number = |metadata: &mut serde_json::Value, by: usize| {
        if let (Some(index), true) = (index, by > 0) {
            metadata["chunk_index"] = (index as usize + by).into();
        }
    };
    if content.len() <= max {
        number(&mut metadata, *added);
        return vec![(content, metadata)];
    }
    let cuts = cut_ranges(&content, max);
    cut_cell_text(&mut metadata);
    let before = *added;
    *added += cuts.len() - 1;
    cuts.into_iter()
        .enumerate()
        .map(|(i, r)| {
            let mut metadata = metadata.clone();
            number(&mut metadata, before + i);
            (content[r].to_string(), metadata)
        })
        .collect()
}

pub fn split_at_sentences(text: &str, max_chars: usize) -> Vec<String> {
    if text.len() <= max_chars {
        return vec![text.trim().to_string()];
    }
    let mut out = Vec::new();
    let mut current = String::new();
    for s in sentences(text) {
        let (sep, sentence) = (s.sep, s.text.to_string());
        let candidate = if current.is_empty() {
            sentence.clone()
        } else {
            format!("{current}{sep}{sentence}")
        };
        // A list number is not a sentence to be left on its own.
        if candidate.len() <= max_chars || is_list_number(&current) {
            current = candidate;
        } else {
            if !current.is_empty() {
                out.push(current.trim().to_string());
            }
            current = sentence;
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    if out.is_empty() {
        vec![text.trim().to_string()]
    } else {
        out.into_iter().filter(|c| !c.is_empty()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    // ── ci_starts_with ────────────────────────────────────────────────────────

    #[test]
    fn ci_starts_with_exact_match() {
        assert!(ci_starts_with("Hello World", "Hello"));
    }

    #[test]
    fn ci_starts_with_case_insensitive() {
        assert!(ci_starts_with("HELLO world", "hello"));
        assert!(ci_starts_with("hello world", "HELLO"));
    }

    #[test]
    fn ci_starts_with_false_when_no_match() {
        assert!(!ci_starts_with("world", "Hello"));
    }

    #[test]
    fn ci_starts_with_empty_prefix_always_true() {
        assert!(ci_starts_with("anything", ""));
        assert!(ci_starts_with("", ""));
    }

    #[test]
    fn ci_starts_with_prefix_longer_than_text() {
        assert!(!ci_starts_with("hi", "hello"));
    }

    // ── tokenize_keywords ─────────────────────────────────────────────────────

    #[test]
    fn tokenize_keywords_filters_stopwords() {
        let kws = tokenize_keywords("the and for are with");
        assert!(
            kws.is_empty(),
            "expected no keywords from stopwords, got {:?}",
            kws
        );
    }

    #[test]
    fn tokenize_keywords_filters_short_tokens() {
        // Words < 4 chars are dropped even if not stopwords.
        let kws = tokenize_keywords("a an be it");
        assert!(kws.is_empty());
    }

    #[test]
    fn tokenize_keywords_extracts_meaningful_words() {
        let kws = tokenize_keywords("machine learning algorithm");
        assert!(kws.contains("machine"));
        assert!(kws.contains("learning"));
        assert!(kws.contains("algorithm"));
    }

    #[test]
    fn tokenize_keywords_lowercases_output() {
        let kws = tokenize_keywords("MACHINE Learning");
        assert!(kws.contains("machine"));
        assert!(kws.contains("learning"));
        assert!(!kws.contains("MACHINE"));
    }

    #[test]
    fn tokenize_keywords_splits_on_punctuation() {
        let kws = tokenize_keywords("machine,learning;algorithm");
        assert!(kws.contains("machine"));
        assert!(kws.contains("algorithm"));
    }

    // ── has_keyword_overlap ───────────────────────────────────────────────────

    #[test]
    fn has_keyword_overlap_returns_true_on_shared_keyword() {
        let a = tokenize_keywords("machine learning rocks");
        let b = tokenize_keywords("learning something interesting");
        assert!(has_keyword_overlap(&a, &b));
    }

    #[test]
    fn has_keyword_overlap_returns_false_when_disjoint() {
        let a = tokenize_keywords("machine learning something");
        let b = tokenize_keywords("quantum physics experiment");
        assert!(!has_keyword_overlap(&a, &b));
    }

    #[test]
    fn has_keyword_overlap_returns_false_when_either_empty() {
        let empty: HashSet<String> = HashSet::new();
        let b = tokenize_keywords("learning");
        assert!(!has_keyword_overlap(&empty, &b));
        assert!(!has_keyword_overlap(&b, &empty));
    }

    // ── split_sentences ───────────────────────────────────────────────────────

    #[test]
    fn split_sentences_splits_on_period_space() {
        let s = split_sentences("Hello world. How are you. Fine.");
        assert_eq!(s.len(), 3);
        assert_eq!(s[0], "Hello world.");
        assert_eq!(s[1], "How are you.");
    }

    #[test]
    fn split_sentences_handles_question_and_exclamation() {
        let s = split_sentences("Really? Yes! Great.");
        assert_eq!(s.len(), 3);
    }

    #[test]
    fn split_sentences_tail_without_terminal_punctuation() {
        let s = split_sentences("First sentence. trailing text");
        assert_eq!(s.len(), 2);
        assert_eq!(s[1], "trailing text");
    }

    #[test]
    fn split_sentences_no_trailing_empty_strings() {
        let s = split_sentences("One sentence.");
        assert_eq!(s.len(), 1);
        assert!(!s[0].is_empty());
    }

    // ── split_at_sentences ────────────────────────────────────────────────────

    #[test]
    fn split_at_sentences_single_when_fits() {
        let r = split_at_sentences("Short text.", 1000);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0], "Short text.");
    }

    #[test]
    fn split_at_sentences_splits_on_boundary() {
        let text = "A".repeat(80) + ". " + &"B".repeat(80) + ".";
        let r = split_at_sentences(&text, 90);
        assert!(r.len() >= 2, "expected split, got {} chunks", r.len());
    }

    #[test]
    fn split_at_sentences_no_empty_chunks() {
        let text = "First sentence. Second sentence. Third sentence.";
        let r = split_at_sentences(text, 25);
        assert!(r.iter().all(|c| !c.is_empty()));
    }
}

#[cfg(test)]
mod oversized_line_tests {
    use super::*;

    const CAP: usize = 40;

    /// A single line over the cap used to be emitted whole.
    #[test]
    fn an_oversized_line_is_split_at_its_sentences() {
        let text = "First sentence here. Second sentence here. Third sentence here. Fourth one.";
        let parts = split_block_on_lines_and_sentences(text, CAP);
        assert!(parts.len() > 1, "expected a split, got {parts:?}");
        assert!(parts.iter().all(|p| p.chars().count() <= CAP), "{parts:?}");
        assert!(parts.join(" ").contains("Fourth one."));
    }

    /// Text with no sentence boundary still has to be bounded — but it must
    /// break between words, not through one.
    #[test]
    fn a_line_without_sentences_breaks_on_word_boundaries() {
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu";
        let parts = split_block_on_lines_and_sentences(text, CAP);
        assert!(parts.iter().all(|p| p.chars().count() <= CAP), "{parts:?}");
        for word in ["alpha", "epsilon", "lambda", "theta"] {
            assert!(
                parts
                    .iter()
                    .any(|p| p.split_whitespace().any(|w| w == word)),
                "{word} was cut in half: {parts:?}"
            );
        }
    }

    /// A run with no whitespace anywhere — base64, a minified array — is the
    /// genuinely indivisible case and falls back to a character cut.
    #[test]
    fn a_run_with_no_whitespace_still_gets_bounded() {
        let text = "x".repeat(CAP * 3 + 7);
        let parts = split_block_on_lines_and_sentences(&text, CAP);
        assert!(parts.iter().all(|p| p.chars().count() <= CAP), "{parts:?}");
        assert_eq!(parts.concat().len(), text.len(), "no character was dropped");
    }

    /// Multi-byte text must never be cut through a character.
    #[test]
    fn multibyte_text_is_never_halved() {
        let text = "日本語の段落です。".repeat(20);
        let parts = split_block_on_lines_and_sentences(&text, CAP);
        assert!(parts.iter().all(|p| p.chars().count() <= CAP), "{parts:?}");
        assert!(!parts.concat().contains('\u{FFFD}'));
    }

    #[test]
    fn a_block_already_within_the_cap_is_untouched() {
        let text = "short enough";
        assert_eq!(split_block_on_lines_and_sentences(text, CAP), vec![text]);
    }
}

/// The last component of a path, as a `.doc` / `.ppt` chunk reports its
/// `source`: the same in every SDK and on every machine, and no local folder
/// ends up in stored chunks. Splits on both separators whatever the platform.
pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// First and last page or slide (1-based) of something.
pub(crate) type PageSpan = (u32, u32);

pub(crate) fn widen<K: std::hash::Hash + Eq>(
    map: &mut std::collections::HashMap<K, PageSpan>,
    key: K,
    page: u32,
) {
    let span = map.entry(key).or_insert((page, page));
    *span = (span.0.min(page), span.1.max(page));
}

/// The pages from the first to the last of `spans`.
pub(crate) fn cover(spans: impl IntoIterator<Item = PageSpan>) -> Option<PageSpan> {
    spans
        .into_iter()
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

/// Set a chunk's `metadata.blocks`: the ids, ascending and without repeats,
/// of the structured document's (`get_json`) top-level blocks it holds.
pub(crate) fn put_blocks(metadata: &mut serde_json::Value, mut ids: Vec<usize>) {
    ids.sort_unstable();
    ids.dedup();
    if let serde_json::Value::Object(map) = metadata {
        map.insert("blocks".into(), ids.into());
    }
}
