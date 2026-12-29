//! Resolving XML/HTML entity references to the text they stand for.
//!
//! quick-xml 0.38 does not fold entity references into `Event::Text`. It emits
//! them as a separate `Event::GeneralRef` carrying just the name — `amp`,
//! `#8212`, `#x2014`. A walker that matches only on `Event::Text` therefore
//! *drops* them: `AT&amp;T` came out of the docx walker as `AT T`, with the
//! ampersand deleted rather than merely left encoded. Every XML walker in this
//! crate had that hole.
//!
//! Anything unrecognised is returned in its original `&name;` form. Losing an
//! exotic entity's meaning is bad; losing the characters entirely is worse, and
//! leaving `&name;` visible makes the gap obvious instead of silent.

/// The named entities of HTML 4 and XML's `apos`, sorted by name. HTML5 adds
/// some two thousand more, mostly mathematical, which stay as written; numeric
/// references cover every character.
#[rustfmt::skip]
const NAMED: &[(&str, &str)] = &[
    ("AElig", "\u{c6}"), ("Aacute", "\u{c1}"), ("Acirc", "\u{c2}"), ("Agrave", "\u{c0}"),
    ("Alpha", "\u{391}"), ("Aring", "\u{c5}"), ("Atilde", "\u{c3}"), ("Auml", "\u{c4}"),
    ("Beta", "\u{392}"), ("Ccedil", "\u{c7}"), ("Chi", "\u{3a7}"), ("Dagger", "\u{2021}"),
    ("Delta", "\u{394}"), ("ETH", "\u{d0}"), ("Eacute", "\u{c9}"), ("Ecirc", "\u{ca}"),
    ("Egrave", "\u{c8}"), ("Epsilon", "\u{395}"), ("Eta", "\u{397}"), ("Euml", "\u{cb}"),
    ("Gamma", "\u{393}"), ("Iacute", "\u{cd}"), ("Icirc", "\u{ce}"), ("Igrave", "\u{cc}"),
    ("Iota", "\u{399}"), ("Iuml", "\u{cf}"), ("Kappa", "\u{39a}"), ("Lambda", "\u{39b}"),
    ("Mu", "\u{39c}"), ("Ntilde", "\u{d1}"), ("Nu", "\u{39d}"), ("OElig", "\u{152}"),
    ("Oacute", "\u{d3}"), ("Ocirc", "\u{d4}"), ("Ograve", "\u{d2}"), ("Omega", "\u{3a9}"),
    ("Omicron", "\u{39f}"), ("Oslash", "\u{d8}"), ("Otilde", "\u{d5}"), ("Ouml", "\u{d6}"),
    ("Phi", "\u{3a6}"), ("Pi", "\u{3a0}"), ("Prime", "\u{2033}"), ("Psi", "\u{3a8}"),
    ("Rho", "\u{3a1}"), ("Scaron", "\u{160}"), ("Sigma", "\u{3a3}"), ("THORN", "\u{de}"),
    ("Tau", "\u{3a4}"), ("Theta", "\u{398}"), ("Uacute", "\u{da}"), ("Ucirc", "\u{db}"),
    ("Ugrave", "\u{d9}"), ("Upsilon", "\u{3a5}"), ("Uuml", "\u{dc}"), ("Xi", "\u{39e}"),
    ("Yacute", "\u{dd}"), ("Yuml", "\u{178}"), ("Zeta", "\u{396}"), ("aacute", "\u{e1}"),
    ("acirc", "\u{e2}"), ("acute", "\u{b4}"), ("aelig", "\u{e6}"), ("agrave", "\u{e0}"),
    ("alefsym", "\u{2135}"), ("alpha", "\u{3b1}"), ("amp", "&"), ("and", "\u{2227}"),
    ("ang", "\u{2220}"), ("apos", "'"), ("aring", "\u{e5}"), ("asymp", "\u{2248}"),
    ("atilde", "\u{e3}"), ("auml", "\u{e4}"), ("bdquo", "\u{201e}"), ("beta", "\u{3b2}"),
    ("brvbar", "\u{a6}"), ("bull", "\u{2022}"), ("cap", "\u{2229}"), ("ccedil", "\u{e7}"),
    ("cedil", "\u{b8}"), ("cent", "\u{a2}"), ("chi", "\u{3c7}"), ("circ", "\u{2c6}"),
    ("clubs", "\u{2663}"), ("cong", "\u{2245}"), ("copy", "\u{a9}"), ("crarr", "\u{21b5}"),
    ("cup", "\u{222a}"), ("curren", "\u{a4}"), ("dArr", "\u{21d3}"), ("dagger", "\u{2020}"),
    ("darr", "\u{2193}"), ("deg", "\u{b0}"), ("delta", "\u{3b4}"), ("diams", "\u{2666}"),
    ("divide", "\u{f7}"), ("eacute", "\u{e9}"), ("ecirc", "\u{ea}"), ("egrave", "\u{e8}"),
    ("empty", "\u{2205}"), ("emsp", "\u{2003}"), ("ensp", "\u{2002}"), ("epsilon", "\u{3b5}"),
    ("equiv", "\u{2261}"), ("eta", "\u{3b7}"), ("eth", "\u{f0}"), ("euml", "\u{eb}"),
    ("euro", "\u{20ac}"), ("exist", "\u{2203}"), ("fnof", "\u{192}"), ("forall", "\u{2200}"),
    ("frac12", "\u{bd}"), ("frac14", "\u{bc}"), ("frac34", "\u{be}"), ("frasl", "\u{2044}"),
    ("gamma", "\u{3b3}"), ("ge", "\u{2265}"), ("gt", ">"), ("hArr", "\u{21d4}"),
    ("harr", "\u{2194}"), ("hearts", "\u{2665}"), ("hellip", "\u{2026}"), ("iacute", "\u{ed}"),
    ("icirc", "\u{ee}"), ("iexcl", "\u{a1}"), ("igrave", "\u{ec}"), ("image", "\u{2111}"),
    ("infin", "\u{221e}"), ("int", "\u{222b}"), ("iota", "\u{3b9}"), ("iquest", "\u{bf}"),
    ("isin", "\u{2208}"), ("iuml", "\u{ef}"), ("kappa", "\u{3ba}"), ("lArr", "\u{21d0}"),
    ("lambda", "\u{3bb}"), ("lang", "\u{27e8}"), ("laquo", "\u{ab}"), ("larr", "\u{2190}"),
    ("lceil", "\u{2308}"), ("ldquo", "\u{201c}"), ("le", "\u{2264}"), ("lfloor", "\u{230a}"),
    ("lowast", "\u{2217}"), ("loz", "\u{25ca}"), ("lrm", "\u{200e}"), ("lsaquo", "\u{2039}"),
    ("lsquo", "\u{2018}"), ("lt", "<"), ("macr", "\u{af}"), ("mdash", "\u{2014}"),
    ("micro", "\u{b5}"), ("middot", "\u{b7}"), ("minus", "\u{2212}"), ("mu", "\u{3bc}"),
    ("nabla", "\u{2207}"), ("nbsp", "\u{a0}"), ("ndash", "\u{2013}"), ("ne", "\u{2260}"),
    ("ni", "\u{220b}"), ("not", "\u{ac}"), ("notin", "\u{2209}"), ("nsub", "\u{2284}"),
    ("ntilde", "\u{f1}"), ("nu", "\u{3bd}"), ("oacute", "\u{f3}"), ("ocirc", "\u{f4}"),
    ("oelig", "\u{153}"), ("ograve", "\u{f2}"), ("oline", "\u{203e}"), ("omega", "\u{3c9}"),
    ("omicron", "\u{3bf}"), ("oplus", "\u{2295}"), ("or", "\u{2228}"), ("ordf", "\u{aa}"),
    ("ordm", "\u{ba}"), ("oslash", "\u{f8}"), ("otilde", "\u{f5}"), ("otimes", "\u{2297}"),
    ("ouml", "\u{f6}"), ("para", "\u{b6}"), ("part", "\u{2202}"), ("permil", "\u{2030}"),
    ("perp", "\u{22a5}"), ("phi", "\u{3c6}"), ("pi", "\u{3c0}"), ("piv", "\u{3d6}"),
    ("plusmn", "\u{b1}"), ("pound", "\u{a3}"), ("prime", "\u{2032}"), ("prod", "\u{220f}"),
    ("prop", "\u{221d}"), ("psi", "\u{3c8}"), ("quot", "\""), ("rArr", "\u{21d2}"),
    ("radic", "\u{221a}"), ("rang", "\u{27e9}"), ("raquo", "\u{bb}"), ("rarr", "\u{2192}"),
    ("rceil", "\u{2309}"), ("rdquo", "\u{201d}"), ("real", "\u{211c}"), ("reg", "\u{ae}"),
    ("rfloor", "\u{230b}"), ("rho", "\u{3c1}"), ("rlm", "\u{200f}"), ("rsaquo", "\u{203a}"),
    ("rsquo", "\u{2019}"), ("sbquo", "\u{201a}"), ("scaron", "\u{161}"), ("sdot", "\u{22c5}"),
    ("sect", "\u{a7}"), ("shy", "\u{ad}"), ("sigma", "\u{3c3}"), ("sigmaf", "\u{3c2}"),
    ("sim", "\u{223c}"), ("spades", "\u{2660}"), ("sub", "\u{2282}"), ("sube", "\u{2286}"),
    ("sum", "\u{2211}"), ("sup", "\u{2283}"), ("sup1", "\u{b9}"), ("sup2", "\u{b2}"),
    ("sup3", "\u{b3}"), ("supe", "\u{2287}"), ("szlig", "\u{df}"), ("tau", "\u{3c4}"),
    ("there4", "\u{2234}"), ("theta", "\u{3b8}"), ("thetasym", "\u{3d1}"), ("thinsp", "\u{2009}"),
    ("thorn", "\u{fe}"), ("tilde", "\u{2dc}"), ("times", "\u{d7}"), ("trade", "\u{2122}"),
    ("uArr", "\u{21d1}"), ("uacute", "\u{fa}"), ("uarr", "\u{2191}"), ("ucirc", "\u{fb}"),
    ("ugrave", "\u{f9}"), ("uml", "\u{a8}"), ("upsih", "\u{3d2}"), ("upsilon", "\u{3c5}"),
    ("uuml", "\u{fc}"), ("weierp", "\u{2118}"), ("xi", "\u{3be}"), ("yacute", "\u{fd}"),
    ("yen", "\u{a5}"), ("yuml", "\u{ff}"), ("zeta", "\u{3b6}"), ("zwj", "\u{200d}"),
    ("zwnj", "\u{200c}"),
];

/// Resolve one entity reference body — the text between `&` and `;`.
///
/// Handles `&#NN;` and `&#xHH;` numeric references and the named entities in
/// [`NAMED`]. Returns `&name;` verbatim for anything else, so unknown entities
/// stay visible in the output rather than vanishing from it.
pub fn resolve_entity(name: &str) -> String {
    if let Some(rest) = name.strip_prefix('#') {
        let cp = match rest.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => rest.parse::<u32>().ok(),
        };
        if let Some(c) = cp.and_then(char::from_u32) {
            return c.to_string();
        }
        return format!("&{name};");
    }
    match NAMED.binary_search_by_key(&name, |(n, _)| n) {
        Ok(at) => NAMED[at].1.to_string(),
        Err(_) => format!("&{name};"),
    }
}

/// Resolve every entity reference inside a raw XML **attribute** value.
///
/// quick-xml hands attribute values back exactly as they appear on disk:
/// `Target="…?eid=2-s2.0-0024997614&amp;partnerID=K84"` arrives with the
/// `&amp;` still in it. Element *text* has always been decoded — it goes
/// through [`read_event_folding_entities!`] — but attributes had no
/// equivalent, so every OOXML relationship `Target` kept its escapes and
/// `get_markdown` emitted hyperlink URLs containing a literal `&amp;`.
///
/// An attribute value can never legitimately contain a bare `&` (XML forbids
/// it), so decoding here is unconditionally correct rather than a heuristic.
/// A `&` that does *not* start a well-formed reference is passed through
/// untouched, and an unrecognised reference survives as `&name;` — the same
/// "make the gap visible, never delete characters" rule [`resolve_entity`]
/// follows.
pub fn decode_attr_value(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    if !s.contains('&') {
        return s.into_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest: &str = s.as_ref();
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        // An entity name is `#`? followed by name characters, then `;`.
        // Anything else is a stray ampersand, kept verbatim.
        let name_end = after
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '#')
            .unwrap_or(after.len());
        if name_end > 0 && after[name_end..].starts_with(';') {
            out.push_str(&resolve_entity(&after[..name_end]));
            rest = &after[name_end + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// [`decode_attr_value`] for a quick-xml [`Attribute`](quick_xml::events::attributes::Attribute).
pub fn decode_attr(attr: &quick_xml::events::attributes::Attribute<'_>) -> String {
    decode_attr_value(attr.value.as_ref())
}

/// Resolve a `GeneralRef` event's payload, given the raw entity name bytes.
pub fn resolve_entity_bytes(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(name) => resolve_entity(name),
        // Not UTF-8: emit nothing rather than mojibake, but this cannot happen
        // for a well-formed reference (entity names are ASCII by definition).
        Err(_) => String::new(),
    }
}

/// Read one event, folding an entity reference back into the text stream.
///
/// Every walker in this crate already knows what to do with `Event::Text`, and
/// an entity reference *is* text as far as extraction is concerned. Rather than
/// teach eighteen reader loops about `Event::GeneralRef` individually, this
/// turns the reference into the text it stands for and hands back a normal
/// `Event::Text` — so the existing handling applies unchanged.
///
/// `$spill` must be a `String` that lives at least as long as the returned
/// event borrows it; declaring it inside the loop body, immediately above the
/// call, is the simple correct choice.
///
/// `$is_entity` is set to true when the event came from a reference. That
/// matters: a reference splits one element's text into several events, and the
/// walkers that space-join successive events (correct when each event *was* a
/// whole element) would otherwise turn `AT&amp;T` into `AT & T`. Callers that
/// space-join must append entity text verbatim instead.
macro_rules! read_event_folding_entities {
    ($reader:expr, $buf:expr, $spill:expr, $is_entity:expr) => {
        match $reader.read_event_into($buf) {
            Ok(quick_xml::events::Event::GeneralRef(r)) => {
                *$spill = $crate::entities::resolve_entity_bytes(r.as_ref());
                *$is_entity = true;
                // from_escaped, not new: the resolved text is already literal,
                // and `new` would re-escape "&" straight back to "&amp;".
                Ok(quick_xml::events::Event::Text(
                    quick_xml::events::BytesText::from_escaped($spill.as_str()),
                ))
            }
            other => {
                *$is_entity = false;
                other
            }
        }
    };
    ($reader:expr, $buf:expr, $spill:expr) => {{
        let mut ignored = false;
        read_event_folding_entities!($reader, $buf, $spill, &mut ignored)
    }};
}

pub(crate) use read_event_folding_entities;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_the_five_xml_predefined_entities() {
        assert_eq!(resolve_entity("amp"), "&");
        assert_eq!(resolve_entity("lt"), "<");
        assert_eq!(resolve_entity("gt"), ">");
        assert_eq!(resolve_entity("quot"), "\"");
        assert_eq!(resolve_entity("apos"), "'");
    }

    #[test]
    fn resolves_decimal_and_hex_character_references() {
        assert_eq!(resolve_entity("#8212"), "—");
        assert_eq!(resolve_entity("#x2014"), "—");
        assert_eq!(resolve_entity("#X2014"), "—");
        assert_eq!(resolve_entity("#169"), "©");
    }

    #[test]
    fn resolves_html_named_entities_that_appear_in_real_documents() {
        assert_eq!(resolve_entity("copy"), "©");
        assert_eq!(resolve_entity("nbsp"), "\u{a0}");
        assert_eq!(resolve_entity("rsquo"), "\u{2019}");
        assert_eq!(resolve_entity("hellip"), "…");
    }

    #[test]
    fn unknown_entities_stay_visible_rather_than_vanishing() {
        assert_eq!(resolve_entity("notAnEntity"), "&notAnEntity;");
        // Out-of-range and malformed numeric refs are kept, not silently dropped.
        assert_eq!(resolve_entity("#1114112"), "&#1114112;");
        assert_eq!(resolve_entity("#xZZ"), "&#xZZ;");
    }

    #[test]
    fn surrogate_code_points_are_not_forged_into_chars() {
        // char::from_u32 rejects D800-DFFF; the reference must survive as text.
        assert_eq!(resolve_entity("#xD800"), "&#xD800;");
    }

    // ── decode_attr_value ────────────────────────────────────────────────────

    fn decode(s: &str) -> String {
        decode_attr_value(s.as_bytes())
    }

    #[test]
    fn attribute_values_without_an_ampersand_are_returned_unchanged() {
        assert_eq!(decode("word/media/image1.png"), "word/media/image1.png");
        assert_eq!(decode(""), "");
    }

    #[test]
    fn relationship_targets_have_their_ampersands_decoded() {
        // The exact shape of the bug: a Scopus URL out of word/_rels.
        assert_eq!(
            decode(
                "http://www.scopus.com/record.url?eid=2-s2.0-00249&amp;partnerID=K84&amp;rel=3.0.0"
            ),
            "http://www.scopus.com/record.url?eid=2-s2.0-00249&partnerID=K84&rel=3.0.0"
        );
    }

    #[test]
    fn attribute_values_decode_the_same_table_element_text_does() {
        assert_eq!(decode("&lt;b&gt;"), "<b>");
        assert_eq!(decode("&quot;quoted&quot;"), "\"quoted\"");
        assert_eq!(decode("R&amp;D &#8212; &copy;"), "R&D — ©");
    }

    #[test]
    fn a_stray_ampersand_is_kept_rather_than_swallowed() {
        // Not well-formed XML, but real files contain it; never delete data.
        assert_eq!(decode("a & b"), "a & b");
        assert_eq!(decode("q?a=1&b=2"), "q?a=1&b=2");
        assert_eq!(decode("trailing&"), "trailing&");
    }

    #[test]
    fn unknown_references_in_attributes_stay_visible() {
        assert_eq!(decode("&notAnEntity;"), "&notAnEntity;");
    }
}
