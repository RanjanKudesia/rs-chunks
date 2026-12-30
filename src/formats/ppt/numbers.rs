//! The numbers of numbered lists. PowerPoint 2000+ keeps them beside the text,
//! in the `___PPT9` extension: a `StyleTextProp9Atom` says which scheme and
//! start, and each character run of the `StyleTextPropAtom` says (`pp9rt`)
//! which of its entries its paragraph uses. Only the count is ours.

use std::collections::HashMap;

use super::records::{parse_header, REC_VER_CONTAINER};
use crate::formats::odraw::MAX_RECORD_DEPTH;
use crate::formats::pptx::autonum::Counter;

pub(super) const RT_STYLE_TEXT_PROP: u16 = 0x0FA1;
const RT_STYLE_TEXT_PROP9: u16 = 0x0FAC;
const RT_OUTLINE_PROPS9: u16 = 0x0FAE;
const RT_OUTLINE_HEADER9: u16 = 0x0FAF;
const RT_CSTRING: u16 = 0x0FBA;
const RT_PROG_BINARY_TAG: u16 = 0x138A;
const RT_BINARY_TAG_DATA: u16 = 0x138B;

/// `TextAutoNumberSchemeEnum` 0..=15 by their DrawingML names; the schemes of
/// other scripts that follow are written as decimals, as in `.pptx`.
const SCHEMES: [&str; 16] = [
    "alphaLcPeriod",
    "alphaUcPeriod",
    "arabicParenR",
    "arabicPeriod",
    "romanLcParenBoth",
    "romanLcParenR",
    "romanLcPeriod",
    "romanUcPeriod",
    "alphaLcParenBoth",
    "alphaLcParenR",
    "alphaUcParenBoth",
    "alphaUcParenR",
    "arabicParenBoth",
    "arabicPlain",
    "romanUcParenBoth",
    "romanUcParenR",
];

/// For each `\r`-separated paragraph of a text: its number and indent level.
/// Empty when no paragraph of the text has a number.
pub(super) type Numbers = Vec<(Option<String>, u8)>;

/// Little-endian fields of a hostile atom.
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn u16(&mut self) -> Option<u16> {
        let (at, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(u16::from_le_bytes(*at))
    }

    fn u32(&mut self) -> Option<u32> {
        let (at, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(u32::from_le_bytes(*at))
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        self.0 = self.0.get(n..)?;
        Some(())
    }

    /// Skip each field whose mask bit is set.
    fn fields(&mut self, masks: u32, fields: &[(u32, usize)]) -> Option<()> {
        let n = fields
            .iter()
            .filter(|f| masks & f.0 != 0)
            .map(|f| f.1)
            .sum();
        self.skip(n)
    }
}

/// The scheme and start of each of the first 16 entries (all `pp9rt` can name).
// ponytail: a text with more than 16 kinds of numbering reads the first 16, as
// LibreOffice does.
fn entries(atom: &[u8]) -> Vec<Option<(u16, u16)>> {
    let mut b = Bytes(atom);
    let mut out = Vec::new();
    let mut entry = || -> Option<Option<(u16, u16)>> {
        // TextPFException9.
        let masks = b.u32()?;
        b.fields(masks, &[(0x0080_0000, 2)])?;
        let auto = masks & 0x0200_0000 != 0 && b.u16()? != 0;
        let mut scheme = (3, 1); // arabicPeriod from 1
        if masks & 0x0100_0000 != 0 {
            scheme = (b.u16()?, b.u16()?.max(1));
        }
        // TextCFException9, then TextSIException.
        let masks = b.u32()?;
        b.fields(masks, &[(0x0010_0000, 4)])?;
        let masks = b.u32()?;
        b.fields(masks, &[(1, 2), (2, 2), (4, 2), (0x40, 2), (0x20, 4)])?;
        if masks & 0x200 != 0 {
            let tags = b.u32()? as usize;
            b.skip(tags.saturating_mul(4))?;
        }
        Some(auto.then_some(scheme))
    };
    while out.len() < 16 {
        let Some(e) = entry() else { break };
        out.push(e);
    }
    out
}

/// A run of a `StyleTextPropAtom`: where it ends, and what it says.
type Runs<T> = Vec<(usize, T)>;
type StyleRuns = (Runs<(u8, Option<bool>)>, Runs<usize>);

/// Paragraph runs (indent level, bullet on or off where said) and the `pp9rt`
/// of the character runs, for a text of `len` UTF-16 units.
fn style_runs(atom: &[u8], len: usize) -> Option<StyleRuns> {
    let mut b = Bytes(atom);
    let total = len.saturating_add(1);
    let mut paragraphs = Vec::new();
    let mut end = 0usize;
    while end < total {
        end = end.saturating_add(b.u32()? as usize);
        let level = b.u16()?.min(8) as u8;
        let masks = b.u32()?;
        let mut bullet = None;
        if masks & 0xF != 0 {
            let flags = b.u16()?;
            bullet = (masks & 1 != 0).then_some(flags & 1 != 0);
        }
        b.fields(
            masks,
            &[
                (0x80, 2),
                (0x10, 2),
                (0x40, 2),
                (0x20, 4),
                (0x800, 2),
                (0x1000, 2),
                (0x2000, 2),
                (0x4000, 2),
                (0x100, 2),
                (0x400, 2),
                (0x8000, 2),
            ],
        )?;
        if masks & 0x0010_0000 != 0 {
            let stops = b.u16()? as usize;
            b.skip(stops * 4)?;
        }
        b.fields(masks, &[(0x1_0000, 2), (0x20_0000, 2)])?;
        if masks & 0xE_0000 != 0 {
            b.skip(2)?;
        }
        paragraphs.push((end, (level, bullet)));
    }
    let mut characters = Vec::new();
    let mut end = 0usize;
    while end < total {
        end = end.saturating_add(b.u32()? as usize);
        let masks = b.u32()?;
        let mut pp9rt = 0;
        if masks & 0x3EB7 != 0 {
            let style = b.u16()?;
            if masks & 0x3C00 != 0 {
                pp9rt = usize::from((style >> 10) & 0xF);
            }
        }
        b.fields(
            masks,
            &[
                (0x1_0000, 2),
                (0x20_0000, 2),
                (0x40_0000, 2),
                (0x80_0000, 2),
                (0x2_0000, 2),
                (0x4_0000, 4),
                (0x8_0000, 2),
                (0x10_0000, 4),
                (0x100_0000, 2),
                (0x200_0000, 2),
            ],
        )?;
        characters.push((end, pp9rt));
    }
    Some((paragraphs, characters))
}

/// The run that holds `at`; runs are asked for in rising order.
fn run_at<T: Copy>(runs: &mut &[(usize, T)], at: usize) -> Option<T> {
    while runs.len() > 1 && runs[0].0 <= at {
        *runs = &runs[1..];
    }
    runs.first().map(|r| r.1)
}

/// The numbers of one text body. `style` is its `StyleTextPropAtom`, `pp9` its
/// `StyleTextProp9Atom`. Empty paragraphs show no number and do not count.
pub(super) fn numbers(
    text: &str,
    style: Option<&[u8]>,
    pp9: Option<&[u8]>,
    txtype: Option<u32>,
) -> Numbers {
    // Titles are not numbered.
    let title = matches!(txtype, Some(0 | 6));
    let entries = pp9.filter(|_| !title).map(entries).unwrap_or_default();
    if entries.iter().all(Option::is_none) {
        return Vec::new();
    }
    let (paragraphs, characters) = match style {
        Some(atom) => match style_runs(atom, text.encode_utf16().count()) {
            Some(runs) => runs,
            None => return Vec::new(),
        },
        None => Default::default(),
    };
    let (mut paragraphs, mut characters) = (&paragraphs[..], &characters[..]);
    // Where the text does not say, a body placeholder has bullets.
    let body = matches!(txtype, Some(1 | 5 | 7 | 8));
    let mut counter = Counter::default();
    let mut at = 0;
    let mut any = false;
    let out = text
        .split('\r')
        .map(|para| {
            let (level, bullet) = run_at(&mut paragraphs, at).unwrap_or((0, None));
            let pp9rt = run_at(&mut characters, at).unwrap_or(0);
            at += para.encode_utf16().count() + 1;
            if para.chars().all(|c| c.is_whitespace() || c.is_control()) {
                return (None, level);
            }
            let auto = entries.get(pp9rt).copied().flatten();
            let auto = auto.filter(|_| bullet.unwrap_or(body)).map(|(s, start)| {
                let name = SCHEMES.get(usize::from(s)).copied().unwrap_or_default();
                (name.to_string(), u32::from(start))
            });
            let number = counter.next(level, auto).map(|(marker, _)| marker);
            any |= number.is_some();
            (number, level)
        })
        .collect();
    if any {
        out
    } else {
        Vec::new()
    }
}

/// The `___PPT9` data blobs among a container's descendants.
fn blobs<'a>(data: &'a [u8], start: usize, end: usize, out: &mut Vec<&'a [u8]>, depth: usize) {
    let mut pos = start;
    while let Some((h, next)) = parse_header(data, pos, end) {
        if next <= pos {
            break;
        }
        if h.rec_type == RT_PROG_BINARY_TAG {
            let name: Vec<u8> = "___PPT9".bytes().flat_map(|b| [b, 0]).collect();
            let mut ours = false;
            let mut at = h.body_start;
            while let Some((child, next)) = parse_header(data, at, h.body_end) {
                let body = &data[child.body_start..child.body_end];
                match child.rec_type {
                    RT_CSTRING => ours = body == name,
                    RT_BINARY_TAG_DATA if ours => out.push(body),
                    _ => {}
                }
                at = next;
            }
        } else if h.rec_ver == REC_VER_CONTAINER && depth < MAX_RECORD_DEPTH {
            blobs(data, h.body_start, h.body_end, out, depth + 1);
        }
        pos = next;
    }
}

/// The `StyleTextProp9Atom` in a shape's client data.
pub(super) fn shape_pp9(data: &[u8], start: usize, end: usize) -> Option<&[u8]> {
    let mut found = Vec::new();
    blobs(data, start, end, &mut found, 0);
    found.iter().find_map(|blob| {
        let mut pos = 0;
        while let Some((h, next)) = parse_header(blob, pos, blob.len()) {
            if h.rec_type == RT_STYLE_TEXT_PROP9 {
                return Some(&blob[h.body_start..h.body_end]);
            }
            pos = next;
        }
        None
    })
}

/// The `StyleTextProp9Atom`s of outline texts, kept in the document: by slide
/// id and the number of the `TextHeaderAtom` among the slide's.
pub(super) fn outline_pp9(data: &[u8], start: usize, end: usize) -> HashMap<(u32, u32), &[u8]> {
    let mut found = Vec::new();
    blobs(data, start, end, &mut found, 0);
    let mut out = HashMap::new();
    for blob in found {
        let mut pos = 0;
        while let Some((list, next)) = parse_header(blob, pos, blob.len()) {
            pos = next;
            if list.rec_type != RT_OUTLINE_PROPS9 {
                continue;
            }
            let mut key = None;
            let mut at = list.body_start;
            while let Some((h, next)) = parse_header(blob, at, list.body_end) {
                let body = &blob[h.body_start..h.body_end];
                match h.rec_type {
                    RT_OUTLINE_HEADER9 => {
                        key = Bytes(body).u32().map(|id| (id, u32::from(h.rec_instance)));
                    }
                    RT_STYLE_TEXT_PROP9 => {
                        if let Some(key) = key.take() {
                            out.insert(key, body);
                        }
                    }
                    _ => {}
                }
                at = next;
            }
        }
    }
    out
}
