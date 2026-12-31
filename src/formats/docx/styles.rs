//! `word/styles.xml`: what a paragraph's style actually means.
//!
//! A paragraph names its style by ID (`<w:pStyle w:val="…"/>`), and that ID is
//! an arbitrary machine key: localised ("berschrift1"), numeric ("1", "11"),
//! or custom ("SectionHeading"). Heading detection used to match the ID's
//! prefix, so every heading behind such an ID was lost — measured: 74 of 416
//! headings across 11 fixtures, including all 18 in poi_drawing.docx, whose
//! IDs "1".."4" are named "heading 1".."heading 4".
//!
//! Resolution follows the spec's inheritance model:
//!   * `outlineLvl` is a paragraph PROPERTY, so it is inherited down `basedOn`;
//!   * a built-in "heading N" carries an implicit outline level N-1 even when
//!     none is written, so that is inheritable too;
//!   * a style's NAME is not inherited — a custom style based on "Title" is not
//!     a title — so "title" matches only the style itself.
//!
//! `outlineLvl` 9 is the spec's "body text": it stops the search and is never a
//! heading.

use std::collections::HashMap;
use std::io::{Read, Seek};

use quick_xml::events::BytesStart;
use zip::ZipArchive;

#[derive(Debug, Default, Clone)]
pub(super) struct StyleDef {
    pub name: Option<String>,
    pub based_on: Option<String>,
    pub outline: Option<u32>,
    /// `(numId, ilvl)` when the style itself applies list numbering.
    pub numbering: Option<(u32, u8)>,
    /// `w:vanish`: the style hides its text.
    pub vanish: Option<bool>,
}

#[derive(Debug, Default)]
pub(super) struct Styles(
    HashMap<String, StyleDef>,
    /// The document's defaults hide text.
    bool,
);

/// Cycle guard: `basedOn` chains are short in practice; a malformed package
/// can make one circular.
const MAX_CHAIN: usize = 16;

fn val(e: &BytesStart<'_>) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        let k = a.key.as_ref();
        (k == b"w:val" || k == b"val").then(|| crate::entities::decode_attr(&a))
    })
}

fn attr(e: &BytesStart<'_>, name: &[u8]) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        let k = a.key.as_ref();
        let local = k.rsplit(|b| *b == b':').next().unwrap_or(k);
        (local == name).then(|| crate::entities::decode_attr(&a))
    })
}

/// An OOXML on/off property: on unless its value says otherwise.
pub(super) fn on_off(val: Option<&str>) -> bool {
    !matches!(val, Some("0" | "false" | "off"))
}

/// "heading 3" -> 3. Built-in names are stored in English, lower case, in
/// every locale; the UI capitalises them.
fn heading_n(name: &str) -> Option<u32> {
    let rest = name.trim().to_ascii_lowercase();
    let n = rest.strip_prefix("heading ")?.trim().parse::<u32>().ok()?;
    (1..=9).contains(&n).then_some(n)
}

/// Nesting depth (0-based) encoded in Word's built-in list style names:
/// "List Bullet 2" is the second level by definition. Word expresses such
/// nesting through the STYLE — each depth its own numbering instance, all at
/// ilvl 0 (lists.docx: ListBullet/2/3 -> numId 1/2/3) — so ilvl alone reports
/// every item as top-level.
pub(super) fn list_style_depth(name: &str) -> Option<u8> {
    let low = name.trim().to_ascii_lowercase();
    let rest = low.strip_prefix("list")?.trim_start();
    let rest = ["bullet", "number", "continue"]
        .iter()
        .find_map(|w| rest.strip_prefix(w))
        .unwrap_or(rest)
        .trim();
    let d: u8 = rest.parse().ok()?;
    (2..=9).contains(&d).then_some(d - 1)
}

/// The tags of `xml` that say something in `styles.xml`.
struct Tag<'a> {
    local: &'a [u8],
    /// The text between the brackets, without the slashes.
    text: &'a str,
    name_len: usize,
    is_end: bool,
    empty: bool,
}

/// `styles.xml` is mostly tags that say nothing here, so those are only stepped
/// over, from one `<` to the next (XML allows none inside a tag): a full XML
/// reader was most of the time of a small document. Names are not checked
/// against each other, and it stops where a tag that counts never ends.
fn tags(xml: &str) -> impl Iterator<Item = Tag<'_>> {
    let b = xml.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || loop {
        let open = at + memchr::memchr(b'<', &b[at..])?;
        let rest = &b[open + 1..];
        // A comment, CDATA section or instruction may hold what looks like tags.
        let skip = |from: usize, end: &str| {
            memchr::memmem::find(rest.get(from..)?, end.as_bytes()).map(|i| from + i + end.len())
        };
        let skipped = match rest.first()? {
            b'?' => Some(skip(1, "?>")?),
            b'!' if rest.starts_with(b"!--") => Some(skip(3, "-->")?),
            b'!' if rest.starts_with(b"![CDATA[") => Some(skip(8, "]]>")?),
            // A DOCTYPE, with its own declarations inside.
            b'!' => {
                let mut depth = 0usize;
                let end = memchr::memchr2_iter(b'<', b'>', rest).find(|&i| {
                    if rest[i] == b'<' {
                        depth += 1;
                        false
                    } else if depth == 0 {
                        true
                    } else {
                        depth -= 1;
                        false
                    }
                })?;
                Some(end + 1)
            }
            _ => None,
        };
        if let Some(n) = skipped {
            at = open + 1 + n;
            continue;
        }
        at = open + 1;
        let is_end = rest.first() == Some(&b'/');
        let start = usize::from(is_end);
        let (mut name_end, mut local) = (start, start);
        while let Some(&c) = rest.get(name_end) {
            match c {
                b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>' | b'<' => break,
                b':' if local == start => local = name_end + 1,
                _ => {}
            }
            name_end += 1;
        }
        let local = &rest[local..name_end];
        if !matches!(
            local,
            b"style"
                | b"name"
                | b"basedOn"
                | b"outlineLvl"
                | b"vanish"
                | b"numId"
                | b"ilvl"
                | b"rPrDefault"
                | b"tblStylePr"
        ) {
            continue;
        }
        // The closing bracket, past any inside a quoted value.
        let mut quote = 0;
        let end = name_end
            + rest[name_end..].iter().position(|&c| {
                if quote != 0 {
                    if c == quote {
                        quote = 0;
                    }
                } else if c == b'"' || c == b'\'' {
                    quote = c;
                }
                quote == 0 && c == b'>'
            })?;
        at = open + end + 2;
        let text = &xml[open + 1 + start..open + 1 + end];
        let empty = !is_end && text.ends_with('/');
        return Some(Tag {
            local,
            text: &text[..text.len() - usize::from(empty)],
            name_len: name_end - start,
            is_end,
            empty,
        });
    })
}

impl Styles {
    pub(super) fn parse(xml: &str) -> Styles {
        let mut map = HashMap::new();
        let mut cur: Option<(String, StyleDef)> = None;
        let (mut num_id, mut ilvl) = (None::<u32>, 0u8);
        // A table style's formatting for some rows only is not the style's.
        let (mut in_default, mut in_part, mut default_vanish) = (false, false, false);
        for Tag {
            local,
            text,
            name_len,
            is_end,
            empty,
        } in tags(xml)
        {
            if is_end {
                match local {
                    b"rPrDefault" => in_default = false,
                    b"tblStylePr" => in_part = false,
                    b"style" => {
                        if let Some((id, mut def)) = cur.take() {
                            def.numbering = num_id.map(|n| (n, ilvl));
                            map.insert(id, def);
                        }
                        num_id = None;
                        ilvl = 0;
                    }
                    _ => {}
                }
                continue;
            }
            // Attributes are read for these tags only.
            let e = || BytesStart::from_content(text, name_len);
            match local {
                b"rPrDefault" => in_default = !empty,
                b"tblStylePr" => in_part = !empty,
                b"vanish" if in_default => default_vanish = on_off(val(&e()).as_deref()),
                b"vanish" if in_part => {}
                b"style" => {
                    if let Some(id) = attr(&e(), b"styleId") {
                        cur = Some((id, StyleDef::default()));
                    }
                }
                b"name" => {
                    if let Some((_, d)) = cur.as_mut() {
                        d.name = val(&e());
                    }
                }
                b"basedOn" => {
                    if let Some((_, d)) = cur.as_mut() {
                        d.based_on = val(&e());
                    }
                }
                b"outlineLvl" => {
                    if let Some((_, d)) = cur.as_mut() {
                        d.outline = val(&e()).and_then(|v| v.trim().parse().ok());
                    }
                }
                b"vanish" => {
                    if let Some((_, d)) = cur.as_mut() {
                        d.vanish = Some(on_off(val(&e()).as_deref()));
                    }
                }
                b"numId" if cur.is_some() => num_id = val(&e()).and_then(|v| v.trim().parse().ok()),
                b"ilvl" if cur.is_some() => {
                    ilvl = val(&e()).and_then(|v| v.trim().parse().ok()).unwrap_or(0)
                }
                _ => {}
            }
        }
        Styles(map, default_vanish)
    }

    pub(super) fn name(&self, id: &str) -> Option<&str> {
        self.0.get(id).and_then(|d| d.name.as_deref())
    }

    /// Heading level (1-based) the style gives a paragraph, if any.
    pub(super) fn heading_level(&self, id: &str) -> Option<u32> {
        let mut cur = Some(id.to_string());
        for _ in 0..MAX_CHAIN {
            let Some(sid) = cur.take() else { break };
            let Some(def) = self.0.get(&sid) else { break };
            if let Some(v) = def.outline {
                return (v < 9).then_some(v + 1);
            }
            if let Some(n) = def.name.as_deref().and_then(heading_n) {
                return Some(n);
            }
            cur = def.based_on.clone();
        }
        // Not inherited: only the style's own name can make it a title.
        let own = self.0.get(id)?.name.as_deref()?;
        own.trim().eq_ignore_ascii_case("title").then_some(1)
    }

    pub(super) fn default_vanish(&self) -> bool {
        self.1
    }

    /// Whether anything here can hide text.
    pub(super) fn hides_any(&self) -> bool {
        self.1 || self.0.values().any(|d| d.vanish == Some(true))
    }

    /// Whether the style, or the one it is based on, hides its text.
    pub(super) fn vanish(&self, id: &str) -> Option<bool> {
        let mut def = self.0.get(id)?;
        for _ in 0..MAX_CHAIN {
            if def.vanish.is_some() {
                break;
            }
            def = self.0.get(def.based_on.as_deref()?)?;
        }
        def.vanish
    }

    /// `(numId, ilvl)` a style applies through its chain, if any. numId 0 is
    /// the spec's explicit "no numbering", which stops the search.
    pub(super) fn numbering(&self, id: &str) -> Option<(u32, u8)> {
        let mut cur = Some(id.to_string());
        for _ in 0..MAX_CHAIN {
            let def = self.0.get(cur.as_deref()?)?;
            if def.numbering.is_some() {
                return def.numbering;
            }
            cur = def.based_on.clone();
        }
        None
    }
}

pub(super) fn read<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    parts: &super::images_rels::Parts,
) -> Styles {
    let Ok(f) = archive.by_name(parts.get("styles", "word/styles.xml")) else {
        return Styles::default();
    };
    const MAX: u64 = 10 * 1024 * 1024;
    // The listed size only saves regrowing, and never beyond the limit.
    let mut xml = Vec::with_capacity(f.size().min(MAX) as usize);
    if f.take(MAX).read_to_end(&mut xml).is_err() {
        return Styles::default();
    }
    let xml = crate::text_encoding::decode_xml(xml);
    Styles::parse(&xml)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styles(xml: &str) -> Styles {
        Styles::parse(&format!(r#"<w:styles xmlns:w="w">{xml}</w:styles>"#))
    }

    /// `(name, outline, numbering, vanish)`.
    type Read = (Option<String>, Option<u32>, Option<(u32, u8)>, Option<bool>);

    /// What was read of style `A`.
    fn a(xml: &str) -> Read {
        let d = styles(xml).0.remove("A").expect("style A");
        (d.name, d.outline, d.numbering, d.vanish)
    }

    #[test]
    fn tags_in_comments_cdata_and_instructions_are_not_read() {
        let got = a(r#"<!DOCTYPE x [<!ENTITY e "v">]>
            <w:style w:styleId="A"><w:name w:val="n"/><!-- > </w:style> <w:vanish/> -->
            <![CDATA[<w:vanish/></w:style>]]><?pi <w:vanish/> ?></w:style >"#);
        assert_eq!(got, (Some("n".into()), None, None, None));
    }

    #[test]
    fn prefixes_quotes_entities_and_spacing() {
        let got = a("<style x:styleId='A' y='>'><x:name a=\"/>\" x:other='1'\n\tw:val='a &gt; b>&#x41;'/>\
                     <outlineLvl val=\"2\" /><numId w:val = \"4\"/><ilvl w:val='1'></ilvl><q:vanish\n/></style\n>");
        assert_eq!(
            got,
            (Some("a > b>A".into()), Some(2), Some((4, 1)), Some(true))
        );
    }

    #[test]
    fn a_self_closing_tag_opens_nothing() {
        let s = styles(
            r#"<w:rPrDefault /><w:vanish/><w:style w:styleId="A"><w:tblStylePr/><w:vanish/></w:style>"#,
        );
        assert!(!s.default_vanish());
        assert_eq!(s.vanish("A"), Some(true));
        let s = styles(
            r#"<w:rPrDefault><w:vanish/></w:rPrDefault><w:style w:styleId="A"><w:tblStylePr><w:vanish/></w:tblStylePr></w:style>"#,
        );
        assert!(s.default_vanish());
        assert_eq!(s.vanish("A"), None);
    }

    #[test]
    fn a_file_cut_anywhere_keeps_only_closed_styles() {
        let xml = r#"<w:style w:styleId="A"><!--c--><![CDATA[d]]><w:name w:val="é'>"/></w:style>"#;
        for cut in (0..xml.len()).filter(|&i| xml.is_char_boundary(i)) {
            assert_eq!(Styles::parse(&xml[..cut]).name("A"), None, "{cut}");
        }
        assert_eq!(Styles::parse(xml).name("A"), Some("é'>"));
    }

    #[test]
    fn numeric_ids_resolve_by_builtin_name() {
        // poi_drawing.docx: IDs "1".."4" named "heading 1".."heading 4".
        let s = styles(
            r#"<w:style w:type="paragraph" w:styleId="3"><w:name w:val="heading 3"/></w:style>"#,
        );
        assert_eq!(s.heading_level("3"), Some(3));
    }

    #[test]
    fn outline_level_is_inherited_but_names_are_not() {
        let s = styles(
            r#"<w:style w:styleId="Base"><w:name w:val="Base"/><w:pPr><w:outlineLvl w:val="0"/></w:pPr></w:style>
               <w:style w:styleId="SectionHeading"><w:name w:val="Section Heading"/><w:basedOn w:val="Base"/></w:style>
               <w:style w:styleId="Title"><w:name w:val="Title"/></w:style>
               <w:style w:styleId="Sub"><w:name w:val="Sub"/><w:basedOn w:val="Title"/></w:style>"#,
        );
        assert_eq!(
            s.heading_level("SectionHeading"),
            Some(1),
            "outlineLvl inherits"
        );
        assert_eq!(s.heading_level("Title"), Some(1));
        assert_eq!(s.heading_level("Sub"), None, "a name is not inherited");
    }

    #[test]
    fn body_text_level_nine_stops_the_search() {
        let s = styles(
            r#"<w:style w:styleId="H"><w:name w:val="heading 1"/></w:style>
               <w:style w:styleId="Body"><w:name w:val="Body"/><w:basedOn w:val="H"/><w:pPr><w:outlineLvl w:val="9"/></w:pPr></w:style>"#,
        );
        assert_eq!(s.heading_level("Body"), None);
    }

    #[test]
    fn builtin_list_style_names_carry_depth() {
        assert_eq!(list_style_depth("List Bullet 2"), Some(1));
        assert_eq!(list_style_depth("List Number 3"), Some(2));
        assert_eq!(list_style_depth("List 2"), Some(1));
        assert_eq!(list_style_depth("List Bullet"), None);
        assert_eq!(list_style_depth("List Paragraph"), None);
        assert_eq!(list_style_depth("Listing 2"), None);
    }

    #[test]
    fn circular_based_on_terminates() {
        let s = styles(
            r#"<w:style w:styleId="A"><w:name w:val="A"/><w:basedOn w:val="B"/></w:style>
               <w:style w:styleId="B"><w:name w:val="B"/><w:basedOn w:val="A"/></w:style>"#,
        );
        assert_eq!(s.heading_level("A"), None);
    }

    #[test]
    fn style_numbering_inherits_and_num_id_zero_means_none() {
        let s = styles(
            r#"<w:style w:styleId="L"><w:name w:val="L"/><w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="3"/></w:numPr></w:pPr></w:style>
               <w:style w:styleId="L2"><w:name w:val="L2"/><w:basedOn w:val="L"/></w:style>
               <w:style w:styleId="Off"><w:name w:val="Off"/><w:pPr><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr></w:style>"#,
        );
        assert_eq!(s.numbering("L2"), Some((3, 1)));
        assert_eq!(s.numbering("Off"), Some((0, 0)));
    }
}
