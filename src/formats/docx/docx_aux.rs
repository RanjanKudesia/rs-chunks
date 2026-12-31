//! Auxiliary-part helpers for DOCX: footnote/endnote XML extraction and
//! bounded zip-entry reads.

use crate::formats::omml;
use quick_xml::escape::unescape;
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Read;
use zip::ZipArchive;

/// The `<` of every tag of `xml` from `from` on, with the text that starts there.
/// The fragments here are all tags a few bytes apart, where `str::find` costs
/// more to set up than to run.
fn tags_from(xml: &str, from: usize) -> impl Iterator<Item = (usize, &[u8])> {
    let b = xml.as_bytes();
    memchr::memchr_iter(b'<', &b[from..]).map(move |i| (from + i, &b[from + i..]))
}

/// Where `tag`, which starts with its only `<`, next is: `str::find`, quicker.
pub(super) fn find_tag(xml: &str, from: usize, tag: &str) -> Option<usize> {
    tags_from(xml, from)
        .find(|(_, rest)| rest.starts_with(tag.as_bytes()))
        .map(|(i, _)| i)
}

/// `xml` without its `<w:del>` and `<w:moveFrom>` elements: tracked text the
/// document no longer has.
fn without_removed(xml: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let (mut kept, mut cursor) = (0, 0);
    while let Some(start) = find_tag(xml, cursor, "<w:") {
        cursor = start + 3;
        let Some(name) = ["del", "moveFrom"].into_iter().find(|n| {
            xml[cursor..]
                .strip_prefix(n)
                .is_some_and(|r| r.starts_with([' ', '\t', '\r', '\n', '>']))
        }) else {
            continue;
        };
        let Some(open) = xml[cursor..].find('>').map(|i| cursor + i + 1) else {
            break;
        };
        if xml[..open].ends_with("/>") {
            cursor = open;
            continue;
        }
        let close = format!("</w:{name}>");
        let end = xml[open..]
            .find(&close)
            .map_or(xml.len(), |i| open + i + close.len());
        out.push_str(&xml[kept..start]);
        (kept, cursor) = (end, end);
    }
    if kept == 0 {
        return Cow::Borrowed(xml);
    }
    out.push_str(&xml[kept..]);
    Cow::Owned(out)
}

/// `xml` with one branch of each `<mc:AlternateContent>`, the first, as the
/// body walker reads: the others say the same again.
fn first_branch(xml: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut kept = 0;
    // Per open AlternateContent: has a branch been taken?
    let mut taken: Vec<bool> = Vec::new();
    // Where the branch being left out starts, and the branches open in it.
    let (mut from, mut depth) = (0, 0usize);
    for (at, tag) in tags_from(xml, 0) {
        let close = tag.starts_with(b"</");
        let name = &tag[1 + usize::from(close)..];
        let named = |n: &[u8]| {
            name.strip_prefix(n)
                .and_then(|rest| rest.first())
                .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>'))
        };
        let branch = named(b"mc:Choice") || named(b"mc:Fallback");
        if !branch && !named(b"mc:AlternateContent") {
            continue;
        }
        // Looked for up to the next tag only, so the whole pass stays linear.
        let stop = tag[1..].iter().position(|&b| b == b'>' || b == b'<');
        let Some(stop) = stop
            .map(|i| at + i + 2)
            .filter(|&i| xml.as_bytes()[i - 1] == b'>')
        else {
            continue;
        };
        if xml[..stop].ends_with("/>") {
            continue;
        }
        match (branch, close) {
            (true, false) if depth > 0 => depth += 1,
            (true, true) if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    out.push_str(&xml[kept..from]);
                    kept = stop;
                }
            }
            (false, _) if depth > 0 => {}
            (false, false) => taken.push(false),
            (false, true) => {
                taken.pop();
            }
            (true, false) => match taken.last_mut() {
                Some(true) => (from, depth) = (at, 1),
                Some(t) => *t = true,
                None => {}
            },
            (true, true) => {}
        }
    }
    // A branch never closed is left out to the end.
    if depth > 0 {
        out.push_str(&xml[kept..from]);
        kept = xml.len();
    }
    if kept == 0 && out.is_empty() {
        return Cow::Borrowed(xml);
    }
    out.push_str(&xml[kept..]);
    Cow::Owned(out)
}

pub(super) fn extract_text_from_xml(xml: &str) -> Result<String, String> {
    let xml = &*first_branch(xml);
    let xml = &*without_removed(xml);
    let mut out = String::new();
    let mut cursor = 0usize;
    // Where the last text ended: what separates it from the next one follows.
    let mut written = 0usize;

    // Each search runs on only once the cursor has passed what it found.
    let mut wt = find_next_wt_tag_start(xml, 0);
    let mut math = find_next_equation(xml, 0);

    loop {
        if wt.is_some_and(|i| i < cursor) {
            wt = find_next_wt_tag_start(xml, cursor);
        }
        if math.is_some_and(|i| i < cursor) {
            math = find_next_equation(xml, cursor);
        }
        // An equation is read whole, its `w:t` runs included.
        let is_math = math.is_some_and(|m| wt.is_none_or(|w| m < w));
        let Some(start) = (if is_math { math } else { wt }) else {
            break;
        };
        let open_end = xml[start..]
            .find('>')
            .map(|i| start + i + 1)
            .ok_or_else(|| "Malformed text tag in DOCX XML".to_string())?;

        if xml.as_bytes()[..open_end].ends_with(b"/>") {
            cursor = open_end;
            continue;
        }

        let (decoded, end) = if is_math {
            let mut reader = quick_xml::Reader::from_str(&xml[open_end..]);
            // The equation's own end tag has no start in this slice.
            reader.config_mut().check_end_names = false;
            reader.config_mut().allow_unmatched_ends = true;
            let text = omml::linear(&mut reader)?;
            (text, open_end + reader.buffer_position() as usize)
        } else {
            let close = find_tag(xml, open_end, "</w:t>").ok_or_else(|| {
                let mut from = start.saturating_sub(30);
                let mut to = (open_end + 60).min(xml.len());
                while !xml.is_char_boundary(from) {
                    from -= 1;
                }
                while !xml.is_char_boundary(to) {
                    to += 1;
                }
                format!("Unclosed text tag in DOCX XML near: {}", &xml[from..to])
            })?;
            let text = unescape(&xml[open_end..close])
                .map_err(|e| format!("Failed to decode XML entities: {e}"))?;
            (text.into_owned(), close + "</w:t>".len())
        };

        if decoded.is_empty() {
            cursor = end;
            continue;
        }

        // Runs of one paragraph join verbatim — a space was inserted between
        // every `<w:t>`, splitting words that change formatting mid-word
        // (`Бет ўў ў` in poi_WordWithAttachments' header). Paragraphs are
        // separated by one space.
        let (mut hyphen, mut gap) = (false, false);
        for (_, tag) in tags_from(&xml[written..start], 0) {
            hyphen |= tag.starts_with(b"<w:noBreakHyphen");
            gap |= ["</w:p>", "<w:tab/>", "<w:ptab", "<w:br", "<w:cr"]
                .iter()
                .any(|g| tag.starts_with(g.as_bytes()));
        }
        if hyphen {
            out.push('\u{2011}');
        }
        if !out.is_empty() && gap {
            out.push(' ');
        }
        out.push_str(&decoded);

        (cursor, written) = (end, end);
    }

    Ok(super::runs::plain(&out))
}

/// The next `<m:oMath>` start tag (`<m:oMathPara>` only wraps them).
fn find_next_equation(xml: &str, from: usize) -> Option<usize> {
    let mut found = xml[from..].match_indices("<m:oMath").map(|(i, _)| from + i);
    found.find(|i| {
        let next = xml.as_bytes().get(i + "<m:oMath".len());
        matches!(next, Some(b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n'))
    })
}

pub(super) fn find_next_wt_tag_start(xml: &str, from: usize) -> Option<usize> {
    let mut cursor = from;
    while let Some(start) = find_tag(xml, cursor, "<w:t") {
        let next_index = start + 4;
        let next = xml.as_bytes().get(next_index).copied();

        if matches!(
            next,
            Some(b'>') | Some(b'/') | Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n')
        ) {
            return Some(start);
        }

        cursor = next_index;
    }
    None
}

/// Whether some text of this fragment (a header, a note, a comment) is hidden,
/// by its own formatting or a style's.
pub(super) fn holds_hidden(xml: &str, styles: &super::styles::Styles) -> bool {
    use quick_xml::events::Event;
    if !(styles.hides_any() || xml.contains("vanish")) {
        return false;
    }
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_unmatched_ends = true;
    let (mut own, mut run, mut paragraph) = (None, None, None);
    let mut tables: Vec<Option<String>> = Vec::new();
    let (mut in_run, mut in_text) = (false, false);
    while let Ok(event) = reader.read_event() {
        match &event {
            Event::Start(e) | Event::Empty(e) => {
                let val = || {
                    e.try_get_attribute("w:val")
                        .ok()
                        .flatten()
                        .map(|a| crate::entities::decode_attr(&a))
                };
                match e.local_name().as_ref() {
                    b"p" => paragraph = None,
                    b"pStyle" => paragraph = val(),
                    b"tbl" => tables.push(None),
                    b"tblStyle" => {
                        if let Some(t) = tables.last_mut() {
                            *t = val();
                        }
                    }
                    b"r" => (own, run, in_run) = (None, None, true),
                    b"rStyle" => run = val(),
                    b"vanish" if in_run => own = Some(super::styles::on_off(val().as_deref())),
                    b"t" => in_text = matches!(event, Event::Start(_)),
                    _ => {}
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                b"tbl" => {
                    tables.pop();
                }
                b"r" => in_run = false,
                b"t" => in_text = false,
                _ => {}
            },
            Event::Text(t) if in_text && !t.iter().all(u8::is_ascii_whitespace) => {
                let table = tables.last().and_then(Option::as_deref);
                let hidden = own
                    .or_else(|| styles.vanish(run.as_deref()?))
                    .or_else(|| styles.vanish(paragraph.as_deref()?))
                    .or_else(|| styles.vanish(table?))
                    .unwrap_or_else(|| styles.default_vanish());
                if hidden {
                    return true;
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    false
}

pub(super) fn extract_notes_map(xml: &str, tag: &str) -> HashMap<String, String> {
    note_blocks(xml, tag)
        .filter_map(|(id, block)| {
            let text = extract_text_from_xml(block).ok()?;
            let clean = text.trim().to_string();
            (!clean.is_empty()).then_some((id, clean))
        })
        .collect()
}

/// The ids of the notes holding hidden text.
pub(super) fn hidden_notes(
    xml: &str,
    tag: &str,
    styles: &super::styles::Styles,
) -> std::collections::HashSet<String> {
    note_blocks(xml, tag)
        .filter(|(_, block)| holds_hidden(block, styles))
        .map(|(id, _)| id)
        .collect()
}

/// Each authored note: its id and its element.
fn note_blocks<'a>(xml: &'a str, tag: &str) -> impl Iterator<Item = (String, &'a str)> {
    let mut out = Vec::new();
    let open_marker = format!("<w:{tag}");
    let close_marker = format!("</w:{tag}>");
    let mut cursor = 0usize;

    while let Some(rel_start) = xml[cursor..].find(&open_marker) {
        let start = cursor + rel_start;
        // `<w:footnote ` — not the `<w:footnotes` around them all, which took
        // the first note with it wherever no separator entry came first.
        let after = start + open_marker.len();
        if !matches!(
            xml.as_bytes().get(after),
            Some(b' ' | b'\t' | b'\r' | b'\n' | b'>')
        ) {
            cursor = after;
            continue;
        }
        let end = match xml[start..].find(close_marker.as_str()) {
            Some(i) => start + i + close_marker.len(),
            None => break,
        };

        let block = &xml[start..end];

        // Skip the auto-generated separator entries (w:type="separator",
        // "continuationSeparator", "continuationNotice") that Word inserts at
        // the top of footnotes.xml / endnotes.xml — they carry no author
        // content and would only add noise if surfaced to consumers.
        let note_type = first_tag_attr(block, "w:type");
        let is_separator = matches!(
            note_type.as_deref(),
            Some("separator") | Some("continuationSeparator") | Some("continuationNotice")
        );
        if is_separator {
            cursor = end;
            continue;
        }

        if let Some(id) = first_tag_attr(block, "w:id") {
            out.push((id, block));
        }

        cursor = end;
    }

    out.into_iter()
}

/// Read an attribute value out of the first `<…>` tag in `block`. Returns
/// `None` when the tag has no such attribute. Tolerates both `"` and `'`
/// quoted values, but assumes the opening tag does not contain a stray `>`
/// inside an attribute value (always true for well-formed DOCX XML).
pub(super) fn first_tag_attr(block: &str, attr: &str) -> Option<String> {
    let tag_end = block.find('>')?;
    let header = &block[..tag_end];
    let needle = format!("{attr}=");
    let mut search_from = 0usize;
    let next = |from: usize| {
        let mut windows = header.as_bytes()[from..].windows(needle.len());
        windows.position(|w| w[0] == needle.as_bytes()[0] && w == needle.as_bytes())
    };
    while let Some(rel) = next(search_from) {
        let idx = search_from + rel;
        // Ensure this match is at a token boundary (preceded by whitespace,
        // `<`, or string start) so we don't match `xyz{attr}=` substrings.
        let prev = idx.checked_sub(1).and_then(|p| header.as_bytes().get(p));
        let boundary_ok = matches!(
            prev,
            None | Some(b' ' | b'\t' | b'\n' | b'\r' | b'<' | b'/')
        );
        if !boundary_ok {
            search_from = idx + needle.len();
            continue;
        }
        let after = &header[idx + needle.len()..];
        let quote_char = after.chars().next()?;
        if quote_char != '"' && quote_char != '\'' {
            return None;
        }
        let rest = &after[1..];
        let end_q = rest.find(quote_char)?;
        // Values arrive escaped: an author "AT&amp;T" is AT&T.
        return Some(crate::entities::decode_attr_value(
            &rest.as_bytes()[..end_q],
        ));
    }
    None
}

pub(super) fn read_zip_entry<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    max_bytes: u64,
) -> Result<Option<String>, String> {
    match archive.by_name(name) {
        Ok(mut file) => {
            let size = file.size();
            if size > max_bytes {
                return Err(format!(
                    "{name} is too large after decompression: {} bytes (limit: {} bytes)",
                    size, max_bytes
                ));
            }
            let mut content = String::new();
            file.read_to_string(&mut content)
                .map_err(|e| format!("Failed to read {name}: {e}"))?;
            Ok(Some(content))
        }
        Err(zip::result::ZipError::FileNotFound) => Ok(None),
        Err(e) => Err(format!("Failed to open {name}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    /// The tag searches find what `str::find` finds.
    #[test]
    fn find_tag_is_str_find() {
        let xml = "é<<w:t><w:tab/> <w:t </w:t><w:t";
        for tag in ["<w:", "<w:t", "</w:t>", "<w:br"] {
            for from in (0..xml.len()).filter(|&i| xml.is_char_boundary(i)) {
                let want = xml[from..].find(tag).map(|i| from + i);
                assert_eq!(super::find_tag(xml, from, tag), want, "{tag} {from}");
            }
        }
    }

    #[test]
    fn deleted_and_moved_away_text_is_not_extracted() {
        let xml = r#"<w:p><w:r><w:t>a</w:t></w:r><w:del w:id="1"><w:r><w:tab/><w:delText>x</w:delText></w:r></w:del><w:moveFrom w:id="2"><w:r><w:t>gone</w:t></w:r></w:moveFrom><w:r><w:t>b</w:t></w:r><w:moveFromRangeEnd w:id="2"/></w:p>"#;
        assert_eq!(super::extract_text_from_xml(xml).unwrap(), "ab");
    }

    #[test]
    fn equations_read_as_in_the_body() {
        let xml = r#"<w:p><w:r><w:t xml:space="preserve">Area </w:t></w:r><m:oMathPara><m:oMath><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num><m:den><m:r><m:t>2</m:t></m:r></m:den></m:f></m:oMath></m:oMathPara></w:p><w:p><m:oMath/><m:oMath><m:r><w:t>x</w:t></m:r></m:oMath><w:r><w:t>.</w:t></w:r></w:p>"#;
        assert_eq!(super::extract_text_from_xml(xml).unwrap(), "Area a/2 x.");
    }

    #[test]
    fn many_text_elements_and_equations_read_in_linear_time() {
        let equation = "<m:oMath><m:r><m:t>x</m:t></m:r></m:oMath>";
        for unit in ["<m:oMath/>", equation, "<w:t/>"] {
            let xml = unit.repeat(5_000_000 / unit.len());
            let started = std::time::Instant::now();
            let text = super::extract_text_from_xml(&xml).unwrap();
            assert_eq!(text.is_empty(), unit != equation);
            let took = started.elapsed();
            assert!(took.as_secs() < 5, "{unit}: {took:?}");
        }
    }
}
