//! Fixture-driven CSV/TSV tests over the real corpus in `../test_files`.
//!
//! Runs every csv/tsv fixture through batch (all modes), streaming, and markdown,
//! asserting well-formed output and streaming/batch parity.

use std::path::{Path, PathBuf};

use chunks_rs::formats::csv;

fn fixtures_dir(sub: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("test_files")
        .join(sub)
}

fn list(sub: &str, ext: &str) -> Vec<PathBuf> {
    let dir = fixtures_dir(sub);
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case(ext))
                == Some(true)
            {
                out.push(p);
            }
        }
    }
    out.sort();
    assert!(
        !out.is_empty(),
        "no .{ext} fixtures found in {}",
        dir.display()
    );
    out
}

fn well_formed(chunks: &[chunks_rs::Chunk]) {
    for c in chunks {
        assert!(!c.content_type.is_empty(), "empty content_type");
        assert!(c.metadata.is_object(), "metadata should be a JSON object");
    }
}

#[test]
fn csv_row_mode_all_fixtures() {
    for path in list("csv", "csv") {
        let p = path.to_str().unwrap();
        let chunks = csv::chunk(p, "row", 10, 5, 1, true, None, "utf-8", true)
            .unwrap_or_else(|e| panic!("row chunk failed for {p}: {e}"));
        assert!(!chunks.is_empty(), "no chunks from {p}");
        well_formed(&chunks);
        assert!(chunks.iter().all(|c| c.content_type == "row_group"));
    }
}

#[test]
fn csv_sliding_and_page_aware_modes() {
    for path in list("csv", "csv") {
        let p = path.to_str().unwrap();
        let sliding = csv::chunk(p, "sliding_window", 10, 5, 1, true, None, "utf-8", true)
            .unwrap_or_else(|e| panic!("sliding failed for {p}: {e}"));
        assert!(sliding.iter().all(|c| c.content_type == "row_window"));
        well_formed(&sliding);

        let page = csv::chunk(p, "page_aware", 15, 5, 1, true, None, "utf-8", true)
            .unwrap_or_else(|e| panic!("page_aware failed for {p}: {e}"));
        well_formed(&page);
    }
}

#[test]
fn tsv_row_mode_with_tab_delimiter() {
    for path in list("tsv", "tsv") {
        let p = path.to_str().unwrap();
        let chunks = csv::chunk(p, "row", 10, 5, 1, true, Some(b'\t'), "utf-8", true)
            .unwrap_or_else(|e| panic!("tsv row chunk failed for {p}: {e}"));
        assert!(!chunks.is_empty(), "no chunks from {p}");
        well_formed(&chunks);
    }
}

#[test]
fn streaming_matches_batch_row_mode() {
    for path in list("csv", "csv") {
        let p = path.to_str().unwrap();
        let batch = csv::chunk(p, "row", 10, 5, 1, true, None, "utf-8", true).unwrap();
        let streamed: Vec<_> = csv::stream(p, "row", 10, 5, 1, true, None, "utf-8", true)
            .unwrap_or_else(|e| panic!("stream failed for {p}: {e}"))
            .collect::<Result<Vec<_>, _>>()
            .unwrap_or_else(|e| panic!("stream item error for {p}: {e}"));
        assert_eq!(
            batch.len(),
            streamed.len(),
            "streaming/batch chunk count mismatch for {p}"
        );
        for (b, s) in batch.iter().zip(streamed.iter()) {
            assert_eq!(b.content, s.content, "content mismatch in {p}");
        }
    }
}

#[test]
fn markdown_produces_pipe_table() {
    for path in list("csv", "csv") {
        let p = path.to_str().unwrap();
        let md = csv::to_markdown(p, None, "utf-8")
            .unwrap_or_else(|e| panic!("to_markdown failed for {p}: {e}"));
        assert!(
            md.starts_with("| "),
            "markdown should start with a table row for {p}"
        );
        assert!(
            md.contains("---"),
            "markdown should have a separator row for {p}"
        );
    }
}

#[test]
fn invalid_args_fail_cleanly() {
    let p = list("csv", "csv")[0].to_str().unwrap().to_string();
    // overlap >= window_size
    assert!(csv::chunk(&p, "sliding_window", 10, 5, 5, true, None, "utf-8", true).is_err());
    // bad mode
    assert!(csv::chunk(&p, "nonsense", 10, 5, 1, true, None, "utf-8", true).is_err());
    // wrong extension
    assert!(csv::chunk("foo.pdf", "row", 10, 5, 1, true, None, "utf-8", true).is_err());
}

/// `encoding="auto"` streams what the batch path reads, whatever the file is
/// encoded in.
#[test]
fn streaming_with_auto_equals_batch() {
    // Long enough that a two-byte character straddles a read.
    let text: String = std::iter::once("name,city\n".to_string())
        .chain((0..900).map(|i| format!("José {i},Zürich\n")))
        .collect();
    let utf16: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    // ASCII as BOM-less UTF-16 is valid UTF-8 too.
    let ascii_utf16: Vec<u8> = text
        .replace('é', "e")
        .replace('ü', "u")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let cp1252: Vec<u8> = text.chars().map(|c| c as u8).collect();
    for (name, bytes) in [
        ("utf8", text.into_bytes()),
        ("utf16", utf16),
        ("utf16-no-mark", ascii_utf16),
        ("cp1252", cp1252),
    ] {
        let path = std::env::temp_dir().join(format!("auto_{name}_{}.csv", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let p = path.to_str().unwrap();
        let batch = csv::chunk(p, "row", 100, 5, 1, true, None, "auto", true).unwrap();
        let streamed: Vec<_> = csv::stream(p, "row", 100, 5, 1, true, None, "auto", true)
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        let city = if name == "utf16-no-mark" {
            "Zurich"
        } else {
            "Zürich"
        };
        assert!(batch[0].content.contains(city), "{name}");
        assert!(!batch[0].content.contains('\0'), "{name}");
        let pairs = |c: &[chunks_rs::Chunk]| -> Vec<_> {
            c.iter()
                .map(|c| (c.content.clone(), c.metadata.clone()))
                .collect()
        };
        assert_eq!(pairs(&streamed), pairs(&batch), "{name}");
    }
}

#[test]
fn ebcdic_can_be_named() {
    // "a,b!" then NEL then "1,2" in cp037 (`!` is 0x5A) and cp500 (0x4F).
    for (encoding, bang) in [("cp037", 0x5A), ("cp500", 0x4F)] {
        let bytes = [0x81, 0x6B, 0x82, bang, 0x15, 0xF1, 0x6B, 0xF2, 0x15];
        let chunks =
            csv::chunk_from_bytes(&bytes, "row", 10, 5, 1, true, None, encoding, true).unwrap();
        assert_eq!(chunks[0].content, "a: 1 | b!: 2", "{encoding}");
    }
}

#[test]
fn a_title_above_the_table_is_not_its_header() {
    let data = b"Pump test 2026,,\n,,\nPressure,Flow,Unit\n4.1,12,bar\n4.3,13,bar\n";
    let path = std::env::temp_dir().join(format!("title-{}.csv", std::process::id()));
    std::fs::write(&path, data).unwrap();
    let p = path.to_str().unwrap();
    for mode in ["row", "sliding_window", "page_aware"] {
        let chunks = csv::chunk(p, mode, 1, 2, 1, true, None, "auto", true).unwrap();
        assert!(
            chunks[0]
                .content
                .starts_with("Pump test 2026\nPressure: 4.1 | Flow: 12"),
            "{mode}: {:?}",
            chunks[0].content
        );
        assert_eq!(chunks[0].metadata["row_start"], 1, "{mode}");
        assert!(!chunks[1].content.contains("Pump"), "{mode}");
        if mode != "page_aware" {
            let streamed: Vec<String> = csv::stream(p, mode, 1, 2, 1, true, None, "auto", true)
                .unwrap()
                .map(|c| c.unwrap().content)
                .collect();
            let batch: Vec<String> = chunks.into_iter().map(|c| c.content).collect();
            assert_eq!(streamed, batch, "{mode}");
        }
    }
    let md = csv::csv_to_markdown(p, None, "auto").unwrap();
    assert!(
        md.starts_with("Pump test 2026\n\n| Pressure | Flow | Unit |"),
        "{md}"
    );
    std::fs::remove_file(path).ok();
}

/// `latin-1` is windows-1252 (bytes 0x80-0x9F are punctuation), and a
/// byte-order mark counts for the same in both paths.
#[test]
fn streaming_a_named_encoding_equals_batch() {
    for (name, encoding, bytes) in [
        ("latin", "latin-1", &b"a,b\n\x93q\x94,\x80 5\n"[..]),
        ("mark", "latin-1", b"\xEF\xBB\xBFa,b\nZ\xC3\xBC,1\n"),
        ("utf8", "utf-8", b"\xEF\xBB\xBFa,b\nx,1\n"),
    ] {
        let path = std::env::temp_dir().join(format!("named_{name}_{}.csv", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let p = path.to_str().unwrap();
        let batch = csv::chunk(p, "row", 100, 5, 1, true, None, encoding, true).unwrap();
        let streamed: Vec<_> = csv::stream(p, "row", 100, 5, 1, true, None, encoding, true)
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(streamed[0].content, batch[0].content, "{name}");
        assert_eq!(streamed[0].metadata, batch[0].metadata, "{name}");
        assert!(!batch[0].content.contains('\u{feff}'), "{name}");
    }
}

/// A title has no delimiter to give: the table below it does.
#[test]
fn the_delimiter_is_read_below_a_title() {
    let path = std::env::temp_dir().join(format!("title_semi_{}.csv", std::process::id()));
    std::fs::write(&path, "Pump test 2026\n\na;b\n1,5;2\n3,5;4\n").unwrap();
    let p = path.to_str().unwrap();
    let batch = csv::chunk(p, "row", 100, 5, 1, true, None, "auto", true).unwrap();
    let streamed: Vec<_> = csv::stream(p, "row", 100, 5, 1, true, None, "auto", true)
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        batch[0].content,
        "Pump test 2026\na: 1,5 | b: 2\na: 3,5 | b: 4"
    );
    assert_eq!(streamed[0].content, batch[0].content);
}

fn temp(name: &str, content: &str) -> String {
    let path = std::env::temp_dir().join(format!("{}_{name}", std::process::id()));
    std::fs::write(&path, content).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn a_quote_in_a_tsv_field_is_text_unless_it_closes_at_the_fields_end() {
    let rows = |name: &str, content: &str| {
        let p = temp(name, content);
        let batch = csv::chunk(&p, "row", 1, 5, 1, false, Some(b'\t'), "auto", true).unwrap();
        let streamed: Vec<_> = csv::stream(&p, "row", 1, 5, 1, false, Some(b'\t'), "auto", true)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let text = |cs: &[chunks_rs::Chunk]| -> Vec<String> {
            cs.iter().map(|c| c.content.clone()).collect()
        };
        assert_eq!(text(&batch), text(&streamed));
        text(&batch)
    };
    assert_eq!(
        rows(
            "open.tsv",
            "a\tb\n1\t\"opens\n2\tB\n3\t\"C\"\n4\t\"say \"\"hi\"\"\"\n"
        ),
        ["1 | \"opens", "2 | B", "3 | C", "4 | say \"hi\""]
    );
    assert_eq!(
        rows(
            "part.tsv",
            "a\tb\n\"x\" y\t\"two\nlines\"\r\n\"\"z\t\"\"\n\""
        ),
        ["\"x\" y | two\nlines", "\"\"z | ", "\""]
    );
    // Hostile: every field opens a quote that never closes, over many reads.
    let n = 200_000;
    let hostile = format!("a\tb\n{}", "\"x\t\"y\n".repeat(n));
    let start = std::time::Instant::now();
    let got = rows("hostile.tsv", &hostile);
    assert_eq!(got.len(), n);
    assert!(got.iter().all(|r| r == "\"x | \"y"));
    assert!(start.elapsed().as_secs() < 60);
}

#[test]
fn a_cell_newline_or_an_empty_header_keeps_the_markdown_table() {
    let p = temp("cells.csv", ",name,qty\n1,\"two\r\nlines\",5\n2,pear,7\n");
    assert_eq!(
        csv::to_markdown(&p, None, "utf-8").unwrap(),
        "|  | name | qty |\n| --- | --- | --- |\n| 1 | two lines | 5 |\n| 2 | pear | 7 |"
    );
}

#[test]
fn a_stray_quote_in_a_csv_keeps_every_later_row() {
    // The rows of a file, the same from the whole-file and the streaming path.
    let rows = |name: &str, content: &str| -> Vec<String> {
        let p = temp(name, content);
        let text = |cs: Vec<chunks_rs::Chunk>| cs.into_iter().map(|c| c.content).collect();
        let batch: Vec<String> =
            text(csv::chunk(&p, "row", 1, 5, 1, false, None, "auto", true).unwrap());
        let streamed: Vec<String> = text(
            csv::stream(&p, "row", 1, 5, 1, false, None, "auto", true)
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap(),
        );
        assert_eq!(batch, streamed);
        batch
    };
    assert_eq!(
        rows(
            "stray.csv",
            "number,fruit_name\n1,apple\n2,\"opens\n3,plum\n4,\"kiwi\"\n5,fig\n"
        ),
        [
            "1 | apple",
            "2 | \"opens",
            "3 | plum",
            "4 | kiwi",
            "5 | fig"
        ]
    );
    assert_eq!(
        rows(
            "real.csv",
            "number,fruit_name\r\n\"two\r\nlines, and \"\"quotes\"\"\",\"\"\r\n\"3\",4"
        ),
        ["two\r\nlines, and \"quotes\" | ", "3 | 4"]
    );
    assert_eq!(
        rows(
            "semi.csv",
            "number;fruit_name\n\"1;0\";\"pear\n\"2, not closed;fig\n3;4\n"
        ),
        ["1;0 | \"pear", "\"2, not closed | fig", "3 | 4"]
    );
    let p = temp("stray_md.csv", "a|b\n1|\"opens\n2|y\n");
    assert_eq!(
        csv::to_markdown(&p, None, "utf-8").unwrap(),
        "| a | b |\n| --- | --- |\n| 1 | \"opens |\n| 2 | y |"
    );
    let json = csv::to_document_from_bytes(b"a,b\n1,\"opens\n2,y\n", None).unwrap();
    let json = serde_json::to_string(&json).unwrap();
    assert!(
        json.contains("\\\"opens\"") && json.contains("\"y\""),
        "{json}"
    );

    // Hostile: a megabyte of lone quotes, however they are laid out.
    let start = std::time::Instant::now();
    for (i, unit) in ["\"", "\"x\n", "\"x,y\n", "x\"\"\",\n"].iter().enumerate() {
        let body = unit.repeat(1_000_000 / unit.len());
        let p = temp(&format!("hostile{i}.csv"), &format!("a,b\n{body}"));
        let n = csv::stream(&p, "row", 1, 5, 1, false, None, "auto", true)
            .unwrap()
            .map(Result::unwrap)
            .count();
        assert!(n > 0, "{unit:?}");
    }
    assert!(start.elapsed().as_secs() < 60);
}

#[test]
fn a_wide_header_is_bounded_in_metadata_padding_and_time() {
    let both = |p: &str, mode: &str| {
        let batch = csv::chunk(p, mode, 2, 3, 1, true, None, "auto", true).unwrap();
        let streamed: Vec<_> = csv::stream(p, mode, 2, 3, 1, true, None, "auto", true)
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let text = |cs: &[chunks_rs::Chunk]| -> Vec<String> {
            cs.iter().map(|c| c.content.clone()).collect()
        };
        assert_eq!(text(&batch), text(&streamed));
        assert_eq!(batch[0].metadata, streamed[0].metadata);
        batch
    };

    // `header_row` names 1,024 columns at most; `col_count` counts them all.
    let header: Vec<String> = (0..1100).map(|i| format!("name_{i}")).collect();
    let row = vec!["1"; 1100].join(",");
    let p = temp(
        "names.csv",
        &format!("{}\n{row}\n{row}\n", header.join(",")),
    );
    for mode in ["row", "sliding_window"] {
        let chunks = both(&p, mode);
        let names = chunks[0].metadata["header_row"].as_array().unwrap();
        assert_eq!(names.len(), 256, "a cut chunk carries fewer");
        assert_eq!(chunks[0].metadata["col_count"], 1100);
        let all: String = chunks.iter().map(|c| c.content.as_str()).collect();
        assert!(all.contains("name_1099: 1"), "the text keeps every column");
    }

    let whole = csv::chunk(&p, "row", 1, 3, 1, false, None, "auto", true).unwrap();
    assert_eq!(
        whole[0].metadata["header_row"].as_array().unwrap().len(),
        1024
    );

    // Short rows are filled out only so far, and not copied at the widest
    // record's size: either would be columns times rows here.
    let columns = 200_000;
    let p = temp(
        "pad.csv",
        &format!("{}\n{}", "x,".repeat(columns), "7\n".repeat(5_000)),
    );
    let start = std::time::Instant::now();
    let chunks = both(&p, "row");
    let bytes: usize = chunks.iter().map(|c| c.content.len()).sum();
    assert!(bytes < 32 << 20, "{bytes}");
    let kept: usize = chunks
        .iter()
        .map(|c| c.content.matches(": 7").count())
        .sum();
    assert_eq!(kept, 5_000);
    // The allowance used up, `header_row` names what the rows fill.
    let last = &chunks.last().unwrap().metadata;
    assert_eq!(last["header_row"].as_array().unwrap().len(), 1);
    assert_eq!(last["col_count"], columns + 1);
    let markdown = csv::to_markdown(&p, None, "utf-8").unwrap();
    assert!(markdown.len() < 32 << 20, "{}", markdown.len());
    assert_eq!(markdown.matches("| 7 |").count(), 5_000);
    let read = chunks_rs::formats::md::to_document_from_bytes(markdown.as_bytes()).unwrap();
    assert!(serde_json::to_string(&read).unwrap().contains("\"7\""));
    assert!(start.elapsed().as_secs() < 60);
}

#[test]
fn what_a_chunk_repeats_is_bounded_and_grows_with_the_rows() {
    let run = |p: &str| csv::chunk(p, "row", 3, 3, 1, true, None, "auto", true).unwrap();

    // Ragged rows, filled out well past 16 MB: still filled to the last row.
    let header: Vec<String> = (0..20).map(|i| format!("column_name_{i:03}")).collect();
    let rows = "1,2,3,4,5,6,7,8\n".repeat(200_000);
    let p = temp("ragged.csv", &format!("{}\n{rows}", header.join(",")));
    let chunks = run(&p);
    let filled: usize = chunks
        .iter()
        .map(|c| c.content.matches("column_name_019: ").count())
        .sum();
    assert_eq!(filled, 200_000);
    let last = &chunks.last().unwrap().metadata;
    assert_eq!(last["header_row"].as_array().unwrap().len(), 20);

    // A long name is repeated whole while the allowance lasts, then cut.
    let name = "n".repeat(5 << 20);
    let p = temp("long.csv", &format!("{name}\n{}", "7\n".repeat(3_000)));
    let chunks = run(&p);
    let bytes: usize = chunks
        .iter()
        .map(|c| c.content.len() + c.metadata.to_string().len())
        .sum();
    assert!(bytes < 32 << 20, "{bytes}");
    assert!(chunks[0].content.len() > 5_000);
    let last = &chunks.last().unwrap();
    assert!(last.content.contains("n\u{2026}: 7") && last.content.len() < 1_000);
    assert!(last.metadata["header_row"][0].as_str().unwrap().len() < 300);

    // The parts of a cut chunk carry 256 names at most.
    let header: Vec<String> = (0..300).map(|i| format!("c{i}")).collect();
    let p = temp(
        "cut.csv",
        &format!("{}\n{}\n", header.join(","), "word ".repeat(3_000)),
    );
    let parts = run(&p);
    assert!(parts.len() > 1);
    assert_eq!(
        parts[1].metadata["header_row"].as_array().unwrap().len(),
        256
    );
}

/// One `|` below a header with none is text; a table's lines all have it.
#[test]
fn one_line_does_not_decide_the_delimiter() {
    let md =
        |csv: &str| chunks_rs::dispatch::get_markdown_from_bytes(csv.as_bytes(), "a.csv").unwrap();
    assert!(md("Col\na|b\n").contains("a\\|b"), "{}", md("Col\na|b\n"));
    assert!(md("Report\nA;B\n1;2\n").contains("| A | B |"));
    assert!(md("Report\nA,B\n").contains("A | B"));
}
