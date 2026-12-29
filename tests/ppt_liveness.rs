//! Only LIVE records may reach `.ppt` output.
//!
//! A `.ppt` is edited in place: every save appends records, and the persist
//! directory reached from `Current User` is the only map of what is current.
//! The reader was a linear scanner with no liveness layer, so it emitted
//! deleted slides as live text and counted every save's slide list —
//! `poi_47261.ppt` reported `total_slides` 305 for a 14-slide deck. It also
//! emitted title masters (live records reachable only via the master list)
//! as slides, which no record-type filter can prevent.
//!
//! Acceptance numbers were derived from raw bytes across all 28 fixtures
//! BEFORE implementation (spec_ppt_persist.md) — the asserts below are that
//! derivation, not the implementation's own output blessed after the fact.

use chunks_rs::formats::ppt;

fn fixture(name: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("test_files/ppt")
        .join(name);
    assert!(p.is_file(), "required fixture missing: {}", p.display());
    p.to_str().unwrap().to_string()
}

fn total_slides(name: &str) -> u64 {
    let chunks = ppt::chunk(&fixture(name), "structural", 3, 1, 5, 3).expect("must parse");
    chunks[0].metadata["document_metadata"]["total_slides"]
        .as_u64()
        .expect("total_slides")
}

#[test]
fn a_multi_save_deck_reports_live_slides_not_every_saves_list() {
    // 22 saves × one SlideListWithText each summed to 305; live = 14.
    assert_eq!(
        total_slides("poi_47261.ppt"),
        14,
        "dead slide lists counted"
    );
}

#[test]
fn deleted_slide_text_is_not_emitted() {
    // poi_bullets.ppt: 6 saves, 2 live slides. The five ghost paragraphs
    // below exist only in superseded records.
    assert_eq!(total_slides("poi_bullets.ppt"), 2);
    let md = ppt::to_markdown(&fixture("poi_bullets.ppt")).expect("must parse");
    for ghost in ["First line", "Second line", "Third line"] {
        assert!(
            !md.contains(ghost),
            "deleted content emitted as live: {ghost:?} in {md:?}"
        );
    }
}

#[test]
fn title_masters_are_not_slides() {
    // Single-save decks where the stream holds one more SlideContainer than
    // the live list references — a title master. Live counts from raw bytes.
    assert_eq!(total_slides("sample1.ppt"), 19, "title master counted");
    assert_eq!(total_slides("poi_49541_symbol_map.ppt"), 1);
}

#[test]
fn single_save_guards_are_unchanged() {
    // Spec §4.3: 1 edit, 0 title masters, 0 dead containers — the fix must
    // change NOTHING here.
    assert_eq!(total_slides("sample3.ppt"), 17);
    assert_eq!(total_slides("poi_customGeo.ppt"), 48);
    assert_eq!(total_slides("poi_br_tvcamboriu_pensar.ppt"), 14);
}

// -- built in memory: a deck of two live slides and one deleted one ---------

fn record(ver_inst: u16, kind: u16, body: &[u8]) -> Vec<u8> {
    let mut out = ver_inst.to_le_bytes().to_vec();
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn text(s: &str) -> Vec<u8> {
    record(0, 0x0FA8, s.as_bytes())
}

/// Slide 1 has no outline text, only a text box; slide 2 has a title in the
/// outline, two text boxes with the same words and speaker notes. A third
/// slide was deleted: its container is still in the stream.
fn deck() -> Vec<u8> {
    deck_with(true)
}

/// `current_user`: without that stream there is no persist directory to read.
fn deck_with(current_user: bool) -> Vec<u8> {
    build(current_user, false)
}

/// A shape whose properties say `fHidden`, around `inside`.
fn hidden_shape(inside: Vec<u8>) -> Vec<u8> {
    let mut property = 0x03BFu16.to_le_bytes().to_vec();
    property.extend(0x0002_0002u32.to_le_bytes());
    let body = [
        record(0x13, 0xF00B, &property),
        record(0xF, 0xF00D, &inside),
    ]
    .concat();
    record(0xF, 0xF004, &body)
}

/// `hide`: the first slide's box and the second's title are in hidden shapes.
fn build(current_user: bool, hide: bool) -> Vec<u8> {
    let slide = |notes_id: u32, boxes: &[&str]| {
        let mut body = record(2, 0x03EF, &words(&[0, 0, 0, 0, notes_id, 0]));
        for b in boxes {
            match hide && *b == "Box on the first slide" {
                true => body.extend(hidden_shape(text(b))),
                false => body.extend(text(b)),
            }
        }
        // A placeholder showing the slide's first outline text.
        if hide && notes_id == 900 {
            body.extend(hidden_shape(record(0, 0x0F9E, &words(&[0]))));
        }
        record(0xF, 0x03EE, &body)
    };
    let persist = |id: u32, slide_id: u32| record(0, 0x03F3, &words(&[id, 0, 0, slide_id, 0]));
    let title = record(0, 0x0F9F, &words(&[0]));
    let slides = [
        persist(2, 256),
        persist(3, 257),
        title,
        text("Outline title"),
    ]
    .concat();
    let document = record(
        0xF,
        0x03E8,
        &[
            record(0x0F, 0x0FF0, &slides),
            record(0x2F, 0x0FF0, &persist(5, 900)),
        ]
        .concat(),
    );
    let containers = [
        document,
        // "25" is content; "*" is what a slide-number field holds.
        slide(0, &["Box on the first slide", "25", "*"]),
        slide(900, &["Same words", "Same words"]),
        slide(0, &["Deleted slide text"]),
        record(
            0xF,
            0x03F0,
            // NotesAtom: the second slide's page.
            &[
                record(1, 0x03F1, &words(&[257, 0])),
                text("Say this aloud\rand this"),
            ]
            .concat(),
        ),
    ];
    let mut stream = Vec::new();
    let mut offsets = Vec::new();
    for c in containers {
        offsets.push(stream.len() as u32);
        stream.extend(c);
    }
    // Persist ids 1, 2, 3, 5; the deleted slide (id 4) is not listed.
    let mut dir = words(&[(3 << 20) | 1, offsets[0], offsets[1], offsets[2]]);
    dir.extend(words(&[(1 << 20) | 5, offsets[4]]));
    let dir_at = stream.len() as u32;
    stream.extend(record(0, 0x1772, &dir));
    let edit_at = stream.len() as u32;
    stream.extend(record(0, 0x0FF5, &words(&[0, 0, 0, dir_at, 1, 0, 0])));

    let user = record(0, 0x0FF6, &words(&[20, 0xE391_C05F, edit_at]));
    let mut file = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).unwrap();
    let streams = [("/PowerPoint Document", stream), ("/Current User", user)];
    for (name, bytes) in streams.into_iter().take(1 + usize::from(current_user)) {
        std::io::Write::write_all(&mut file.create_stream(name).unwrap(), &bytes).unwrap();
    }
    file.flush().unwrap();
    file.into_inner().into_inner()
}

#[test]
fn every_shape_and_note_lands_on_its_own_slide() {
    let data = deck();
    let md = ppt::to_markdown_from_bytes(&data).unwrap();
    assert_eq!(
        md,
        "Box on the first slide\n\n25\n\n\n\n---\n\n\n\n## Outline title\n\nSame words\n\n\
         Same words\n\n> **Notes:** Say this aloud and this"
    );
    assert_eq!(
        ppt::to_markdown_with_images_from_bytes(&data).unwrap().0,
        md
    );

    let chunks = ppt::chunk_from_bytes(&data, "d.ppt", "page_aware", 3, 1, 5, 3).unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[1].metadata["slide_number"], 2);
    assert!(chunks[1]
        .content
        .ends_with("[Notes]\nSay this aloud\nand this"));

    let doc = ppt::to_document_from_bytes(&data, "d.ppt").unwrap();
    assert_eq!(
        doc.annotations.slides[1].notes.as_deref(),
        Some("Say this aloud\nand this")
    );
    for mode in [
        "structural",
        "section",
        "semantic",
        "sentence",
        "sliding_window",
    ] {
        let of = |c: Vec<chunks_rs::chunk::Chunk>| {
            c.into_iter()
                .map(|c| (c.content, c.metadata))
                .collect::<Vec<_>>()
        };
        let file = of(ppt::chunk_from_bytes(&data, "d.ppt", mode, 3, 1, 5, 3).unwrap());
        assert!(!format!("{file:?}").contains("Deleted"));
        assert_eq!(
            file,
            of(ppt::chunk_document(&doc, mode, 3, 1, 5, 3).unwrap()),
            "{mode}"
        );
    }
}

#[test]
fn notes_are_read_without_a_persist_directory() {
    let data = deck_with(false);
    let md = ppt::to_markdown_from_bytes(&data).unwrap();
    assert!(
        md.contains("## Outline title\n\n> **Notes:** Say this aloud and this"),
        "{md}"
    );
    let doc = ppt::to_document_from_bytes(&data, "d.ppt").unwrap();
    assert_eq!(
        doc.annotations.slides[1].notes.as_deref(),
        Some("Say this aloud\nand this")
    );
    let chunks = ppt::chunk_from_bytes(&data, "d.ppt", "page_aware", 3, 1, 5, 3).unwrap();
    let with_notes: Vec<_> = chunks
        .iter()
        .filter(|c| c.content.contains("[Notes]\nSay this aloud"))
        .map(|c| c.metadata["slide_number"].as_u64())
        .collect();
    assert_eq!(with_notes, [Some(2)]);
    let from_json = ppt::chunk_document(&doc, "page_aware", 3, 1, 5, 3).unwrap();
    assert_eq!(
        format!(
            "{:?}",
            from_json
                .iter()
                .map(|c| (&c.content, &c.metadata))
                .collect::<Vec<_>>()
        ),
        format!(
            "{:?}",
            chunks
                .iter()
                .map(|c| (&c.content, &c.metadata))
                .collect::<Vec<_>>()
        )
    );
}

#[test]
fn text_of_a_hidden_shape_is_marked() {
    let data = build(true, true);
    assert_eq!(
        ppt::to_markdown_from_bytes(&data).unwrap(),
        ppt::to_markdown_from_bytes(&deck()).unwrap()
    );
    let doc = ppt::to_document_from_bytes(&data, "d.ppt").unwrap();
    let json = serde_json::to_value(&doc).unwrap();
    let marked: Vec<&str> = json["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["spans"][0]["hidden"] == true)
        .filter_map(|b| b["text"].as_str())
        .collect();
    assert_eq!(marked, ["Box on the first slide", "Outline title"]);

    let chunks = ppt::chunk_from_bytes(&data, "d.ppt", "sentence", 3, 1, 1, 3).unwrap();
    let hidden: Vec<bool> = chunks
        .iter()
        .map(|c| c.metadata["has_hidden_text"] == true)
        .collect();
    let expected: Vec<bool> = chunks
        .iter()
        .map(|c| c.content.contains("Box on") || c.content.contains("Outline title"))
        .collect();
    assert_eq!(hidden, expected);
    let again = ppt::chunk_document(&doc, "sentence", 3, 1, 1, 3).unwrap();
    assert_eq!(
        format!(
            "{:?}",
            again.iter().map(|c| &c.metadata).collect::<Vec<_>>()
        ),
        format!(
            "{:?}",
            chunks.iter().map(|c| &c.metadata).collect::<Vec<_>>()
        )
    );
}
