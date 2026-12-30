//! The list tables of a `.doc` ([MS-DOC] 2.9.131 `PlfLst`, 2.9.132 `PlfLfo`),
//! read into the `Numbering` that `.docx` counts with: a list is an
//! abstract list, an `ilfo` (1-based place of an LFO) is a `numId`.

use crate::formats::docx::numbering::{Level, Num, Numbering};

/// The last `ilfo` that names a list; 2047 is the pre-97 kind and
/// 0xF801..=0xFFFF a removed one.
pub(super) const LAST_ILFO: u16 = 2046;

/// A broken table gives no numbers. `lst` and `lfo` are `(fc, lcb)`.
pub(super) fn parse(table: &[u8], lst: (u32, u32), lfo: (u32, u32)) -> Numbering {
    read(table, lst, lfo).unwrap_or_default()
}

fn take<'a>(data: &'a [u8], pos: &mut usize, n: usize) -> Option<&'a [u8]> {
    let out = data.get(*pos..pos.checked_add(n)?)?;
    *pos += n;
    Some(out)
}

fn u16_of(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

fn u32_of(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn read(table: &[u8], lst: (u32, u32), lfo: (u32, u32)) -> Option<Numbering> {
    let mut n = Numbering::default();
    let (at, len) = (lst.0 as usize, lst.1 as usize);
    let lstfs = table.get(at..)?.get(..len)?;
    let count = usize::from(u16_of(lstfs.get(..2)?));
    let lstfs = lstfs.get(2..2 + 28 * count)?;
    // The levels of all lists follow the PlfLst, outside its length.
    let mut pos = at + len;
    for lstf in lstfs.chunks_exact(28) {
        let levels = n.abstracts.entry(u32_of(lstf)).or_default();
        for ilvl in 0..if lstf[26] & 1 != 0 { 1 } else { 9 } {
            levels.insert(ilvl, level(table, &mut pos, ilvl)?);
        }
    }

    let data = table.get(lfo.0 as usize..)?.get(..lfo.1 as usize)?;
    let count = u32_of(data.get(..4)?) as usize;
    let lfos = data.get(4..count.checked_mul(16)?.checked_add(4)?)?;
    let mut pos = 4 + lfos.len();
    for (id, lfo) in (1..=LAST_ILFO).zip(lfos.chunks_exact(16)) {
        let num = n.nums.entry(id.into()).or_insert_with(Num::default);
        num.abstract_id = u32_of(lfo);
        take(data, &mut pos, 4)?;
        for _ in 0..lfo[12] {
            let head = take(data, &mut pos, 8)?;
            let flags = u32_of(&head[4..]);
            let ilvl = (flags & 0xF) as u8;
            let mut start = u32_of(head);
            // fFormatting: a whole level, with its own start.
            if flags & 0x20 != 0 {
                let level = level(data, &mut pos, ilvl.min(8))?;
                start = level.start;
                num.levels.insert(ilvl, level);
            }
            // fStartAt
            if flags & 0x10 != 0 {
                num.starts.insert(ilvl, start);
            }
        }
    }
    Some(n)
}

/// One `LVL`: `LVLF`, the two grpprls, then the number's template.
fn level(data: &[u8], pos: &mut usize, ilvl: u8) -> Option<Level> {
    let f = take(data, pos, 28)?;
    take(data, pos, usize::from(f[24]) + usize::from(f[25]))?;
    let cch = usize::from(u16_of(take(data, pos, 2)?));
    let chars = take(data, pos, 2 * cch)?;
    let fmt = match f[4] {
        1 => "upperRoman",
        2 => "lowerRoman",
        3 => "upperLetter",
        4 => "lowerLetter",
        22 => "decimalZero",
        23 => "bullet",
        255 => "none",
        _ => "decimal",
    };
    // `rgbxchNums` lists the 1-based places that stand for a level's number.
    let mut units = Vec::new();
    for (i, c) in chars.chunks_exact(2).map(u16_of).enumerate().take(256) {
        match c {
            0..=8 if f[6..15].iter().any(|&at| usize::from(at) == i + 1) => {
                units.extend("%".encode_utf16());
                units.push(u16::from(b'1') + c);
            }
            // No line break in a number, nor the marks chunking puts around it.
            0..=0x1F | 0xFDEE | 0xFDEF => units.push(u16::from(b' ')),
            c => units.push(c),
        }
    }
    let mut text = String::from_utf16_lossy(&units);
    if text.len() > 255 {
        text = match fmt {
            "bullet" => String::new(),
            _ => format!("%{}.", ilvl + 1),
        };
    }
    Some(Level {
        fmt: fmt.to_string(),
        text,
        // iStartAt is signed; a list cannot start below zero.
        start: i32::try_from(u32_of(f)).map_or(0, |v| v as u32),
        legal: f[5] & 0x04 != 0,
        restart: (f[5] & 0x08 != 0).then_some(f[26]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::docx::numbering::Counters;

    /// `LVL` with the template `text`, whose chars below 9 are placeholders.
    fn lvl(start: u32, nfc: u8, flags: u8, lim: u8, text: &str) -> Vec<u8> {
        let mut out = start.to_le_bytes().to_vec();
        out.extend([nfc, flags]);
        let mut nums = text
            .chars()
            .enumerate()
            .filter(|(_, c)| (*c as u32) < 9)
            .map(|(i, _)| i as u8 + 1);
        out.extend((0..9).map(|_| nums.next().unwrap_or(0)));
        out.resize(26, 0);
        out.extend([lim, 0]);
        out.extend((text.encode_utf16().count() as u16).to_le_bytes());
        out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        out
    }

    /// One nine-level list and three `LFO`s on it: plain, plain, and one that
    /// restarts the first level at 5. The `(fc, lcb)` of both tables.
    fn tables() -> (Vec<u8>, (u32, u32), (u32, u32)) {
        let mut t = 1u16.to_le_bytes().to_vec();
        t.extend(7u32.to_le_bytes());
        t.resize(2 + 28, 0);
        let lst = (0, t.len() as u32);
        t.extend(lvl(1, 1, 0, 0, "\0."));
        // Legal: the roman level above shows as a digit.
        t.extend(lvl(1, 22, 0x04, 0, "\0.\u{1}"));
        // Never restarts.
        t.extend(lvl(1, 4, 0x08, 0, "\u{2})"));
        for _ in 3..9 {
            t.extend(lvl(1, 23, 0, 0, "\u{f0b7}"));
        }
        let fc = t.len();
        t.extend(3u32.to_le_bytes());
        for overrides in [0u8, 0, 1] {
            t.extend(7u32.to_le_bytes());
            t.resize(t.len() + 8, 0);
            t.extend([overrides, 0, 0, 0]);
        }
        t.extend([0; 12]);
        t.extend(5u32.to_le_bytes());
        t.extend(0x10u32.to_le_bytes()); // fStartAt, level 0
        let lfo = (fc as u32, (t.len() - fc) as u32);
        (t, lst, lfo)
    }

    #[test]
    fn shared_lists_overrides_legal_and_no_restart() {
        let (t, lst, lfo) = tables();
        let n = parse(&t, lst, lfo);
        let mut c = Counters::default();
        let got: Vec<String> = [
            (1, 0),
            (1, 1),
            (1, 2),
            (2, 0),
            (2, 1),
            (2, 2),
            (3, 0),
            (1, 0),
        ]
        .iter()
        .map(|&(id, l)| c.advance(&n, id, l).unwrap().0)
        .collect();
        assert_eq!(got, ["I.", "1.01", "a)", "II.", "2.01", "b)", "V.", "VI."]);
    }

    #[test]
    fn a_broken_table_gives_no_numbers() {
        let (t, lst, lfo) = tables();
        for end in 0..t.len() {
            assert!(parse(&t[..end], lst, lfo).nums.is_empty(), "cut at {end}");
        }
        for lcb in 0..lfo.1 {
            assert!(parse(&t, lst, (lfo.0, lcb)).nums.is_empty(), "lcb {lcb}");
        }
        // Huge counts, offsets and lengths are refused before any allocation.
        for (at, len) in [(0, 2), (lfo.0 as usize, 4)] {
            let mut t = t.clone();
            t[at..at + len].fill(0xFF);
            assert!(parse(&t, lst, lfo).nums.is_empty());
        }
        let max = (u32::MAX, u32::MAX);
        assert!(parse(&t, max, lfo).nums.is_empty());
        assert!(parse(&t, lst, max).nums.is_empty());
        // Any byte changed: no panic, and no number over the limit later.
        for i in 0..t.len() {
            let mut t = t.clone();
            t[i] ^= 0xFF;
            let n = parse(&t, lst, lfo);
            let mut c = Counters::default();
            for id in 0..5 {
                for l in 0..10 {
                    c.advance(&n, id, l);
                }
            }
        }
    }
}
