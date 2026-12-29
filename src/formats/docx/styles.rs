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

use quick_xml::events::Event;
use quick_xml::Reader;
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

fn val(e: &quick_xml::events::BytesStart<'_>) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        let k = a.key.as_ref();
        (k == b"w:val" || k == b"val").then(|| crate::entities::decode_attr(&a))
    })
}

fn attr(e: &quick_xml::events::BytesStart<'_>, name: &[u8]) -> Option<String> {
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

impl Styles {
    pub(super) fn parse(xml: &str) -> Styles {
        let mut reader = Reader::from_str(xml);
        let mut map = HashMap::new();
        let mut cur: Option<(String, StyleDef)> = None;
        let (mut num_id, mut ilvl) = (None::<u32>, 0u8);
        // A table style's formatting for some rows only is not the style's.
        let (mut in_default, mut in_part, mut default_vanish) = (false, false, false);
        loop {
            let ev = reader.read_event();
            let (e, is_end) = match &ev {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => (Some(e.clone()), false),
                Ok(Event::End(e)) => {
                    match e.local_name().as_ref() {
                        b"rPrDefault" => in_default = false,
                        b"tblStylePr" => in_part = false,
                        _ => {}
                    }
                    if e.local_name().as_ref() == b"style" {
                        if let Some((id, mut def)) = cur.take() {
                            // numId 0 is the spec's explicit "no numbering".
                            def.numbering = num_id.filter(|n| *n != 0).map(|n| (n, ilvl));
                            map.insert(id, def);
                        }
                        num_id = None;
                        ilvl = 0;
                    }
                    (None, true)
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => (None, false),
            };
            let (Some(e), false) = (e, is_end) else {
                continue;
            };
            let open = matches!(ev, Ok(Event::Start(_)));
            match e.local_name().as_ref() {
                b"rPrDefault" => in_default = open,
                b"tblStylePr" => in_part = open,
                b"vanish" if in_default => default_vanish = on_off(val(&e).as_deref()),
                b"vanish" if in_part => {}
                b"style" => {
                    if let Some(id) = attr(&e, b"styleId") {
                        cur = Some((id, StyleDef::default()));
                    }
                }
                b"name" => {
                    if let Some((_, d)) = cur.as_mut() {
                        d.name = val(&e);
                    }
                }
                b"basedOn" => {
                    if let Some((_, d)) = cur.as_mut() {
                        d.based_on = val(&e);
                    }
                }
                b"outlineLvl" => {
                    if let Some((_, d)) = cur.as_mut() {
                        d.outline = val(&e).and_then(|v| v.trim().parse().ok());
                    }
                }
                b"vanish" => {
                    if let Some((_, d)) = cur.as_mut() {
                        d.vanish = Some(on_off(val(&e).as_deref()));
                    }
                }
                b"numId" if cur.is_some() => num_id = val(&e).and_then(|v| v.trim().parse().ok()),
                b"ilvl" if cur.is_some() => {
                    ilvl = val(&e).and_then(|v| v.trim().parse().ok()).unwrap_or(0)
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

    /// `(numId, ilvl)` a style applies through its chain, if any.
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

pub(super) fn read<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Styles {
    let part = super::images_rels::related_part(archive, "styles", "word/styles.xml");
    let Ok(f) = archive.by_name(&part) else {
        return Styles::default();
    };
    let mut xml = String::new();
    if f.take(10 * 1024 * 1024).read_to_string(&mut xml).is_err() {
        return Styles::default();
    }
    Styles::parse(&xml)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styles(xml: &str) -> Styles {
        Styles::parse(&format!(r#"<w:styles xmlns:w="w">{xml}</w:styles>"#))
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
        assert_eq!(s.numbering("Off"), None);
    }
}
