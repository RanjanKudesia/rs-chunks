//! What an ODF file holds beside its body text: comments, headers and
//! footers (on the master pages), and pictures stored inline as base64.

use base64::Engine;
use quick_xml::events::Event;
use quick_xml::Reader;

use super::text::{attr, collapse_ws, decode_entities, local};
use crate::document::HeaderFooter;
use crate::entities::read_event_folding_entities;

/// The rest of an element whose start tag was just read.
#[derive(Default)]
pub(super) struct Element {
    /// `dc:creator` and `dc:date`, as a comment carries them.
    pub author: Option<String>,
    pub date: Option<String>,
    /// All other text, on one line. Page-number fields are left out: what they
    /// hold is one page's number.
    pub text: String,
}

pub(super) fn read_element(reader: &mut Reader<&[u8]>) -> Result<Element, String> {
    let mut out = Element::default();
    let mut open: Vec<Vec<u8>> = Vec::new();
    let mut buf = Vec::new();
    loop {
        let mut spill = String::new();
        match read_event_folding_entities!(reader, &mut buf, &mut spill) {
            Ok(Event::Start(e)) => open.push(local(e.name().as_ref()).to_vec()),
            Ok(Event::Empty(e)) => {
                if matches!(local(e.name().as_ref()), b"s" | b"tab" | b"line-break") {
                    out.text.push(' ');
                }
            }
            Ok(Event::Text(t)) => {
                let text = decode_entities(&t.decode().unwrap_or_default());
                match open.last().map(Vec::as_slice) {
                    Some(b"creator") => out.author = Some(text),
                    Some(b"date") if open.len() == 1 => out.date = Some(text),
                    Some(b"page-number" | b"page-count") => {}
                    _ => out.text.push_str(&text),
                }
            }
            Ok(Event::End(_)) => match open.pop() {
                Some(name) if matches!(name.as_slice(), b"p" | b"h") => out.text.push(' '),
                Some(_) => {}
                None => break,
            },
            Ok(Event::Eof) => return Err("ODF XML ends inside an element".into()),
            Err(e) => return Err(format!("ODF XML is malformed: {e}")),
            _ => {}
        }
        buf.clear();
    }
    out.text = collapse_ws(&out.text);
    Ok(out)
}

/// The headers and footers of `styles.xml`'s master pages. A presentation
/// master's own frames (not its empty placeholders) are footers. Unreadable
/// XML yields what was read: the body does not depend on this part.
pub(super) fn master_text(styles_xml: &str) -> (Vec<HeaderFooter>, Vec<HeaderFooter>) {
    let (mut headers, mut footers) = (Vec::new(), Vec::new());
    // The master pages come last, after far more styles.
    let start = styles_xml.find("<office:master-styles");
    let mut reader = Reader::from_str(&styles_xml[start.unwrap_or(styles_xml.len())..]);
    let mut master = false;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = e.name();
                let (header, kind) = match name.as_ref() {
                    b"office:master-styles" => {
                        master = true;
                        continue;
                    }
                    b"style:header" => (true, "default"),
                    b"style:header-left" => (true, "even"),
                    b"style:header-first" => (true, "first"),
                    b"style:footer" => (false, "default"),
                    b"style:footer-left" => (false, "even"),
                    b"style:footer-first" => (false, "first"),
                    b"draw:frame"
                        if master
                            && attr(&e, b"presentation:placeholder").as_deref() != Some("true") =>
                    {
                        let class = attr(&e, b"presentation:class");
                        (class.as_deref() == Some("header"), "default")
                    }
                    // Not shown on a slide.
                    b"presentation:notes" | b"style:handout-master" => {
                        if reader.read_to_end_into(name, &mut Vec::new()).is_err() {
                            break;
                        }
                        continue;
                    }
                    _ => continue,
                };
                let unused = attr(&e, b"style:display").as_deref() == Some("false");
                let Ok(element) = read_element(&mut reader) else {
                    break;
                };
                if !element.text.is_empty() {
                    let to = if header { &mut headers } else { &mut footers };
                    to.push(HeaderFooter {
                        hidden: false,
                        kind: kind.into(),
                        section: None,
                        text: element.text,
                        unused,
                    });
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    (headers, footers)
}

/// An `office:binary-data` picture, named like every other picture. `None`
/// for a kind the image list does not carry.
pub(super) fn inline_image(base64: &str) -> Option<(String, Vec<u8>)> {
    let packed: String = base64.split_ascii_whitespace().collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(packed)
        .ok()?;
    let ext = match bytes.get(..4)? {
        [0x89, b'P', b'N', b'G'] => "png",
        [0xff, 0xd8, ..] => "jpg",
        b"GIF8" => "gif",
        b"RIFF" if bytes.get(8..12) == Some(b"WEBP") => "webp",
        _ => return None,
    };
    let name = crate::image_naming::name_for_path(&bytes, &format!("image.{ext}"))?;
    Some((name, bytes))
}
