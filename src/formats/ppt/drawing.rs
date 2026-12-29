//! The text of one drawing (a slide's or a notes page's container), and which
//! of it sits in a hidden shape.

use super::records::{
    parse_header, RecordHeader, REC_VER_CONTAINER, RT_TEXT_BYTES_ATOM, RT_TEXT_CHARS_ATOM,
};
use super::text_extractor::{decode_ansi, decode_utf16le};
use crate::formats::odraw::{MAX_RECORD_DEPTH, RT_OPT, RT_TERTIARY_OPT};

const RT_SPGR_CONTAINER: u16 = 0xF003;
const RT_SP_CONTAINER: u16 = 0xF004;
const RT_OUTLINE_TEXT_REF_ATOM: u16 = 0x0F9E;

#[derive(Default)]
pub(super) struct Drawing {
    /// Each text atom, and whether its shape is hidden.
    pub texts: Vec<(String, bool)>,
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

/// Recursively gather the text within a subtree. Depth-capped: container
/// nesting costs 8 bytes a level, so an uncapped descent is a stack overflow
/// from a small file.
pub(super) fn collect(
    data: &[u8],
    start: usize,
    end: usize,
    hidden: bool,
    out: &mut Drawing,
    depth: usize,
) {
    let mut pos = start;
    while let Some((hdr, next)) = parse_header(data, pos, end) {
        if next <= pos {
            break;
        }
        let body = &data[hdr.body_start..hdr.body_end];
        match hdr.rec_type {
            RT_TEXT_CHARS_ATOM => out.texts.push((decode_utf16le(body), hidden)),
            RT_TEXT_BYTES_ATOM => out.texts.push((decode_ansi(body), hidden)),
            RT_OUTLINE_TEXT_REF_ATOM if hidden => {
                if let Some(at) = body.first_chunk() {
                    out.hidden_refs.push(u32::from_le_bytes(*at));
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
                collect(data, hdr.body_start, hdr.body_end, hidden, out, depth + 1);
            }
            _ => {}
        }
        pos = next;
    }
}
