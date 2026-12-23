//! Attribute harvesting from drawing / note / blip XML events.

use super::xml_text::qname_eq;

/// Pull author-provided alt text from a `<wp:docPr>` or `<pic:cNvPr>` start /
/// empty event: `descr` (Word's "Alt text" description), else `title`. Never
/// `name`, which is the automatic "Picture 3" / "Rectangle 1".
pub(super) fn harvest_image_alt(e: &quick_xml::events::BytesStart<'_>) -> Option<String> {
    let mut descr: Option<String> = None;
    let mut title: Option<String> = None;
    for attr in e.attributes().flatten() {
        // Decoded: alt text is prose, and Word escapes its line breaks as
        // `&#xA;` (all_round.docx) and ampersands as `&amp;`.
        let value = crate::entities::decode_attr(&attr).trim().to_string();
        if value.is_empty() {
            continue;
        }
        if qname_eq(attr.key, b"descr") {
            descr.get_or_insert(value);
        } else if qname_eq(attr.key, b"title") {
            title.get_or_insert(value);
        }
    }
    descr.or(title)
}

/// Pull the `w:id` attribute from a `<w:footnoteReference>` or
/// `<w:endnoteReference>` event. The id is the document-order link to an
/// entry in `word/footnotes.xml` / `word/endnotes.xml`. Returns `None` when
/// the attribute is missing or empty.
pub(super) fn harvest_note_id(e: &quick_xml::events::BytesStart<'_>) -> Option<String> {
    for attr in e.attributes().flatten() {
        if qname_eq(attr.key, b"id") {
            let value = String::from_utf8_lossy(attr.value.as_ref())
                .trim()
                .to_string();
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

/// Pull the `r:embed` value from `<a:blip>`.
pub(super) fn harvest_blip_embed(e: &quick_xml::events::BytesStart<'_>) -> Option<String> {
    for attr in e.attributes().flatten() {
        if qname_eq(attr.key, b"embed") {
            let value = String::from_utf8_lossy(attr.value.as_ref())
                .trim()
                .to_string();
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::harvest_image_alt;

    #[test]
    fn alt_text_entities_are_decoded() {
        let xml = r#"<wp:docPr id="1" name="Picture 1" descr="Chart.&#xA;Q&amp;A"/>"#;
        let mut r = quick_xml::Reader::from_str(xml);
        let quick_xml::events::Event::Empty(e) = r.read_event().unwrap() else {
            panic!()
        };
        assert_eq!(harvest_image_alt(&e).as_deref(), Some("Chart.\nQ&A"));
    }
}
