//! The text of one drawing (a slide's or a notes page's container), and which
//! of it sits in a hidden shape.

use super::numbers::{self, Numbers};
use super::records::{
    parse_header, read_txtype, RecordHeader, REC_VER_CONTAINER, RT_TEXT_BYTES_ATOM,
    RT_TEXT_CHARS_ATOM, RT_TEXT_HEADER_ATOM,
};
use super::text_extractor::{decode_ansi, decode_utf16le};
use crate::formats::odraw::{MAX_RECORD_DEPTH, RT_OPT, RT_TERTIARY_OPT};

const RT_SPGR_CONTAINER: u16 = 0xF003;
const RT_SP_CONTAINER: u16 = 0xF004;
const RT_OUTLINE_TEXT_REF_ATOM: u16 = 0x0F9E;
const RT_CLIENT_DATA: u16 = 0xF011;

#[derive(Clone)]
pub(super) struct Text {
    pub raw: String,
    /// Its shape is hidden.
    pub hidden: bool,
    pub numbers: Numbers,
}

#[derive(Default)]
pub(super) struct Drawing<'a> {
    pub texts: Vec<Text>,
    /// The numbering that a placeholder shape holds for its outline text, by
    /// that text's number as below.
    pub ref_pp9: std::collections::HashMap<u32, &'a [u8]>,
    /// Outline texts that hidden placeholders show, by their number among the
    /// slide's `TextHeaderAtom`s.
    pub hidden_refs: Vec<u32>,
}

/// The group shape booleans (0x03BF) say `fHidden` and that it is meant.
fn says_hidden(data: &[u8], shape: &RecordHeader) -> bool {
    let mut pos = shape.body_start;
    while let Some((h, next)) = parse_header(data, pos, shape.body_end) {
        if matches!(h.rec_type, RT_OPT | RT_TERTIARY_OPT) {
            let properties = data[h.body_start..h.body_end].chunks_exact(6);
            if properties.take(h.rec_instance as usize).any(|p| {
                u16::from_le_bytes([p[0], p[1]]) & 0x3FFF == 0x03BF
                    && u32::from_le_bytes([p[2], p[3], p[4], p[5]]) & 0x0002_0002 == 0x0002_0002
            }) {
                return true;
            }
        }
        if next <= pos {
            break;
        }
        pos = next;
    }
    false
}

/// The `StyleTextPropAtom` of the text atom that ends at `pos`.
pub(super) fn style_after(data: &[u8], mut pos: usize, end: usize) -> Option<&[u8]> {
    while let Some((h, next)) = parse_header(data, pos, end) {
        match h.rec_type {
            numbers::RT_STYLE_TEXT_PROP => return Some(&data[h.body_start..h.body_end]),
            RT_TEXT_HEADER_ATOM | RT_TEXT_CHARS_ATOM | RT_TEXT_BYTES_ATOM => break,
            super::records::RT_SLIDE_PERSIST_ATOM => break,
            _ => pos = next,
        }
    }
    None
}

/// The client data's numbering, of a shape.
fn pp9_of<'a>(data: &'a [u8], shape: &RecordHeader) -> Option<&'a [u8]> {
    let mut pos = shape.body_start;
    while let Some((h, next)) = parse_header(data, pos, shape.body_end) {
        if h.rec_type == RT_CLIENT_DATA {
            return numbers::shape_pp9(data, h.body_start, h.body_end);
        }
        pos = next;
    }
    None
}

/// Recursively gather the text within a subtree. Depth-capped: container
/// nesting costs 8 bytes a level, so an uncapped descent is a stack overflow
/// from a small file.
pub(super) fn collect<'a>(
    data: &'a [u8],
    start: usize,
    end: usize,
    hidden: bool,
    pp9: Option<&'a [u8]>,
    out: &mut Drawing<'a>,
    depth: usize,
) {
    let mut txtype = None;
    let mut pos = start;
    while let Some((hdr, next)) = parse_header(data, pos, end) {
        if next <= pos {
            break;
        }
        let body = &data[hdr.body_start..hdr.body_end];
        match hdr.rec_type {
            RT_TEXT_HEADER_ATOM => txtype = read_txtype(body),
            RT_TEXT_CHARS_ATOM | RT_TEXT_BYTES_ATOM => {
                let raw = if hdr.rec_type == RT_TEXT_CHARS_ATOM {
                    decode_utf16le(body)
                } else {
                    decode_ansi(body)
                };
                let style = pp9.and_then(|_| style_after(data, next, end));
                out.texts.push(Text {
                    numbers: numbers::numbers(&raw, style, pp9, txtype),
                    raw,
                    hidden,
                });
            }
            RT_OUTLINE_TEXT_REF_ATOM => {
                if let Some(at) = body.first_chunk() {
                    let n = u32::from_le_bytes(*at);
                    if hidden {
                        out.hidden_refs.push(n);
                    }
                    if let Some(pp9) = pp9 {
                        out.ref_pp9.insert(n, pp9);
                    }
                }
            }
            _ if hdr.rec_ver == REC_VER_CONTAINER && depth < MAX_RECORD_DEPTH => {
                // A group's first shape is the group itself.
                let shape = match hdr.rec_type {
                    RT_SP_CONTAINER => Some(hdr),
                    RT_SPGR_CONTAINER => parse_header(data, hdr.body_start, hdr.body_end)
                        .map(|(first, _)| first)
                        .filter(|first| first.rec_type == RT_SP_CONTAINER),
                    _ => None,
                };
                let hidden = hidden || shape.is_some_and(|s| says_hidden(data, &s));
                let pp9 = match hdr.rec_type {
                    RT_SP_CONTAINER => pp9_of(data, &hdr),
                    _ => pp9,
                };
                collect(
                    data,
                    hdr.body_start,
                    hdr.body_end,
                    hidden,
                    pp9,
                    out,
                    depth + 1,
                );
            }
            _ => {}
        }
        pos = next;
    }
}
