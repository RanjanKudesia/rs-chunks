pub struct ReconstructedText {
    pub text: String,
    /// CP→byte-offset map built during piece-table reconstruction; retained for
    /// future character-position mapping (e.g. field/bookmark spans), not yet read.
    #[allow(dead_code)]
    pub cp_to_byte: Vec<usize>,
    /// CP of the first character of each Word paragraph in this story, in
    /// order, starting with the story's own first CP.
    ///
    /// A Word paragraph ends at `\r` **or** at a cell mark `\x07` — in the
    /// binary format a cell mark *is* a paragraph mark ([MS-DOC] 2.4.3). The
    /// PAPX FKPs are indexed in these units, so this is the array that turns a
    /// paragraph property record back into the paragraph it describes.
    pub paragraph_start_cps: Vec<u32>,
}

impl ReconstructedText {
    /// 0-based ordinal of the Word paragraph containing `cp`, or `None` when
    /// `cp` falls before this story.
    pub fn paragraph_of_cp(&self, cp: u32) -> Option<usize> {
        let idx = self.paragraph_start_cps.partition_point(|&s| s <= cp);
        idx.checked_sub(1)
    }
}

fn read_u16(data: &[u8], offset: usize) -> Result<u16, String> {
    data.get(offset..offset + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| format!("Piece table truncated at offset {offset}"))
}

fn read_u32(data: &[u8], offset: usize) -> Result<u32, String> {
    data.get(offset..offset + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| format!("Piece table truncated at offset {offset}"))
}

/// One byte of a compressed (`fCompressed = 1`) piece → its character.
///
/// **This is not a code page, and no code page selects it.** [MS-DOC] §2.4.1
/// step 6 and §2.9.73 define compressed pieces as 8-bit *Unicode* with a fixed
/// 24-value exception table; anything outside Latin-1 must be stored in a
/// 16-bit piece instead. Encoding is per PIECE, and `.doc` carries no
/// file-level text-encoding declaration at all.
///
/// Do NOT wire this to `FibBase.lid` (offset 6). [MS-DOC] §2.5.2 makes it the
/// producing application's *install* language and REQUIRES it to be falsified
/// to 0x0409 for East Asian, Spanish, German and French installs — it is a
/// deliberately lossy field. And, measured, all three Cyrillic-locale fixtures
/// (`poi_o_kurs`, `poi_ob_is`, `poi_rasp`, lid 0x0419) store 100% UTF-16
/// pieces and decode correctly today, so switching on lid would introduce
/// corruption where there is none. The SummaryInformation code page governs
/// property-set strings only.
///
/// One deliberate deviation: the spec table omits 0x80, 0x8E and 0x9E, which
/// map literally to C1 controls. Those bytes are illegal in a compressed piece
/// and occur zero times across the 27-fixture corpus; when a non-conformant
/// producer emits them, cp1252's EUR/Zcaron/zcaron is a better guess than an
/// invisible control character.
fn cp1252_to_char(byte: u8) -> char {
    match byte {
        0x00..=0x7F => byte as char,
        0x80 => '\u{20AC}',
        0x81 => '\u{0081}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8D => '\u{008D}',
        0x8E => '\u{017D}',
        0x8F => '\u{008F}',
        0x90 => '\u{0090}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9D => '\u{009D}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        0xA0..=0xFF => char::from_u32(byte as u32).unwrap_or('\u{FFFD}'),
    }
}

fn normalize_doc_char(ch: char) -> Option<char> {
    match ch {
        '\r' => Some('\r'),
        '\x07' => Some('\x07'),
        '\x0C' => Some('\x0C'),
        '\x0B' => Some('\n'),
        '\t' => Some('\t'),
        // Drop NUL and all non-text C0/DEL control characters. NUL in particular
        // is never document text — some `.doc` files (e.g. large ones padded to
        // size) have piece-table runs pointing at NUL padding, which must not
        // leak into the extracted text as an unsplittable binary blob.
        // U+FDEF is a noncharacter, kept for note marks (`notes`).
        '\x00'..='\x06' | '\x08' | '\x0E'..='\x1F' | '\x7F' | '\u{FDEF}' => None,
        other => Some(other),
    }
}

/// One text piece from the Plcpcd: a run of `cp_end - cp_start` characters
/// stored at byte offset `fc` in the WordDocument stream, 8-bit (cp1252)
/// when `compressed`, UTF-16LE otherwise. `cp_end` is already clamped to
/// `ccpText`. Semantics mirror `parse_piece_table` exactly.
#[derive(Debug, Clone)]
pub struct Piece {
    pub cp_start: u32,
    pub cp_end: u32,
    pub fc: usize,
    pub compressed: bool,
}

/// Parse the CLX/Plcpcd into the raw piece list without decoding text.
/// Used by the image extractor to map file offsets (FC) to character
/// positions (CP) and to count paragraph marks before an anchor CP.
pub fn parse_pieces(
    table_stream: &[u8],
    fc_clx: u32,
    lcb_clx: u32,
    ccp_text: i32,
) -> Result<Vec<Piece>, String> {
    parse_pieces_range(table_stream, fc_clx, lcb_clx, 0, ccp_text)
}

/// Pieces covering the half-open CP range `[cp_from, ccp_text)`.
pub fn parse_pieces_range(
    table_stream: &[u8],
    fc_clx: u32,
    lcb_clx: u32,
    cp_from: u32,
    ccp_text: i32,
) -> Result<Vec<Piece>, String> {
    let clx_start = fc_clx as usize;
    let clx_len = lcb_clx as usize;
    let clx_end = clx_start
        .checked_add(clx_len)
        .ok_or_else(|| "CLX overflow".to_string())?;
    let clx = table_stream
        .get(clx_start..clx_end)
        .ok_or_else(|| "CLX points outside table stream".to_string())?;

    let mut cursor = 0usize;
    let mut plcpcd: Option<&[u8]> = None;

    while cursor < clx.len() {
        let tag = clx[cursor];
        cursor += 1;
        match tag {
            0x01 => {
                let cb = read_u16(clx, cursor)? as usize;
                cursor = cursor
                    .checked_add(2 + cb)
                    .ok_or_else(|| "CLX grpprl overflow".to_string())?;
                if cursor > clx.len() {
                    return Err("CLX grpprl exceeds bounds".to_string());
                }
            }
            0x02 => {
                let cb = read_u32(clx, cursor)? as usize;
                cursor += 4;
                let end = cursor
                    .checked_add(cb)
                    .ok_or_else(|| "CLX Plcpcd overflow".to_string())?;
                let data = clx
                    .get(cursor..end)
                    .ok_or_else(|| "CLX Plcpcd exceeds bounds".to_string())?;
                plcpcd = Some(data);
                break;
            }
            _ => break,
        }
    }

    let plcpcd = match plcpcd {
        Some(p) => p,
        None => return Ok(Vec::new()),
    };

    if plcpcd.len() < 4 || (plcpcd.len() - 4) % 12 != 0 {
        return Err("Invalid Plcpcd size".to_string());
    }

    let n = (plcpcd.len() - 4) / 12;
    if n == 0 {
        return Ok(Vec::new());
    }

    let cp_count = n + 1;
    let cp_bytes = cp_count * 4;
    if cp_bytes > plcpcd.len() {
        return Err("Invalid Plcpcd CP array".to_string());
    }

    let mut cps = Vec::with_capacity(cp_count);
    for i in 0..cp_count {
        cps.push(read_u32(plcpcd, i * 4)?);
    }

    let pcd_start = cp_bytes;
    // `ccp_text` is the exclusive CP limit; `cp_from` the inclusive start. The
    // main text is [0, ccpText), and each later story is its own slice of the
    // same piece table — see [MS-DOC] 2.5.4. (#70)
    let cp_hi = ccp_text.max(0) as u32;
    let cp_lo = cp_from;
    let mut pieces = Vec::with_capacity(n);

    for i in 0..n {
        let piece_start = cps[i];
        let piece_end = cps[i + 1];
        if piece_end <= piece_start || piece_start >= cp_hi || piece_end <= cp_lo {
            continue;
        }

        // Clip the piece to the requested range, advancing `fc` by however many
        // characters we skipped at the front (1 byte each when compressed, 2
        // when UTF-16).
        let start_cp = piece_start.max(cp_lo);
        let end_cp = piece_end.min(cp_hi);
        if end_cp <= start_cp {
            continue;
        }
        let skipped = (start_cp - piece_start) as usize;
        let char_count = (end_cp - start_cp) as usize;

        let pcd_off = pcd_start + i * 8;
        // [MS-DOC] 2.9.74 FcCompressed: bits 0-29 hold fc, bit 30 is fCompressed,
        // bit 31 is r1 (reserved). Two things were wrong here.
        //
        // The mask cleared only bit 30, leaving a set reserved bit in the
        // offset. And for a compressed (single-byte, cp1252) piece, fc is
        // *twice* the real byte offset — the spec stores it in the same units
        // as an uncompressed piece — so it must be halved. Without that, every
        // piece was read from double its true position: on sample.doc the title,
        // author line, whole Abstract and the INTRODUCTION heading vanished, and
        // the text began and ended mid-word.
        let fc_raw = read_u32(plcpcd, pcd_off + 2)?;
        let compressed = (fc_raw & 0x4000_0000) != 0;
        let fc = (fc_raw & 0x3FFF_FFFF) as usize;
        let base = if compressed { fc / 2 } else { fc };
        let real_offset = base + skipped * if compressed { 1 } else { 2 };

        pieces.push(Piece {
            cp_start: start_cp,
            cp_end: start_cp + char_count as u32,
            fc: real_offset,
            compressed,
        });
    }

    Ok(pieces)
}

/// Reconstruct the text of a single story — the CP range `[cp_from, cp_to)`.
///
/// A `.doc`'s CP space runs main text, then footnotes, headers/footers,
/// annotations, endnotes and text boxes, each with its own length in the FIB.
/// Only the main text was ever read, so on sample.doc a footnote block, a
/// header and a text box holding a whole table were silently dropped. (#70)
pub fn reconstruct_story(
    word_doc: &[u8],
    table_stream: &[u8],
    fc_clx: u32,
    lcb_clx: u32,
    cp_from: u32,
    cp_to: u32,
) -> Option<String> {
    if cp_to <= cp_from {
        return None;
    }
    let pieces = parse_pieces_range(table_stream, fc_clx, lcb_clx, cp_from, cp_to as i32).ok()?;
    let text = reconstruct_from_pieces(word_doc, &pieces).text;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub fn parse_piece_table(
    word_doc: &[u8],
    table_stream: &[u8],
    fc_clx: u32,
    lcb_clx: u32,
    ccp_text: i32,
) -> Result<ReconstructedText, String> {
    let pieces = parse_pieces(table_stream, fc_clx, lcb_clx, ccp_text)?;
    Ok(reconstruct_from_pieces(word_doc, &pieces))
}

/// Document-wide ceiling on one reconstructed story.
///
/// A .doc story is prose; 64 MB of it is far beyond anything worth chunking and
/// well past the largest real fixture. The bound exists so a crafted piece table
/// cannot multiply a small file into an unbounded allocation.
const MAX_STORY_BYTES: usize = 64 * 1024 * 1024;

/// Decode a piece list into text plus the CP→byte map.
pub fn reconstruct_from_pieces(word_doc: &[u8], pieces: &[Piece]) -> ReconstructedText {
    reconstruct_without(word_doc, pieces, &[], &[])
}

/// As [`reconstruct_from_pieces`], without the characters stored in `deleted`
/// (sorted byte ranges). Paragraph and cell marks stay: the properties and the
/// table grid are counted by them.
pub(super) fn reconstruct_without(
    word_doc: &[u8],
    pieces: &[Piece],
    deleted: &[(u32, u32)],
    marks: &[(u32, String)],
) -> ReconstructedText {
    // Room for one byte a character, which all but a mangled table stays in.
    let chars: usize = pieces
        .iter()
        .map(|p| (p.cp_end - p.cp_start) as usize)
        .sum();
    let chars = chars.min(word_doc.len());
    let mut text = String::with_capacity(chars);
    let mut cp_to_byte = Vec::with_capacity(chars);
    // The story's first paragraph starts at its first CP. Every `\r` and every
    // cell mark `\x07` ends a Word paragraph, so the next CP starts one — CPs
    // are counted over *source* characters, including the ones
    // `normalize_doc_char` drops, because that is the space the PAPX FKPs index.
    let mut paragraph_start_cps: Vec<u32> =
        pieces.first().map(|p| vec![p.cp_start]).unwrap_or_default();
    let is_deleted = |fc: usize| {
        let i = deleted.partition_point(|&(from, _)| from as usize <= fc);
        i > 0 && fc < deleted[i - 1].1 as usize
    };
    let mut push_char =
        |ch: char, fc: usize, cp: u32, text: &mut String, cp_to_byte: &mut Vec<usize>| {
            if !matches!(ch, '\r' | '\x07' | '\x0C') && is_deleted(fc) {
                return;
            }
            // A note mark goes before the character that refers to the note.
            if let Ok(i) = marks.binary_search_by_key(&cp, |m| m.0) {
                text.push('\u{FDEF}');
                text.push_str(&marks[i].1);
                text.push('\u{FDEF}');
            }
            if let Some(ch) = normalize_doc_char(ch) {
                cp_to_byte.push(text.len());
                text.push(ch);
                if ch == '\r' || ch == '\x07' {
                    paragraph_start_cps.push(cp + 1);
                }
            }
        };

    for piece in pieces {
        // Each piece is clamped to the WordDocument stream, but nothing bounded
        // the SUM: the piece count is `(plcpcd.len() - 4) / 12`, and every piece
        // may legally re-map the whole stream. ~87k pieces over a 1 MB stream is
        // tens of GB of `String` — an OOM abort, which `catch_unwind` cannot
        // intercept. Keep the readable prefix, which is what the per-piece
        // clamps below already do on their own scale.
        if text.len() >= MAX_STORY_BYTES {
            break;
        }
        let char_count = (piece.cp_end - piece.cp_start) as usize;
        let real_offset = piece.fc;

        if piece.compressed {
            // Overflow here means a corrupt offset; skip the piece rather than
            // failing the whole document.
            let Some(end) = real_offset.checked_add(char_count) else {
                continue;
            };
            // A piece that runs past the end of the stream used to be dropped
            // whole. Take what is actually there instead: sample.doc's last
            // piece overran slightly and the text ended mid-word.
            let bytes = match word_doc.get(real_offset..end.min(word_doc.len())) {
                Some(b) => b,
                None => continue,
            };
            for (i, b) in bytes.iter().enumerate() {
                push_char(
                    cp1252_to_char(*b),
                    real_offset + i,
                    piece.cp_start + i as u32,
                    &mut text,
                    &mut cp_to_byte,
                );
            }
        } else {
            let Some(byte_count) = char_count.checked_mul(2) else {
                continue;
            };
            let Some(end) = real_offset.checked_add(byte_count) else {
                continue;
            };
            // Same clamp as the compressed branch — keep the readable prefix
            // rather than discarding the piece.
            let bytes = match word_doc.get(real_offset..end.min(word_doc.len())) {
                Some(b) => b,
                None => continue,
            };

            let mut units = Vec::with_capacity(bytes.len() / 2);
            let mut k = 0usize;
            while k + 1 < bytes.len() {
                units.push(u16::from_le_bytes([bytes[k], bytes[k + 1]]));
                k += 2;
            }

            for (i, decoded) in char::decode_utf16(units).enumerate() {
                let ch = decoded.unwrap_or('\u{FFFD}');
                let cp = piece.cp_start + i as u32;
                push_char(ch, real_offset + i * 2, cp, &mut text, &mut cp_to_byte);
            }
        }
    }

    ReconstructedText {
        text,
        cp_to_byte,
        paragraph_start_cps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tracked deleted text goes; the paragraph mark in it stays.
    #[test]
    fn deleted_ranges_are_left_out() {
        let pieces = [Piece {
            cp_start: 0,
            cp_end: 9,
            fc: 0,
            compressed: true,
        }];
        let text = reconstruct_without(b"abXX\rcdXe", &pieces, &[(2, 5), (7, 8)], &[]);
        assert_eq!(text.text, "ab\rcde");
    }
}
