//! An embedded message keeps its recipients and attachments, and the HTML body
//! is read in the internet code page.

use std::io::{Cursor, Write};

use chunks_rs::formats::msg;

type Cfb = cfb::CompoundFile<Cursor<Vec<u8>>>;

fn stream(c: &mut Cfb, path: &str, data: &[u8]) {
    c.create_stream(path).unwrap().write_all(data).unwrap();
}

fn text(c: &mut Cfb, storage: &str, pid: u16, value: &str) {
    let data: Vec<u8> = value.encode_utf16().flat_map(u16::to_le_bytes).collect();
    stream(c, &format!("{storage}/__substg1.0_{pid:04X}001F"), &data);
}

/// A property stream holding 32-bit values.
fn props(c: &mut Cfb, storage: &str, header: usize, values: &[(u16, u32)]) {
    let mut data = vec![0; header];
    for (pid, value) in values {
        data.extend_from_slice(&3u16.to_le_bytes());
        data.extend_from_slice(&pid.to_le_bytes());
        data.extend_from_slice(&[0; 4]);
        data.extend_from_slice(&value.to_le_bytes());
        data.extend_from_slice(&[0; 4]);
    }
    stream(c, &format!("{storage}/__properties_version1.0"), &data);
}

#[test]
fn embedded_message_keeps_recipients_and_attachments() {
    let mut c = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    props(&mut c, "", 32, &[(0x3FFD, 1252), (0x3FDE, 65001)]);
    text(&mut c, "", 0x0037, "Outer");
    stream(
        &mut c,
        "/__substg1.0_10130102",
        "<p>H\u{e9}llo</p>".as_bytes(),
    );
    let att = "/__attach_version1.0_#00000000";
    c.create_storage(att).unwrap();
    props(&mut c, att, 8, &[(0x3705, 5)]);
    let inner = format!("{att}/__substg1.0_3701000D");
    c.create_storage(&inner).unwrap();
    props(&mut c, &inner, 24, &[]);
    text(&mut c, &inner, 0x0037, "Inner");
    text(&mut c, &inner, 0x1000, "Inner body.");
    let cc = format!("{inner}/__recip_version1.0_#00000000");
    c.create_storage(&cc).unwrap();
    props(&mut c, &cc, 8, &[(0x0C15, 2)]);
    text(&mut c, &cc, 0x3001, "Carol");
    let file = format!("{inner}/__attach_version1.0_#00000000");
    c.create_storage(&file).unwrap();
    props(&mut c, &file, 8, &[(0x3705, 1)]);
    text(&mut c, &file, 0x3707, "notes.txt");
    c.flush().unwrap();
    let bytes = c.into_inner().into_inner();

    let md = msg::to_markdown_from_bytes(&bytes).unwrap();
    for part in [
        "H\u{e9}llo",
        "**Subject:** Inner",
        "**Cc:** Carol",
        "Inner body.",
        "- notes.txt",
    ] {
        assert!(md.contains(part), "{part}: {md}");
    }
}
