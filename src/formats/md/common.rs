pub use super::inline::strip_inline;
/// Shared types, constants, block parser, and helper functions used by every
/// MD chunking strategy.
// Re-export shared utilities so strategy files can keep importing from super::common.
pub use crate::shared::{has_keyword_overlap, split_at_sentences, tokenize_keywords};

/// Classify prose length into a ContentType variant.
/// Decode a `.md` document and strip its YAML front matter.
///
/// Front matter is metadata for a site generator, not body text, and leaving it
/// in did two things. It became chunk 1 verbatim — every Fumadocs/Hugo page
/// opened with `title: …\ndraft: false` — and, worse, the closing `---` read as
/// a **setext underline**, promoting the last front-matter line to a heading.
/// Measured: `tags: [a, b]` was classified `heading`, so a page's section
/// structure began with a YAML key.
///
/// Only a fence at the very start counts, and only `---`; a `---` later in the
/// document is a horizontal rule or a setext underline and must stay one. An
/// unterminated fence is left alone rather than swallowing the whole document.
pub(crate) fn decode_body(bytes: &[u8]) -> String {
    let text = crate::text_encoding::decode_text(bytes).0;
    strip_front_matter(&text).to_string()
}

/// The body with any leading YAML front-matter block removed.
pub(super) fn strip_front_matter(text: &str) -> &str {
    let rest = match text.strip_prefix("---\n") {
        Some(r) => r,
        None => return text,
    };
    // The close is a line that is exactly `---`.
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        offset += line.len();
        if trimmed == "---" {
            return rest[offset..].trim_start_matches(['\r', '\n']);
        }
    }
    // No closing fence: this is not front matter.
    text
}

pub fn classify_prose(text: &str) -> ContentType {
    if text.len() > 900 {
        ContentType::LongSingleParagraph
    } else if text.len() < 90 {
        ContentType::ShortDisconnectedParagraph
    } else {
        ContentType::PlainParagraph
    }
}

/// Join `parts` — each a section's text and its block — and split the result at
/// `\n\n` paragraph boundaries so no piece exceeds `max_chars`, each piece
/// with the blocks it was built from. A blank line inside a fenced code block
/// is not a boundary. Attribution is done by *offset* into the joined text. Re-splitting each part separately would be
/// simpler and wrong: a part ending in a newline joins to `"a\n\n\nb"`, which
/// splits differently from the parts it came from.
pub fn split_at_paragraph_boundary_spanned(
    parts: &[(String, usize)],
    max_chars: usize,
) -> Vec<(String, Option<BlockSpan>)> {
    let joined = parts
        .iter()
        .map(|(c, _)| c.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");

    // Where each source part sits in the joined text, so an offset can name it.
    let mut sources: Vec<(std::ops::Range<usize>, usize)> = Vec::with_capacity(parts.len());
    let mut at = 0usize;
    for (content, block) in parts {
        sources.push((at..at + content.len(), *block));
        at += content.len() + 2; // the "\n\n" the join inserts
    }
    let span_of = |range: std::ops::Range<usize>| {
        let mut span = None;
        for (source, block) in &sources {
            // Touching counts: a part that contributed any character to this
            // output part is one of its sources.
            if source.start < range.end && range.start < source.end.max(source.start + 1) {
                extend_span(&mut span, *block);
            }
        }
        span
    };

    if joined.len() <= max_chars {
        return vec![(joined.trim().to_string(), span_of(0..joined.len().max(1)))];
    }

    let mut result: Vec<(String, Option<BlockSpan>)> = Vec::new();
    let mut current = String::new();
    let mut start = 0usize;
    let mut end = 0usize;
    let mut offset = 0usize;
    let paragraphs = parts.iter().flat_map(|(content, _)| {
        let fenced = content.starts_with("```");
        let whole = fenced.then_some(content.as_str());
        let split = (!fenced).then(|| content.split("\n\n"));
        whole.into_iter().chain(split.into_iter().flatten())
    });
    for part in paragraphs {
        let here = offset..offset + part.len();
        offset += part.len() + 2;
        if current.is_empty() {
            current.push_str(part);
            start = here.start;
            end = here.end;
        } else if current.len() + 2 + part.len() <= max_chars {
            current.push_str("\n\n");
            current.push_str(part);
            end = here.end;
        } else {
            let trimmed = current.trim().to_string();
            if !trimmed.is_empty() {
                result.push((trimmed, span_of(start..end)));
            }
            current = part.to_string();
            start = here.start;
            end = here.end;
        }
    }
    let trimmed = current.trim().to_string();
    if !trimmed.is_empty() {
        result.push((trimmed, span_of(start..end)));
    }
    if result.is_empty() {
        result.push((joined.trim().to_string(), span_of(0..joined.len().max(1))));
    }
    result
}

pub const MAX_CHUNK_CHARS: usize = 1200;
pub const MIN_CHUNK_CHARS: usize = 350;

// ── Content types ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentType {
    PlainParagraph,
    HeadingSection,
    BulletNumberedList,
    Table,
    CodeBlock,
    LongSingleParagraph,
    ShortDisconnectedParagraph,
    Semantic,
    Section,
    SlidingWindow,
    Sentence,
    PageAware,
}

impl ContentType {
    pub fn as_str(self) -> &'static str {
        match self {
            ContentType::PlainParagraph => "plain_paragraph",
            ContentType::HeadingSection => "heading",
            ContentType::BulletNumberedList => "bullet_list",
            ContentType::Table => "table",
            ContentType::CodeBlock => "code_block",
            ContentType::LongSingleParagraph => "long_single_paragraph",
            ContentType::ShortDisconnectedParagraph => "short_disconnected_paragraph",
            ContentType::Semantic => "semantic",
            ContentType::Section => "section",
            ContentType::SlidingWindow => "sliding_window",
            ContentType::Sentence => "sentence",
            ContentType::PageAware => "page_aware",
        }
    }
}

// ── Block model ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdBlockType {
    Heading,
    Paragraph,
    Code,
    Table,
    List,
}

#[derive(Debug, Clone)]
pub struct MdBlock {
    pub block_type: MdBlockType,
    pub content: String,
    /// Position in the document's block list, assigned once by
    /// [`parse_markdown_blocks`]. Carrying it on the block means it travels
    /// wherever the block does, including through the builders that buffer
    /// blocks and flush them later.
    pub index: usize,
    /// Position of the block this one came from before size bounding split
    /// it, which `origins` turns into the structured document's ids.
    pub source: usize,
}

// ── Chunk output ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ChunkRecordInput {
    pub content_type: ContentType,
    pub content: String,
    pub metadata: serde_json::Value,
}

/// The inclusive first and last markdown block a chunk was built from.
pub type BlockSpan = (usize, usize);

/// A chunk together with where it came from.
///
/// The span is **internal**: it never reaches a caller as itself.
/// `crate::formats::pipeline` translates it into `record_range` for the
/// formats that have records — `.json`, `.jsonl`, `.ndjson` — and drops it for
/// everything else, which is why tracking it changes no other format's
/// metadata. It rides here rather than on [`ChunkRecordInput`] because that
/// struct is built at 89 sites across five format families, none of which have
/// blocks to point at.
#[derive(Debug, Clone)]
pub struct SpannedRecord {
    pub record: ChunkRecordInput,
    pub blocks: Option<BlockSpan>,
}

impl SpannedRecord {
    /// A chunk whose origin is a single block.
    pub fn at(record: ChunkRecordInput, index: usize) -> SpannedRecord {
        SpannedRecord {
            record,
            blocks: Some((index, index)),
        }
    }

    /// A chunk built from a span the caller accumulated.
    pub fn spanning(record: ChunkRecordInput, blocks: Option<BlockSpan>) -> SpannedRecord {
        SpannedRecord { record, blocks }
    }
}

/// Grow a span to include one more block.
pub fn extend_span(span: &mut Option<BlockSpan>, index: usize) {
    *span = Some(match *span {
        Some((first, last)) => (first.min(index), last.max(index)),
        None => (index, index),
    });
}

/// The smallest span covering both, for a builder that merges two chunks.
pub fn union_span(left: Option<BlockSpan>, right: Option<BlockSpan>) -> Option<BlockSpan> {
    match (left, right) {
        (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
        (only, None) | (None, only) => only,
    }
}

// ── Heading helpers ───────────────────────────────────────────────────────────

/// Returns the ATX level (1-6) or setext level of a heading block.
pub fn heading_level(content: &str) -> u8 {
    let first = content.lines().next().unwrap_or("").trim();
    if first.starts_with('#') {
        return (first.chars().take_while(|c| *c == '#').count() as u8).min(6);
    }
    // setext: second line is all '=' (H1) or all '-' (H2)
    let mut lines = content.lines();
    lines.next();
    if let Some(ul) = lines.next() {
        let ul = ul.trim();
        if ul.len() >= 2 && ul.chars().all(|c| c == '=') {
            return 1;
        }
        if ul.len() >= 2 && ul.chars().all(|c| c == '-') {
            return 2;
        }
    }
    1
}

/// A heading's text as a chunk shows it: its Markdown on, escapes undone.
pub fn extract_heading_text(heading_block: &str) -> String {
    super::inline::unescape(heading_source(heading_block), false)
}

/// A heading block's text as written, without its `#`s or underline.
pub(crate) fn heading_source(heading_block: &str) -> &str {
    let first = heading_block.lines().next().unwrap_or(heading_block).trim();
    if first.starts_with('#') {
        return first.trim_start_matches('#').trim();
    }
    first
}

/// Maintains an ancestor heading stack: retains entries shallower than `level`
/// then pushes the new heading.
pub fn update_heading_stack(stack: &mut Vec<(u8, String)>, level: u8, text: String) {
    stack.retain(|(l, _)| *l < level);
    stack.push((level, text));
}

pub fn current_section_heading(stack: &[(u8, String)]) -> Option<String> {
    stack.last().map(|(_, t)| t.clone())
}

pub fn current_section_level(stack: &[(u8, String)]) -> u8 {
    stack.last().map(|(l, _)| *l).unwrap_or(0)
}

pub fn heading_path_strings(stack: &[(u8, String)]) -> Vec<String> {
    stack.iter().map(|(_, t)| t.clone()).collect()
}

// ── Markdown block parser ─────────────────────────────────────────────────────

/// Split any block that is too large to ever be one chunk.
///
/// Paragraphs were bounded downstream, but lists, tables and code blocks were
/// carried whole into every mode. A TopoJSON document rendered as a single
/// bullet list produced one 764,655-character chunk — orders of magnitude past
/// what an embedding model accepts, which defeats the point of chunking.
///
/// Doing it here rather than in each mode means all seven get it, and get it
/// the same way. A table repeats its header and separator in each part so every
/// part stands alone; lines are never broken mid-way, so no list item or table
/// row is mangled.
fn bound_block_size(blocks: Vec<MdBlock>) -> Vec<MdBlock> {
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        // Prose is divisible, so a line still over the cap after the line
        // split is cut at its sentences rather than emitted whole.
        // A rendered JSON record arrives as a `List` of one enormous line —
        // `elastic_rag_dataset.ndjson` record 284 is 140,079 characters — and
        // the precedent is that a bounded chunk beats an intact one.
        //
        // `Table` and `Code` are excluded: a table's rows carry its structure
        // and a code block's lines are its meaning. Only a row or line over
        // the limit on any chunk is cut.
        let divisible = matches!(
            block.block_type,
            MdBlockType::Paragraph | MdBlockType::List | MdBlockType::Heading
        );
        let parts = if divisible {
            crate::shared::split_block_on_lines_and_sentences(&block.content, MAX_CHUNK_CHARS)
        } else if block.block_type == MdBlockType::Code {
            crate::shared::split_fenced(&block.content, MAX_CHUNK_CHARS)
        } else {
            crate::shared::split_block_on_lines(&block.content, MAX_CHUNK_CHARS, 2)
                .iter()
                .flat_map(|p| crate::shared::cap_block(p))
                .collect()
        };
        for part in parts {
            out.push(MdBlock {
                block_type: block.block_type,
                content: part,
                index: 0,
                source: block.source,
            });
        }
    }
    out
}

pub fn parse_markdown_blocks(text: &str) -> Vec<MdBlock> {
    parse_blocks_from(text, 0)
}

/// Parse a *span* of a document, numbering its blocks from `first_index`.
///
/// The whole-document entry point is this with `first_index` of 0. It is
/// separate because block numbering used to be `enumerate()` over the finished
/// `Vec`, which is a whole-document operation and one of the three things that
/// stopped a builder resuming mid-document.
pub(crate) fn parse_blocks_from(text: &str, first_index: usize) -> Vec<MdBlock> {
    bounded(parse_markdown_blocks_unbounded(text), first_index)
}

/// Size-bound the reader's blocks and number the result from `first_index`.
pub(super) fn bounded(mut unbounded: Vec<MdBlock>, first_index: usize) -> Vec<MdBlock> {
    for (i, b) in unbounded.iter_mut().enumerate() {
        b.source = i;
        // A table's chunk shows the table, not the escapes that kept its
        // text from reading as markup; `\|` stays, or it would add a column.
        if b.block_type == MdBlockType::Table {
            b.content = super::inline::unescape(&b.content, true);
        }
    }
    let mut blocks = bound_block_size(unbounded);
    // Numbered after bounding, because bounding is what splits an oversized
    // block into several and the builders see the result.
    for (offset, block) in blocks.iter_mut().enumerate() {
        block.index = first_index + offset;
    }
    blocks
}

pub(crate) fn parse_markdown_blocks_unbounded(text: &str) -> Vec<MdBlock> {
    read_blocks(text, false)
}

/// The length of the backtick fence `line` opens: three or more, and no other
/// backtick after them, which would make it inline code.
pub(crate) fn fence_opened(line: &str) -> Option<usize> {
    let line = line.trim();
    let info = line.trim_start_matches('`');
    let run = line.len() - info.len();
    (run >= 3 && !info.contains('`')).then_some(run)
}

/// Whether `line` closes a fence of `open` backticks: at least as many, and no
/// info string.
pub(crate) fn closes_fence(line: &str, open: usize) -> bool {
    let line = line.trim();
    line.len() >= open && line.bytes().all(|b| b == b'`')
}

/// `text` as a fenced code block whose fence no line of it closes.
pub(crate) fn fenced(language: &str, text: &str) -> String {
    let inside = text
        .lines()
        .map(str::trim)
        .filter(|l| closes_fence(l, 3))
        .map(str::len)
        .max();
    let fence = "`".repeat(inside.map_or(3, |n| n + 1));
    format!("{fence}{language}\n{text}\n{fence}")
}

/// The reader. `loose_lists`: a blank line need not end a list ([`goes_on`]).
/// Only for a `.md` document: markdown the other formats assemble sets their
/// records and cells apart with blank lines, which must stay apart.
pub(crate) fn read_blocks(text: &str, loose_lists: bool) -> Vec<MdBlock> {
    let mut blocks: Vec<MdBlock> = Vec::new();
    let mut lines: Vec<&str> = text.lines().collect();

    if text.ends_with('\n') {
        lines.push("");
    }

    let mut i = 0;
    let mut paragraph: Vec<String> = Vec::new();
    let mut list: Vec<String> = Vec::new();
    let mut table: Vec<String> = Vec::new();
    // Whether the table's second line is a delimiter row.
    let mut delimited = false;
    let mut code: Vec<String> = Vec::new();
    // The length of the open fence.
    let mut fence: Option<usize> = None;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_end();
        let compact = trimmed.trim();

        if let Some(open) = fence {
            code.push(trimmed.to_string());
            if closes_fence(compact, open) {
                blocks.push(MdBlock {
                    block_type: MdBlockType::Code,
                    content: code.join("\n").trim().to_string(),
                    index: 0,
                    source: 0,
                });
                code.clear();
                fence = None;
            }
            i += 1;
            continue;
        }

        if let Some(open) = fence_opened(compact) {
            flush_text_blocks(&mut blocks, &mut paragraph, &mut list, &mut table);
            fence = Some(open);
            code.push(trimmed.to_string());
            i += 1;
            continue;
        }

        if compact.is_empty() {
            if loose_lists && !list.is_empty() {
                let mut next = i + 1;
                while lines.get(next).is_some_and(|l| l.trim().is_empty()) {
                    next += 1;
                }
                if goes_on(&list, &lines[next.min(lines.len())..]) {
                    i = next;
                    continue;
                }
                // The blank lines are read once, however many there are.
                i = next - 1;
            }
            flush_text_blocks(&mut blocks, &mut paragraph, &mut list, &mut table);
            i += 1;
            continue;
        }

        if is_horizontal_rule(compact) {
            flush_text_blocks(&mut blocks, &mut paragraph, &mut list, &mut table);
            i += 1;
            continue;
        }

        if i + 1 < lines.len() && is_setext_underline(lines[i + 1].trim()) && !compact.contains('|')
        {
            flush_text_blocks(&mut blocks, &mut paragraph, &mut list, &mut table);
            blocks.push(MdBlock {
                block_type: MdBlockType::Heading,
                content: format!("{}\n{}", compact, lines[i + 1].trim()),
                index: 0,
                source: 0,
            });
            i += 2;
            continue;
        }

        if is_atx_heading(compact) {
            flush_text_blocks(&mut blocks, &mut paragraph, &mut list, &mut table);
            blocks.push(MdBlock {
                block_type: MdBlockType::Heading,
                content: compact.to_string(),
                index: 0,
                source: 0,
            });
            i += 1;
            continue;
        }

        if is_list_item_line(compact) {
            if !table.is_empty() {
                flush_table(&mut blocks, &mut table);
            }
            if !paragraph.is_empty() {
                flush_paragraph(&mut blocks, &mut paragraph);
            }
            // Keep the leading whitespace: a list's nesting is carried entirely
            // by its indentation, and pushing the trimmed line here destroyed it
            // before any consumer could see it. `trimmed` is the line with only
            // trailing whitespace removed.
            list.push(trimmed.to_string());
            i += 1;
            continue;
        }

        // Inside a table every piped line is a row, however few of its cells
        // are filled; so is a header, known by the delimiter row under it.
        // Asked once a table: a row costs its own length, not the header's too.
        if table.len() == 2 {
            delimited = is_table_delimiter_row(&table[1]);
        }
        let in_table = compact.starts_with('|')
            && (table.len() > 1 && delimited
                || is_table_delimiter_row(compact) && table.len() == 1
                || table.is_empty()
                    && lines
                        .get(i + 1)
                        .is_some_and(|l| l.trim().starts_with('|') && is_table_delimiter_row(l)));
        if in_table || looks_like_table_row(compact) {
            if !list.is_empty() {
                flush_list(&mut blocks, &mut list);
            }
            if !paragraph.is_empty() {
                flush_paragraph(&mut blocks, &mut paragraph);
            }
            table.push(compact.to_string());
            i += 1;
            continue;
        }

        if !list.is_empty() {
            // A line right under an item is more of that item (CommonMark's
            // lazy continuation), unless it is a quote. Taken for a paragraph,
            // it cut every hard-wrapped item in half.
            if !compact.starts_with('>') {
                list.push(trimmed.to_string());
                i += 1;
                continue;
            }
            flush_list(&mut blocks, &mut list);
        }
        if !table.is_empty() {
            flush_table(&mut blocks, &mut table);
        }
        paragraph.push(compact.to_string());
        i += 1;
    }

    flush_text_blocks(&mut blocks, &mut paragraph, &mut list, &mut table);

    if !code.is_empty() {
        blocks.push(MdBlock {
            block_type: MdBlockType::Code,
            content: code.join("\n").trim().to_string(),
            index: 0,
            source: 0,
        });
    }

    blocks
}

/// A list item line's marker (`-`, `*`, `+`, or `.` / `)` after a number)
/// and the column its text starts in.
fn marker(line: &str) -> Option<(char, usize)> {
    let t = line.trim();
    if !is_list_item_line(t) {
        return None;
    }
    let digits = t.len() - t.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let kind = t[digits..].chars().next()?;
    let rest = &t[digits + 1..];
    let spaces = rest.len() - rest.trim_start_matches(' ').len();
    // Five or more spaces after the marker: the text is code, one space in.
    let gap = if (1..=4).contains(&spaces) { spaces } else { 1 };
    Some((kind, indent_width(line) + digits + 1 + gap))
}

/// Whether `list` goes on past a blank line, to `rest`: CommonMark's loose
/// list. An item of the same kind, an item inside the last one, or a plain
/// paragraph indented to the last item's text.
fn goes_on(list: &[String], rest: &[&str]) -> bool {
    let Some(&line) = rest.first() else {
        return false;
    };
    let (own, t) = (indent_width(line), line.trim());
    let mut items = list
        .iter()
        .rev()
        .filter_map(|l| marker(l).map(|m| (indent_width(l), m)));
    let Some(last @ (_, (_, column))) = items.next() else {
        return false;
    };
    if is_horizontal_rule(t) {
        return false;
    }
    if let Some((kind, _)) = marker(line) {
        // The item it would follow: the nearest one not deeper than it.
        return own >= column
            || std::iter::once(last)
                .chain(items)
                .find(|&(indent, _)| indent <= own)
                .is_some_and(|(_, (before, _))| before == kind);
    }
    // Anything that is a block of its own keeps ending the list.
    (column..column + 4).contains(&own)
        && !t.starts_with(['>', '#', '<', '['])
        && !t.starts_with("```")
        && !t.starts_with("~~~")
        && !t.contains('|')
        && !rest.get(1).is_some_and(|l| is_setext_underline(l.trim()))
}

pub fn flush_text_blocks(
    blocks: &mut Vec<MdBlock>,
    paragraph: &mut Vec<String>,
    list: &mut Vec<String>,
    table: &mut Vec<String>,
) {
    if !paragraph.is_empty() {
        flush_paragraph(blocks, paragraph);
    }
    if !list.is_empty() {
        flush_list(blocks, list);
    }
    if !table.is_empty() {
        flush_table(blocks, table);
    }
}

pub fn flush_paragraph(blocks: &mut Vec<MdBlock>, paragraph: &mut Vec<String>) {
    let content = paragraph.join("\n").trim().to_string();
    paragraph.clear();
    if !content.is_empty() {
        blocks.push(MdBlock {
            block_type: MdBlockType::Paragraph,
            content,
            index: 0,
            source: 0,
        });
    }
}

pub fn flush_list(blocks: &mut Vec<MdBlock>, list: &mut Vec<String>) {
    // An indented list is not nested in anything: count from its first item.
    let indent = list.first().map_or(0, |l| indent_width(l));
    let content = list
        .iter()
        .map(|l| {
            let own = indent_width(l);
            format!("{}{}", " ".repeat(own.saturating_sub(indent)), l.trim())
        })
        .collect::<Vec<_>>()
        .join("\n");
    list.clear();
    if !content.is_empty() {
        blocks.push(MdBlock {
            block_type: MdBlockType::List,
            content,
            index: 0,
            source: 0,
        });
    }
}

/// A GFM delimiter row: `| --- | :---: |`. Its presence is what makes the
/// preceding line a table header rather than a sentence containing pipes.
pub(crate) fn is_table_delimiter_row(line: &str) -> bool {
    let cells: Vec<&str> = line
        .trim()
        .trim_start_matches('|')
        .trim_end_matches('|')
        .split('|')
        .map(str::trim)
        .collect();
    !cells.is_empty()
        && cells
            .iter()
            .all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':') && c.contains('-'))
}

/// True when the collected rows really are a table.
///
/// `looks_like_table_row` only counts pipes, so a sentence like
/// "run foo | grep bar | wc -l" was flushed as `content_type: "table"`. GFM
/// requires a delimiter row, and a hand-written table without one still gives
/// itself away by starting and ending every row with a pipe. Anything else is
/// prose that happens to contain a pipe.
fn rows_form_a_table(rows: &[String]) -> bool {
    if rows.len() >= 2 && is_table_delimiter_row(&rows[1]) {
        return true;
    }
    rows.len() >= 2
        && rows
            .iter()
            .all(|r| r.trim().starts_with('|') && r.trim().ends_with('|'))
}

pub fn flush_table(blocks: &mut Vec<MdBlock>, table: &mut Vec<String>) {
    let is_table = rows_form_a_table(table);
    let content = table.join("\n").trim().to_string();
    table.clear();
    if content.is_empty() {
        return;
    }
    blocks.push(MdBlock {
        // Pipes alone do not make a table. Misclassifying prose as one is not
        // content loss, but `content_type` is a documented field consumers
        // branch on, so it has to be right.
        block_type: if is_table {
            MdBlockType::Table
        } else {
            MdBlockType::Paragraph
        },
        content,
        index: 0,
        source: 0,
    });
}

// ── Block detection ───────────────────────────────────────────────────────────

pub fn is_atx_heading(line: &str) -> bool {
    if line.is_empty() || !line.starts_with('#') {
        return false;
    }
    let hash_count = line.chars().take_while(|c| *c == '#').count();
    (1..=6).contains(&hash_count) && line.chars().nth(hash_count) == Some(' ')
}

pub fn is_setext_underline(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 3 && (t.chars().all(|c| c == '=') || t.chars().all(|c| c == '-'))
}

pub fn looks_like_table_row(line: &str) -> bool {
    if !line.contains('|') {
        return false;
    }
    let non_empty_cells = line
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .count();
    non_empty_cells >= 2
        && line
            .split('|')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .any(|cell| !cell.starts_with('[') || (cell.contains(']') && !cell.contains("](#")))
}

pub fn is_horizontal_rule(line: &str) -> bool {
    let t = line.trim();
    if t.len() < 3 {
        return false;
    }
    t.chars().all(|c| c == '-') || t.chars().all(|c| c == '*') || t.chars().all(|c| c == '_')
}

pub fn is_list_item_line(line: &str) -> bool {
    let t = line.trim();
    if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ") {
        return true;
    }
    if t.starts_with("[x] ") || t.starts_with("[ ] ") || t.starts_with("[X] ") {
        return true;
    }
    let digits = digit_run(t);
    if digits > 0 {
        let rest = &t[digits..];
        if matches!(rest.chars().next(), Some('.') | Some(')')) && rest.len() > 1 {
            return true;
        }
    }
    false
}

// ── Text cleaning ─────────────────────────────────────────────────────────────

/// Widest indent kept, so a pathological input cannot blow up a chunk.
const MAX_LIST_INDENT: usize = 24;

/// Leading whitespace of `line`, in spaces, with a tab counted as four.
pub(crate) fn indent_width(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// The items of a list block: how deep each sits, and its lines (marker taken
/// off the first). A line with no marker is more of the item above it. An item
/// is inside the one above when it starts two columns further in.
pub(crate) fn list_items<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<(u32, Vec<&'a str>)> {
    let mut open: Vec<usize> = Vec::new();
    let mut items: Vec<(u32, Vec<&str>)> = Vec::new();
    for l in lines.filter(|l| !l.trim().is_empty()) {
        match items.last_mut() {
            Some((_, item)) if !is_list_item_line(l) => item.push(l.trim()),
            _ => {
                let indent = indent_width(l);
                while open.last().is_some_and(|&above| indent < above + 2) {
                    open.pop();
                }
                open.push(indent);
                items.push((open.len() as u32 - 1, vec![strip_list_prefix(l.trim())]));
            }
        }
    }
    items
}

/// The cells of a pipe-table row, split at the pipes that are not escaped.
pub(crate) fn split_cells(row: &str) -> Vec<&str> {
    let row = row.trim();
    let row = row.strip_prefix('|').unwrap_or(row);
    let mut cells = Vec::new();
    let (mut from, mut escaped) = (0, false);
    for (i, c) in row.char_indices() {
        if c == '|' && !escaped {
            cells.push(row[from..i].trim());
            from = i + 1;
        }
        escaped = c == '\\' && !escaped;
    }
    // Nothing after a closing pipe is not a cell.
    if !row[from..].trim().is_empty() || cells.is_empty() {
        cells.push(row[from..].trim());
    }
    cells
}

/// Whether a block's text is all markup (`<br>`, `</div>`, a bare image), so
/// a chunk whose span covers it holds nothing of it.
pub(crate) fn is_blank(b: &MdBlock) -> bool {
    if !matches!(b.block_type, MdBlockType::Paragraph | MdBlockType::List) {
        return false;
    }
    // Stripping is the slow, exact answer; text outside a tag, before
    // anything that could swallow it (an image, an entity, a link with no
    // words), is a quick no.
    let list = b.block_type == MdBlockType::List;
    'lines: for line in b.content.lines() {
        let line = if list {
            strip_list_prefix(line.trim_start())
        } else {
            line
        };
        for c in line.chars() {
            match c {
                '<' | '[' | '!' | '&' | '\\' | ']' => break 'lines,
                c if c.is_alphanumeric() => return false,
                _ => {}
            }
        }
    }
    strip_block_content(&b.content, list).trim().is_empty()
}

pub fn strip_block_content(text: &str, strip_bullets: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        // A list's nesting lives entirely in its indentation, and trimming
        // every line flattened it: a three-level list came out as seven
        // unrelated lines. That hurts most on JSON, where nested objects are
        // rendered as indented bullets and the structure is the meaning.
        // Bullet markers are still stripped — the indent alone carries the
        // hierarchy, without putting Markdown syntax back into the content.
        let wrapped = strip_bullets
            && !out.is_empty()
            && !is_list_item_line(line)
            && crate::list_number::split_mark(line).is_none();
        let mut l = line.trim_start();
        while l.starts_with('>') {
            l = l.trim_start_matches('>').trim_start();
        }
        // A number the format counted stands for the list marker.
        let given = strip_bullets
            .then(|| crate::list_number::split_mark(l))
            .flatten();
        let (number, l) = match given {
            Some((_, number, text)) => (Some(number), text.into()),
            None if strip_bullets => (ordered_marker(l), strip_list_prefix(l).into()),
            // A list line read as prose keeps the number it was written with.
            None => (None, crate::list_number::unnumbered(l)),
        };
        let body = strip_inline(&l);
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        if wrapped {
            // More of the item above: on its line, where an indent of its own
            // would read as an item inside it.
            out.push(' ');
        } else {
            if !out.is_empty() {
                out.push('\n');
            }
            if strip_bullets {
                let indent = indent_width(line).min(MAX_LIST_INDENT);
                out.extend(std::iter::repeat_n(' ', indent));
            }
        }
        out.push_str(&crate::list_number::line(number, body));
    }
    out
}

pub fn strip_list_prefix(line: &str) -> &str {
    let t = line.trim_start();
    for prefix in &["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return rest.trim_start();
        }
    }
    for prefix in &["[x] ", "[X] ", "[ ] "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return rest.trim_start();
        }
    }
    if let Some(number) = ordered_marker(t) {
        return t[number.len() + 1..].trim_start();
    }
    t
}

/// The digits a list number may have, as CommonMark reads it: 0 for none or
/// too many.
fn digit_run(t: &str) -> usize {
    let n = t.bytes().take(10).take_while(u8::is_ascii_digit).count();
    if n < 10 {
        n
    } else {
        0
    }
}

/// The number a list item line starts with, `"3."` or `"3)"`.
pub(crate) fn ordered_marker(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let digits = digit_run(t);
    let rest = &t[digits..];
    (digits > 0 && (rest.starts_with(". ") || rest.starts_with(") "))).then(|| &t[..digits + 1])
}

/// A list typed lazily, `1. 1. 1.`, shows 1, 2, 3: where the second item of a
/// level repeats the first one's number, count from it. Other lists are left
/// as written.
pub(crate) fn count_lazy(content: &mut String) {
    struct Level {
        indent: usize,
        first: u64,
        items: u64,
        lazy: bool,
    }
    let mut open: Vec<Level> = Vec::new();
    let mut out: Vec<std::borrow::Cow<str>> = Vec::new();
    let mut changed = false;
    for line in content.split('\n') {
        let mut written = std::borrow::Cow::Borrowed(line);
        if is_list_item_line(line) {
            let indent = indent_width(line);
            // Sub-lists as `list_items` cuts them.
            while open.last().is_some_and(|l| indent < l.indent) {
                open.pop();
            }
            if open.last().is_some_and(|l| indent >= l.indent + 2) || open.is_empty() {
                open.push(Level {
                    indent,
                    first: 0,
                    items: 0,
                    lazy: false,
                });
            }
            let level = open.last_mut().expect("just pushed");
            let number = ordered_marker(line)
                .and_then(|m| m[..m.len() - 1].parse::<u64>().ok().map(|n| (n, m)));
            match number {
                // A bullet ends the numbered list at its level.
                None => level.items = 0,
                Some((n, marker)) => {
                    match level.items {
                        0 => (level.first, level.lazy) = (n, false),
                        1 => level.lazy = n == level.first,
                        _ => {}
                    }
                    if level.lazy && level.items > 0 {
                        let start = line.len() - line.trim_start().len();
                        written = format!(
                            "{}{}{}",
                            &line[..start],
                            level.first + level.items,
                            &line[start + marker.len() - 1..]
                        )
                        .into();
                        changed = true;
                    }
                    level.items += 1;
                }
            }
        }
        out.push(written);
    }
    if changed {
        *content = out.join("\n");
    }
}

// split_sentences, split_at_sentences, tokenize_keywords, has_keyword_overlap
// — all re-exported from crate::shared above.
