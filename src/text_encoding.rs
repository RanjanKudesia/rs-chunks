//! Turning a plain-text file's bytes into a `String`, correctly.
//!
//! The txt reader used to do this:
//!
//! ```ignore
//! std::str::from_utf8(bytes).map(str::to_string)
//!     .unwrap_or_else(|_| String::from_utf8_lossy(bytes).to_string())
//! ```
//!
//! which is wrong for two very ordinary files and silent about both:
//!
//! * **UTF-16** — what Windows Notepad writes when you pick "Unicode". Every
//!   ASCII character is a byte plus a NUL, so the lossy path yields interleaved
//!   replacement characters and the caller gets garbage with no error.
//! * **cp1252 / Latin-1** — every non-ASCII byte becomes U+FFFD, so smart
//!   quotes, em dashes, é and £ are all destroyed.
//!
//! A byte-order mark is also text as far as `from_utf8` is concerned, so a
//! UTF-8 BOM leaked into the first chunk (and into the first heading, where it
//! broke heading detection).
//!
//! Detection order: BOM, then a UTF-16 sniff, then valid or mostly valid UTF-8,
//! then EBCDIC, then a statistical guess among the 8-bit encodings.
//! cp1252 is the usual guess rather than Latin-1 because it is what "ANSI" means
//! in practice on the files this library actually sees, and it agrees with
//! Latin-1 everywhere except 0x80–0x9F — where Latin-1 has unused control codes
//! and cp1252 has the punctuation people actually type.

use std::io::Read;

use encoding_rs::{CoderResult, Decoder, Encoding, UTF_16BE, UTF_16LE, UTF_8};

/// How many leading bytes the UTF-16 sniff looks at.
pub(crate) const SNIFF_BYTES: usize = 4096;
/// Fraction of NULs in one parity class needed to call a file UTF-16.
const NUL_RATIO: f32 = 0.20;

/// The encoding a byte slice was decoded as. Recorded so callers can report it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Utf32Le,
    Utf32Be,
    Cp037,
    Cp500,
    /// What the statistical detector concluded for an 8-bit document. This
    /// replaced a fixed `Windows1252` variant: the fallback is no longer a
    /// single hardcoded encoding, so naming one in the type would be a lie.
    Detected(&'static encoding_rs::Encoding),
}

impl DetectedEncoding {
    // No current caller; kept so the canonical label of each detection result
    // lives next to the detector.
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            DetectedEncoding::Utf8 => "utf-8",
            DetectedEncoding::Utf8Bom => "utf-8-bom",
            DetectedEncoding::Utf16Le => "utf-16le",
            DetectedEncoding::Utf16Be => "utf-16be",
            DetectedEncoding::Utf32Le => "utf-32le",
            DetectedEncoding::Utf32Be => "utf-32be",
            DetectedEncoding::Cp037 => "cp037",
            DetectedEncoding::Cp500 => "cp500",
            DetectedEncoding::Detected(enc) => enc.name(),
        }
    }
}

/// IBM code page 037 (US EBCDIC): byte -> Latin-1 code point, as Python's
/// `cp037` codec maps it.
#[rustfmt::skip]
const CP037: [u8; 256] = [
    0x00, 0x01, 0x02, 0x03, 0x9C, 0x09, 0x86, 0x7F, 0x97, 0x8D, 0x8E, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
    0x10, 0x11, 0x12, 0x13, 0x9D, 0x85, 0x08, 0x87, 0x18, 0x19, 0x92, 0x8F, 0x1C, 0x1D, 0x1E, 0x1F,
    0x80, 0x81, 0x82, 0x83, 0x84, 0x0A, 0x17, 0x1B, 0x88, 0x89, 0x8A, 0x8B, 0x8C, 0x05, 0x06, 0x07,
    0x90, 0x91, 0x16, 0x93, 0x94, 0x95, 0x96, 0x04, 0x98, 0x99, 0x9A, 0x9B, 0x14, 0x15, 0x9E, 0x1A,
    0x20, 0xA0, 0xE2, 0xE4, 0xE0, 0xE1, 0xE3, 0xE5, 0xE7, 0xF1, 0xA2, 0x2E, 0x3C, 0x28, 0x2B, 0x7C,
    0x26, 0xE9, 0xEA, 0xEB, 0xE8, 0xED, 0xEE, 0xEF, 0xEC, 0xDF, 0x21, 0x24, 0x2A, 0x29, 0x3B, 0xAC,
    0x2D, 0x2F, 0xC2, 0xC4, 0xC0, 0xC1, 0xC3, 0xC5, 0xC7, 0xD1, 0xA6, 0x2C, 0x25, 0x5F, 0x3E, 0x3F,
    0xF8, 0xC9, 0xCA, 0xCB, 0xC8, 0xCD, 0xCE, 0xCF, 0xCC, 0x60, 0x3A, 0x23, 0x40, 0x27, 0x3D, 0x22,
    0xD8, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0xAB, 0xBB, 0xF0, 0xFD, 0xFE, 0xB1,
    0xB0, 0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x6F, 0x70, 0x71, 0x72, 0xAA, 0xBA, 0xE6, 0xB8, 0xC6, 0xA4,
    0xB5, 0x7E, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0xA1, 0xBF, 0xD0, 0xDD, 0xDE, 0xAE,
    0x5E, 0xA3, 0xA5, 0xB7, 0xA9, 0xA7, 0xB6, 0xBC, 0xBD, 0xBE, 0x5B, 0x5D, 0xAF, 0xA8, 0xB4, 0xD7,
    0x7B, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0xAD, 0xF4, 0xF6, 0xF2, 0xF3, 0xF5,
    0x7D, 0x4A, 0x4B, 0x4C, 0x4D, 0x4E, 0x4F, 0x50, 0x51, 0x52, 0xB9, 0xFB, 0xFC, 0xF9, 0xFA, 0xFF,
    0x5C, 0xF7, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0xB2, 0xD4, 0xD6, 0xD2, 0xD3, 0xD5,
    0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0xB3, 0xDB, 0xDC, 0xD9, 0xDA, 0x9F,
];

/// One byte of EBCDIC. cp500 (international) is cp037 with the punctuation in
/// seven places moved.
fn ebcdic_byte(byte: u8, cp500: bool) -> u8 {
    match byte {
        0x4A if cp500 => 0x5B,
        0x4F if cp500 => 0x21,
        0x5A if cp500 => 0x5D,
        0x5F if cp500 => 0x5E,
        0xB0 if cp500 => 0xA2,
        0xBA if cp500 => 0xAC,
        0xBB if cp500 => 0x7C,
        _ => CP037[byte as usize],
    }
}

/// Decode cp037, or cp500, keeping the line ends as they are except that NEL
/// (byte 0x15) becomes a line feed, as byte 0x25 already is.
pub(crate) fn decode_ebcdic(bytes: &[u8], cp500: bool) -> String {
    bytes
        .iter()
        .map(|&b| match ebcdic_byte(b, cp500) {
            0x85 => '\n',
            c => char::from(c),
        })
        .collect()
}

/// Whether bytes that are not UTF-8 read as EBCDIC text, and if so which code
/// page (`true`: cp500). Deliberately strict: EBCDIC's space (0x40) is the most
/// common byte, ASCII's (0x20) is all but absent, most other bytes are EBCDIC
/// letters and hardly any are ASCII ones.
fn sniff_ebcdic(bytes: &[u8]) -> Option<bool> {
    let window = &bytes[..bytes.len().min(SNIFF_BYTES)];
    if window.len() < 32 {
        return None;
    }
    let mut count = [0usize; 256];
    for &b in window {
        count[b as usize] += 1;
    }
    let sum = |ranges: &[(u8, u8)]| -> usize {
        ranges
            .iter()
            .map(|&(a, z)| count[a as usize..=z as usize].iter().sum::<usize>())
            .sum()
    };
    let spaces = count[0x40];
    let letters = sum(&[
        (0x81, 0x89),
        (0x91, 0x99),
        (0xA2, 0xA9),
        (0xC1, 0xC9),
        (0xD1, 0xD9),
        (0xE2, 0xE9),
    ]);
    // ASCII letters whose bytes are not everyday EBCDIC punctuation.
    let ascii = sum(&[(0x41, 0x49), (0x62, 0x6A), (0x70, 0x78)]);
    let looks = spaces * 20 >= window.len()
        && count.iter().all(|&n| n <= spaces)
        && count[0x20] * 100 <= window.len()
        && letters * 10 >= window.len()
        && letters * 2 >= window.len() - spaces
        && ascii * 50 <= window.len();
    // The two pages agree on every letter and digit. `!` is 0x5A in cp037 and
    // 0x4F in cp500, whose brackets are 0x4A and 0x5A (cp037: 0xBA and 0xBB).
    looks.then(|| count[0x5A] + count[0xBA] <= count[0x4A] + count[0x4F])
}

/// Decode plain-text bytes, detecting the encoding and stripping any BOM.
pub fn decode_text(bytes: &[u8]) -> (String, DetectedEncoding) {
    let (text, encoding) = decode_raw(bytes);
    (normalize_newlines(text), encoding)
}

/// An XML part's encoding: its byte-order mark, UTF-16 by its first `<`, else
/// what its declaration names, else UTF-8.
fn xml_encoding(head: &[u8]) -> &'static Encoding {
    if let Some((encoding, _)) = Encoding::for_bom(head) {
        return encoding;
    }
    match head {
        [b'<', 0, ..] => return UTF_16LE,
        [0, b'<', ..] => return UTF_16BE,
        _ => {}
    }
    let declared = || {
        let declaration = head.strip_prefix(b"<?xml")?;
        let declaration = &declaration[..memchr::memmem::find(declaration, b"?>")?];
        let at = memchr::memmem::find(declaration, b"encoding")? + "encoding".len();
        let value = declaration[at..].trim_ascii_start().strip_prefix(b"=")?;
        let (quote, value) = value.trim_ascii_start().split_first()?;
        Encoding::for_label_no_replacement(value.split(|c| c == quote).next()?)
    };
    // A declaration read byte by byte is not in UTF-16, whatever it says.
    declared()
        .filter(|&e| e != UTF_16LE && e != UTF_16BE)
        .unwrap_or(UTF_8)
}

/// Whether a part's first bytes can be XML at all.
pub(crate) fn starts_as_xml(head: &[u8]) -> bool {
    let head = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
    head.trim_ascii_start().first() == Some(&b'<')
}

/// Whether the part is a whole XML document: it has a root, and the root ends.
pub(crate) fn root_closes(xml: &[u8]) -> bool {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_reader(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Empty(_)) => return true,
            Ok(Event::Start(root)) => {
                let end = [b"</", root.name().as_ref()].concat();
                return memchr::memmem::rfind(xml, &end).is_some();
            }
            Ok(Event::Eof) | Err(_) => return false,
            _ => {}
        }
    }
}

/// Read an XML part as text; what its encoding cannot say becomes U+FFFD.
pub(crate) fn read_xml(mut part: impl Read) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    part.read_to_end(&mut bytes)?;
    Ok(decode_xml(bytes))
}

pub(crate) fn decode_xml(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(text) if xml_encoding(text.as_bytes()) == UTF_8 => text,
        Ok(text) => xml_encoding(text.as_bytes())
            .decode(text.as_bytes())
            .0
            .into_owned(),
        Err(e) => xml_encoding(e.as_bytes())
            .decode(e.as_bytes())
            .0
            .into_owned(),
    }
}

/// [`decode_xml`] for a part read as a stream: its bytes as UTF-8.
pub(crate) struct Utf8Xml<R> {
    part: R,
    decoder: Option<Decoder>,
    held: Box<[u8; 8192]>,
    from: usize,
    to: usize,
    end: bool,
}

impl<R: Read> Utf8Xml<R> {
    pub(crate) fn new(part: R) -> std::io::Result<Self> {
        let mut xml = Utf8Xml {
            part,
            decoder: None,
            held: Box::new([0; 8192]),
            from: 0,
            to: 0,
            end: false,
        };
        // Enough for the declaration.
        while !xml.end && xml.to < 256 {
            let n = xml.part.read(&mut xml.held[xml.to..])?;
            (xml.to, xml.end) = (xml.to + n, n == 0);
        }
        xml.decoder = Some(xml_encoding(&xml.held[..xml.to]).new_decoder_with_bom_removal());
        Ok(xml)
    }
}

impl<R: Read> Read for Utf8Xml<R> {
    /// `out` holds at least four bytes (a `BufReader`'s does).
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.from == self.to && !self.end {
                (self.from, self.to) = (0, self.part.read(&mut self.held[..])?);
                self.end = self.to == 0;
            }
            let Some(decoder) = self.decoder.as_mut() else {
                return Ok(0);
            };
            let held = &self.held[self.from..self.to];
            let (result, read, written, _) = decoder.decode_to_utf8(held, out, self.end);
            self.from += read;
            // A decoder that has taken the last bytes may not be used again.
            if self.end && result == CoderResult::InputEmpty {
                self.decoder = None;
            }
            if written > 0 || self.decoder.is_none() {
                return Ok(written);
            }
        }
    }
}

/// Turn every line terminator into `\n`.
///
/// A document's paragraph break is two line terminators, and every block
/// splitter in the engine looks for the literal `"\n\n"`. A Windows file's
/// break is `"\r\n\r\n"`, which contains no `"\n\n"` — so a CRLF document
/// used to come back as a single unsplit chunk with no heading, no section and
/// no size bound, on every mode. A classic Mac file, terminated
/// with bare `\r`, had no line breaks at all as far as `str::lines` was
/// concerned, and the raw CR reached chunk content.
///
/// Normalising once here is the fix rather than teaching seven `split("\n\n")`
/// sites about `\r`: any splitter added later inherits it.
pub fn normalize_newlines(text: String) -> String {
    if !text.contains('\r') {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            // CRLF is one terminator, not two.
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Decode plain-text bytes without touching line endings.
fn decode_raw(bytes: &[u8]) -> (String, DetectedEncoding) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return (lossy_utf8(rest), DetectedEncoding::Utf8Bom);
    }
    // Before UTF-16: the little-endian mark of UTF-32 starts with UTF-16's.
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE, 0, 0]) {
        return (utf32(rest, u32::from_le_bytes), DetectedEncoding::Utf32Le);
    }
    if let Some(rest) = bytes.strip_prefix(&[0, 0, 0xFE, 0xFF]) {
        return (utf32(rest, u32::from_be_bytes), DetectedEncoding::Utf32Be);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return (
            UTF_16LE.decode(rest).0.into_owned(),
            DetectedEncoding::Utf16Le,
        );
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return (
            UTF_16BE.decode(rest).0.into_owned(),
            DetectedEncoding::Utf16Be,
        );
    }
    // The UTF-16 sniff has to come BEFORE the UTF-8 check, not after: ASCII
    // encoded as UTF-16LE is "T\0h\0e\0", and NUL is a perfectly valid UTF-8
    // codepoint, so from_utf8 accepts it and hands back the NUL-interleaved
    // garbage rather than failing.
    if let Some(enc) = sniff_utf16(bytes) {
        let decoded = match enc {
            DetectedEncoding::Utf16Be => UTF_16BE.decode(bytes).0.into_owned(),
            _ => UTF_16LE.decode(bytes).0.into_owned(),
        };
        return (decoded, enc);
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return (text.to_string(), DetectedEncoding::Utf8);
    }
    // A damaged byte or two does not make a UTF-8 file 8-bit text: replace
    // them and keep the rest.
    if mostly_utf8(bytes) {
        return (lossy_utf8(bytes), DetectedEncoding::Utf8);
    }
    if let Some(cp500) = sniff_ebcdic(bytes) {
        let enc = if cp500 {
            DetectedEncoding::Cp500
        } else {
            DetectedEncoding::Cp037
        };
        return (decode_ebcdic(bytes, cp500), enc);
    }
    // Not UTF-8 and not UTF-16: an 8-bit encoding, and which one has to be
    // guessed from the byte statistics.
    //
    // This used to be a blanket cp1252 decode, justified as "it may be the wrong
    // character for a cp1251 or Big5 file, but it is never a destroyed one".
    // That reasoning is what made the defect invisible: cp1252 maps 251 of 256
    // bytes to *some* character, so a mis-decode produces mojibake rather than
    // U+FFFD — and `tests/html_encoding.rs` asserted the absence of U+FFFD,
    // which a cp1252 fallback can essentially never produce. The test passed
    // while `tika_big-preamble.html` came back with 0 Cyrillic characters and
    // 927 mojibake runs, and `tika_noisy-meta-encoding-arabic.html` with 0
    // Arabic.
    //
    // `allow_utf8` is false because the UTF-8 branch above already returned for
    // anything that decodes as UTF-8; telling the detector otherwise would let
    // it re-propose an encoding we have ruled out.
    // `Iso2022JpDetection::Allow`: chardetng's docs tell *browsers* to deny this,
    // because a page that can run scripts plus a stateful escape-based encoding
    // is an XSS surface. Nothing here executes anything — this is a document
    // extractor, and `.eml`/`.mbox` carry genuine ISO-2022-JP Japanese mail — so
    // the email-client guidance applies, not the browser guidance.
    //
    // `Utf8Detection::Deny`: the UTF-8 branch above already returned for anything
    // that decodes as UTF-8, so allowing it here would let the detector
    // re-propose an encoding this function has ruled out.
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    detector.feed(bytes, true);
    let enc = detector.guess(None, chardetng::Utf8Detection::Deny);
    (
        enc.decode(bytes).0.into_owned(),
        DetectedEncoding::Detected(enc),
    )
}

/// Whether the file holds multi-byte UTF-8 sequences, over twice as many as it
/// has bytes that are not UTF-8. In 8-bit text such a pair of bytes is chance,
/// and stray high bytes far outnumber it.
fn mostly_utf8(bytes: &[u8]) -> bool {
    let (mut good, mut bad) = (0usize, 0usize);
    for chunk in bytes.utf8_chunks() {
        // A sequence's first byte is 11xxxxxx.
        good += chunk.valid().bytes().filter(|b| *b >= 0xC0).count();
        bad += chunk.invalid().len();
    }
    good > 2 * bad
}

/// UTF-32 after its mark; what is no character, and a cut-off end, become U+FFFD.
fn utf32(bytes: &[u8], unit: fn([u8; 4]) -> u32) -> String {
    bytes
        .chunks(4)
        .map(|c| {
            c.try_into()
                .ok()
                .and_then(|c| char::from_u32(unit(c)))
                .unwrap_or('\u{fffd}')
        })
        .collect()
}

fn lossy_utf8(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Detect BOM-less UTF-16 from the NUL pattern.
///
/// Text that is mostly ASCII encodes as alternating value/NUL pairs, so the
/// NULs cluster in one parity class: odd offsets for little-endian, even for
/// big-endian. Requiring the *other* class to be nearly NUL-free is what keeps
/// a binary blob from being mistaken for UTF-16.
/// Whether BOM-less bytes look like UTF-16. Exposed so `html::decode_html` can
/// apply the same ordering rule `decode_raw` documents above.
/// Normalise document bytes to UTF-8 bytes, stripping any BOM.
///
/// For formats parsed straight from bytes — `serde_json` consumes bytes, and
/// RFC 8259 §8.1 makes UTF-8 the JSON encoding — where decoding to a `String`
/// and normalising newlines would corrupt the very thing being parsed: a `\r\n`
/// inside a JSON string literal is data, not a line ending.
///
/// A BOM is not part of the JSON text, but `serde_json` sees it as a stray
/// codepoint and rejects the file as *"expected value at line 1 column 1"* —
/// so a Windows-exported `.json` failed with an error naming neither the cause
/// nor the remedy.
///
/// Borrows when the input is already BOM-less valid UTF-8, so the overwhelmingly
/// common path allocates nothing.
pub(crate) fn to_utf8_bytes(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let bom = bytes.starts_with(&[0xEF, 0xBB, 0xBF])
        || bytes.starts_with(&[0xFF, 0xFE])
        || bytes.starts_with(&[0xFE, 0xFF])
        || bytes.starts_with(&[0, 0, 0xFE, 0xFF]);
    if !bom && !sniffs_utf16(bytes) && std::str::from_utf8(bytes).is_ok() {
        return std::borrow::Cow::Borrowed(bytes);
    }
    std::borrow::Cow::Owned(decode_raw(bytes).0.into_bytes())
}

pub(crate) fn sniffs_utf16(bytes: &[u8]) -> bool {
    sniff_utf16(bytes).is_some()
}

fn sniff_utf16(bytes: &[u8]) -> Option<DetectedEncoding> {
    let window = &bytes[..bytes.len().min(SNIFF_BYTES)];
    if window.len() < 4 {
        return None;
    }
    let (mut even_nuls, mut odd_nuls) = (0usize, 0usize);
    for (i, b) in window.iter().enumerate() {
        if *b == 0 {
            if i % 2 == 0 {
                even_nuls += 1;
            } else {
                odd_nuls += 1;
            }
        }
    }
    let half = (window.len() / 2) as f32;
    if half == 0.0 {
        return None;
    }
    let (even_ratio, odd_ratio) = (even_nuls as f32 / half, odd_nuls as f32 / half);
    if odd_ratio >= NUL_RATIO && even_ratio < NUL_RATIO / 4.0 {
        return Some(DetectedEncoding::Utf16Le);
    }
    if even_ratio >= NUL_RATIO && odd_ratio < NUL_RATIO / 4.0 {
        return Some(DetectedEncoding::Utf16Be);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16le(s: &str, bom: bool) -> Vec<u8> {
        let mut out = if bom { vec![0xFF, 0xFE] } else { Vec::new() };
        for u in s.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    fn utf16be(s: &str, bom: bool) -> Vec<u8> {
        let mut out = if bom { vec![0xFE, 0xFF] } else { Vec::new() };
        for u in s.encode_utf16() {
            out.extend_from_slice(&u.to_be_bytes());
        }
        out
    }

    const SAMPLE: &str = "The quick brown fox jumps over the lazy dog. Sentence two here.";

    #[test]
    fn plain_utf8_is_unchanged() {
        let (text, enc) = decode_text("héllo — wörld".as_bytes());
        assert_eq!(text, "héllo — wörld");
        assert_eq!(enc, DetectedEncoding::Utf8);
    }

    #[test]
    fn utf8_bom_is_stripped_not_leaked_into_the_text() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"# Heading");
        let (text, enc) = decode_text(&bytes);
        assert_eq!(text, "# Heading");
        assert!(!text.starts_with('\u{feff}'));
        assert_eq!(enc, DetectedEncoding::Utf8Bom);
    }

    #[test]
    fn utf16_with_bom_decodes_both_endiannesses() {
        assert_eq!(decode_text(&utf16le(SAMPLE, true)).0, SAMPLE);
        assert_eq!(decode_text(&utf16be(SAMPLE, true)).0, SAMPLE);
    }

    #[test]
    fn utf16_without_bom_is_sniffed_from_the_nul_pattern() {
        let (le, le_enc) = decode_text(&utf16le(SAMPLE, false));
        assert_eq!(le, SAMPLE);
        assert_eq!(le_enc, DetectedEncoding::Utf16Le);
        let (be, be_enc) = decode_text(&utf16be(SAMPLE, false));
        assert_eq!(be, SAMPLE);
        assert_eq!(be_enc, DetectedEncoding::Utf16Be);
    }

    #[test]
    fn cp1252_punctuation_survives_instead_of_becoming_replacement_chars() {
        // 0x93/0x94 smart quotes, 0x97 em dash, 0xE9 e-acute, 0xA3 pound.
        let bytes = [
            b'S', b'a', b'y', b' ', 0x93, b'h', b'i', 0x94, b' ', 0x97, b' ', 0xE9, b' ', 0xA3,
            b'5',
        ];
        let (text, enc) = decode_text(&bytes);
        assert_eq!(text, "Say “hi” — é £5");
        assert!(!text.contains('\u{fffd}'));
        assert_eq!(enc.as_str(), "windows-1252", "detector chose {:?}", enc);
    }

    /// The tables are Python's `cp037` and `cp500` codecs: the sums are of
    /// `(byte + 1) * code point` over all 256 bytes.
    #[test]
    fn ebcdic_tables_are_pinned() {
        for (cp500, sum) in [(false, 4546182), (true, 4564560)] {
            let mut seen = [false; 256];
            let mut got = 0u64;
            for b in 0..=255u8 {
                let c = ebcdic_byte(b, cp500);
                seen[c as usize] = true;
                got += (u64::from(b) + 1) * u64::from(c);
            }
            assert_eq!(got, sum);
            assert!(seen.iter().all(|&s| s));
        }
    }

    #[test]
    fn ebcdic_prose_is_detected_and_its_newlines_are_newlines() {
        // "Hello World!" + NEL + "Second line, here. " + CR LF + "and more text"
        let mut bytes = b"\xC8\x85\x93\x93\x96\x40\xE6\x96\x99\x93\x84\x4F\x15".to_vec();
        bytes.extend_from_slice(
            b"\xE2\x85\x83\x96\x95\x84\x40\x93\x89\x95\x85\x6B\x40\x88\x85\x99\x85\x4B\x0D\x25",
        );
        bytes
            .extend_from_slice(b"\x81\x95\x84\x40\x94\x96\x99\x85\x40\xA3\x85\xA7\xA3\x40\x40\x40");
        let (text, enc) = decode_text(&bytes);
        assert_eq!(enc, DetectedEncoding::Cp500);
        assert_eq!(text, "Hello World!\nSecond line, here.\nand more text   ");
    }

    /// 0x40 is `@`: ASCII or cp1251 text full of it still has ASCII's spaces.
    #[test]
    fn ascii_heavy_with_at_signs_is_not_ebcdic() {
        assert_eq!(sniff_ebcdic(&b"@@@@ @@@@ user@host ".repeat(8)), None);
        assert_eq!(sniff_ebcdic(&[0x40; 64]), None);
    }

    #[test]
    fn a_nul_heavy_binary_blob_is_not_mistaken_for_utf16() {
        // NULs in both parity classes — the sniff must decline.
        let bytes: Vec<u8> = (0..512u16)
            .map(|i| if i % 3 == 0 { 0 } else { 0xC3 })
            .collect();
        assert!(sniff_utf16(&bytes).is_none());
    }

    #[test]
    fn one_bad_byte_leaves_a_utf8_file_utf8() {
        let mut bytes = "café — naïve ".as_bytes().to_vec();
        bytes.push(0xFF);
        let (text, enc) = decode_text(&bytes);
        assert_eq!(text, "café — naïve \u{fffd}");
        assert_eq!(enc, DetectedEncoding::Utf8);
        // As many bad bytes as sequences is 8-bit text, as before.
        let (_, enc) = decode_text(b"\x93\xc3\xa9\x94 plain");
        assert!(matches!(enc, DetectedEncoding::Detected(_)), "{enc:?}");
    }

    #[test]
    fn utf32_with_bom_decodes_both_endiannesses() {
        for le in [true, false] {
            let bytes: Vec<u8> = "\u{feff}Héllo 𐍈\r\n"
                .chars()
                .flat_map(|c| {
                    let c = u32::from(c);
                    if le {
                        c.to_le_bytes()
                    } else {
                        c.to_be_bytes()
                    }
                })
                .collect();
            assert_eq!(decode_text(&bytes).0, "Héllo 𐍈\n");
            assert_eq!(&*to_utf8_bytes(&bytes), "Héllo 𐍈\r\n".as_bytes());
        }
    }

    #[test]
    fn empty_and_tiny_inputs_do_not_panic() {
        assert_eq!(decode_text(b"").0, "");
        assert_eq!(decode_text(b"a").0, "a");
        assert_eq!(decode_text(&[0xFF, 0xFE]).0, "");
    }
}

#[cfg(test)]
mod newline_tests {
    use super::*;

    /// Every block splitter in the engine looks for `"\n\n"`.
    /// A Windows paragraph break is `"\r\n\r\n"`, which does not contain it, so
    /// a CRLF document came back as one unsplit chunk on every mode.
    #[test]
    fn a_windows_paragraph_break_becomes_a_plain_one() {
        let (text, _) = decode_text(b"HEADING\r\n\r\nBody text.\r\n");
        assert_eq!(text, "HEADING\n\nBody text.\n");
        assert!(text.contains("\n\n"), "the block splitter must see a break");
    }

    /// `str::lines()` strips a `\r` that precedes a `\n` but
    /// treats a lone `\r` as ordinary text, so a classic Mac document had no
    /// line breaks at all and the raw CR reached chunk content.
    #[test]
    fn a_bare_cr_becomes_a_line_feed() {
        let (text, _) = decode_text(b"FIRST\r\rSecond line.\r");
        assert_eq!(text, "FIRST\n\nSecond line.\n");
        assert!(!text.contains('\r'), "no raw CR may reach the caller");
    }

    #[test]
    fn mixed_terminators_all_normalise() {
        let (text, _) = decode_text(b"a\r\nb\rc\nd");
        assert_eq!(text, "a\nb\nc\nd");
    }

    /// CRLF is one terminator. Treating it as two would double every line
    /// break and turn every Windows line into its own block.
    #[test]
    fn crlf_is_one_terminator_not_two() {
        let (text, _) = decode_text(b"one\r\ntwo\r\nthree");
        assert_eq!(text.matches('\n').count(), 2);
    }

    /// UTF-16 is where CRLF is most likely — it is what Notepad writes.
    #[test]
    fn normalisation_applies_after_utf16_decoding() {
        let utf16: Vec<u8> = "HEAD\r\n\r\nBody.\r\n"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(utf16);
        let (text, enc) = decode_text(&bytes);
        assert_eq!(enc, DetectedEncoding::Utf16Le);
        assert_eq!(text, "HEAD\n\nBody.\n");
    }

    /// A document with no CR at all must come back untouched, and must not pay
    /// for a rebuild of the string.
    #[test]
    fn a_unix_document_is_returned_unchanged() {
        let src = "already\nnormal\n\ntext\n".to_string();
        assert_eq!(normalize_newlines(src.clone()), src);
    }
}
