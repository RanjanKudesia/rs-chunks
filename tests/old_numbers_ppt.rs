//! List numbers of old PowerPoint files (the `___PPT9` numbering).

use std::io::{Cursor, Read, Write};
use std::time::Instant;

use chunks_rs::{
    chunk_document, get_chunks_from_bytes, get_chunks_with_images_from_bytes, get_json_from_bytes,
    get_markdown_from_bytes, render_markdown,
};

const MODES: [&str; 7] = [
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "page_aware",
    "sliding_window",
];

fn text_of(data: &[u8], mode: &str) -> String {
    let chunks = get_chunks_from_bytes(data, "a.ppt", mode, 3, 0, 3, 10).unwrap();
    let texts: Vec<_> = chunks.iter().map(|c| c.content.as_str()).collect();
    texts.join("\n")
}

/// File, JSON and with-images chunks are one in every mode, and hold `lines`.
fn check(data: &[u8], lines: &[&str]) {
    let json = get_json_from_bytes(data, "a.ppt").unwrap();
    let md = get_markdown_from_bytes(data, "a.ppt").unwrap();
    assert_eq!(render_markdown(&json).unwrap(), md);
    for mode in MODES {
        let chunks = get_chunks_from_bytes(data, "a.ppt", mode, 3, 0, 3, 10).unwrap();
        let again = chunk_document(&json, mode, 3, 0, 3, 10).unwrap();
        assert_eq!(chunks, again, "{mode}");
        let (with, _) =
            get_chunks_with_images_from_bytes(data, "a.ppt", mode, 3, 0, 3, 10).unwrap();
        assert_eq!(chunks, with, "{mode} with images");
        let text = text_of(data, mode);
        let found: Vec<&str> = text.lines().map(str::trim).collect();
        for line in lines {
            let held = match mode {
                "sentence" => text.contains(line),
                _ => found.contains(line),
            };
            assert!(held, "{mode}: {line:?} not in\n{text}");
        }
    }
}

/// Converted by LibreOffice from a `.pptx` of invented text: every scheme,
/// starts, nesting, text boxes, and a numbered title.
#[test]
fn a_converted_deck_keeps_every_number() {
    let mut data = Vec::new();
    let gz = &include_bytes!("fixtures_numbers/lists.ppt.gz")[..];
    flate2::read::GzDecoder::new(gz)
        .read_to_end(&mut data)
        .unwrap();
    check(
        &data,
        &[
            "1. Gather flour",
            "a) Sift it",
            "b) Weigh it",
            "A plain remark",
            "2. Crack eggs",
            "a) Separate yolks",
            "3. Whisk",
            "9. Ninth item",
            "10. Tenth item",
            "C. Third letter",
            "IV. Fourth roman",
            "V. Fifth roman",
            "b. scheme alphaLcPeriod",
            "B. scheme alphaUcPeriod",
            "2) scheme arabicParenR",
            "2. scheme arabicPeriod",
            "(ii) scheme romanLcParenBoth",
            "ii) scheme romanLcParenR",
            "ii. scheme romanLcPeriod",
            "II. scheme romanUcPeriod",
            "(b) scheme alphaLcParenBoth",
            "b) scheme alphaLcParenR",
            "(B) scheme alphaUcParenBoth",
            "B) scheme alphaUcParenR",
            "(2) scheme arabicParenBoth",
            "2 scheme arabicPlain",
            "(II) scheme romanUcParenBoth",
            "II) scheme romanUcParenR",
            "5. The single numbered line",
            "A) Boxed alpha",
            "B) Boxed beta",
            "i. Lone boxed number",
            "Numbered title",
            "Bullet only one",
        ],
    );
    let md = get_markdown_from_bytes(&data, "a.ppt").unwrap();
    assert!(md.contains("\n   1. Sift it"), "{md}");
}

fn rec(kind: u16, instance: u16, body: &[u8]) -> Vec<u8> {
    // Containers have version 0xF.
    let container = matches!(
        kind,
        0x03E8 | 0x03EE | 0x07D0 | 0x0FF0 | 0x0FAE | 0x1388 | 0x138A | 0xF004 | 0xF00D | 0xF011
    );
    let mut out = (instance << 4 | if container { 0xF } else { 0 })
        .to_le_bytes()
        .to_vec();
    out.extend(kind.to_le_bytes());
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

fn le(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// `___PPT9` programmable tags holding `blob`.
fn tags(blob: &[u8]) -> Vec<u8> {
    let name: Vec<u8> = "___PPT9".bytes().flat_map(|b| [b, 0]).collect();
    let tag = [rec(0x0FBA, 0, &name), rec(0x138B, 0, blob)].concat();
    rec(0x1388, 0, &rec(0x138A, 0, &tag))
}

/// A `StyleTextProp9Atom` of one entry: `scheme` from `start`.
fn pp9(scheme: u16, start: u16) -> Vec<u8> {
    let mut atom = le(&[0x0300_0000]);
    for v in [1, scheme, start] {
        atom.extend(v.to_le_bytes());
    }
    atom.extend(le(&[0, 0]));
    rec(0x0FAC, 0, &atom)
}

fn chars(text: &str) -> Vec<u8> {
    let body: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    rec(0x0FA0, 0, &body)
}

/// A `StyleTextPropAtom`: all of `text` at level 0, nothing said.
fn style(text: &str) -> Vec<u8> {
    let n = text.encode_utf16().count() as u32 + 1;
    let mut atom = le(&[n]);
    atom.extend([0, 0]);
    atom.extend(le(&[0, n, 0]));
    rec(0x0FA1, 0, &atom)
}

/// A one-slide deck: a body in the outline, numbered by `outline` (the
/// document's list) or by `shape` (its placeholder's client data).
fn deck(text: &str, style: &[u8], outline: &[u8], shape: &[u8]) -> Vec<u8> {
    let mut persist = vec![0; 20];
    persist[12..16].copy_from_slice(&256u32.to_le_bytes());
    let list = [
        rec(0x03F3, 0, &persist),
        rec(0x0F9F, 0, &le(&[1])),
        chars(text),
        style.to_vec(),
    ]
    .concat();
    let props = [rec(0x0FAF, 0, &le(&[256, 1])), outline.to_vec()].concat();
    let info = rec(0x07D0, 0, &tags(&rec(0x0FAE, 0, &props)));
    let document = [rec(0x0FF0, 0, &list), info].concat();
    let holder = [
        rec(0xF011, 0, &tags(shape)),
        rec(0xF00D, 0, &rec(0x0F9E, 0, &le(&[0]))),
    ]
    .concat();
    let stream = [
        rec(0x03E8, 0, &document),
        rec(0x03EE, 0, &rec(0xF004, 0, &holder)),
    ]
    .concat();
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    let mut out = file.create_stream("/PowerPoint Document").unwrap();
    out.write_all(&stream).unwrap();
    drop(out);
    file.flush().unwrap();
    file.into_inner().into_inner()
}

#[test]
fn outline_text_is_numbered_from_the_document_or_its_placeholder() {
    let text = "Mix\rKnead\r\rBake";
    let lines = ["4) Mix", "5) Knead", "6) Bake"];
    check(&deck(text, &style(text), &pp9(2, 4), &[]), &lines);
    check(&deck(text, &style(text), &[], &pp9(2, 4)), &lines);
    let plain = deck(text, &style(text), &[], &[]);
    assert_eq!(text_of(&plain, "default").lines().next(), Some("Mix"));
}

#[test]
fn damaged_numbering_is_no_numbering() {
    let text = "Mix\rKnead";
    let whole = [pp9(3, 1), style(text)];
    let start = Instant::now();
    // Each atom cut at every length of its body, and each field made huge.
    for (i, atom) in whole.iter().enumerate() {
        let kind = u16::from_le_bytes([atom[2], atom[3]]);
        let body = &atom[8..];
        let mut bad: Vec<Vec<u8>> = (0..body.len()).map(|n| body[..n].to_vec()).collect();
        for at in 0..body.len() {
            let mut b = body.to_vec();
            let end = b.len().min(at + 4);
            b[at..end].fill(0xFF);
            bad.push(b);
        }
        for b in bad {
            let mut atoms = whole.clone();
            atoms[i] = rec(kind, 0, &b);
            let data = deck(text, &atoms[1], &atoms[0], &[]);
            let got = text_of(&data, "default");
            assert!(got.contains("Mix") && got.contains("Knead"), "{got}");
        }
    }
    // The whole file cut anywhere must not panic.
    let data = deck(text, &whole[1], &whole[0], &whole[0]);
    for n in (0..data.len()).step_by(7) {
        let _ = get_chunks_from_bytes(&data[..n], "a.ppt", "default", 3, 0, 3, 10);
    }
    assert!(start.elapsed().as_secs() < 60);
}

#[test]
fn a_hundred_thousand_items_count_in_seconds() {
    let text = vec!["x"; 100_000].join("\r");
    let data = deck(&text, &style(&text), &pp9(3, 1), &[]);
    let start = Instant::now();
    assert!(text_of(&data, "default").contains("100000. x"));
    assert!(start.elapsed().as_secs() < 20);
}
