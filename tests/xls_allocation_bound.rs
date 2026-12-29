//! A malformed `.xls` must fail cleanly — never exhaust memory.
//!
//! Regression test for TECH_DEBT T12. With calamine 0.26, **9 of Apache POI's 15
//! `clusterfuzz-testcase-minimized-POIHSSFFuzzer-*.xls` fixtures** drove
//! allocation past 2 GB in ~0.3 s and the process was killed by the OS. The
//! worst input was **1,782 bytes producing >2 GB — roughly 1.2 million times
//! amplification**. Any service accepting uploaded spreadsheets could be killed
//! by one ~2 KB file.
//!
//! Crucially this was NOT something `catch_unwind` could cover (see R2): the
//! allocation happened inside `calamine::open_workbook_auto_from_rs` *before*
//! any panic, so there was nothing to catch. An OOM kill is strictly worse than
//! a panic — the caller cannot defend with `try`/`except`.
//!
//! Fixed by upgrading calamine 0.26 -> 0.35, which rejects these at format
//! detection before allocating. The three fixtures below are the smallest
//! previously-fatal inputs.
//!
//! **If this test ever OOMs or hangs the runner rather than failing, that IS the
//! regression** — the bound has been lost again. It is deliberately written to
//! surface that loudly rather than to tolerate it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chunks_rs::formats::xlsx;

/// The three smallest inputs that were fatal under calamine 0.26.
const FIXTURES: &[(&str, u64)] = &[
    ("poi_fuzz_6537773940867072.xls", 1782),
    ("poi_fuzz_4819588401201152.xls", 3182),
    ("poi_fuzz_6322470200934400.xls", 3347),
];

/// Generous: the fixed path rejects each of these in well under a millisecond.
/// This only exists to catch a pathological blow-up, not to police performance.
const BUDGET: Duration = Duration::from_secs(10);

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("test_files")
        .join("excel")
}

#[test]
fn hostile_xls_fails_cleanly_without_exhausting_memory() {
    let dir = corpus();
    if !dir.is_dir() {
        eprintln!("test_files corpus absent — skipping (see release.yml)");
        return;
    }

    let mut checked = 0usize;
    for (name, expected_size) in FIXTURES {
        let path = dir.join(name);
        if !path.is_file() {
            eprintln!("missing fixture {name} — skipping");
            continue;
        }
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        assert_eq!(
            size, *expected_size,
            "{name}: fixture changed size; the amplification figures in this \
             test's docs describe the original bytes"
        );

        let started = Instant::now();
        // `default` mode, ordinary arguments — exactly what get_chunks does.
        let result = xlsx::chunk(
            &path.to_string_lossy(),
            "default",
            1,
            1,
            0,
            true,
            Vec::new(),
            true,
            2000,
        );
        let elapsed = started.elapsed();

        assert!(
            result.is_err(),
            "{name}: a corrupt fuzzer fixture parsed successfully — if calamine \
             genuinely learned to read it, update this test deliberately"
        );
        assert!(
            elapsed < BUDGET,
            "{name}: took {elapsed:?} (budget {BUDGET:?}) — a blow-up like this \
             is how T12 presented before it was bounded"
        );
        checked += 1;
    }

    assert!(
        checked > 0,
        "no fuzz fixtures were exercised — this test would pass vacuously"
    );
}

fn record(out: &mut Vec<u8>, id: u16, body: &[u8]) {
    out.extend(id.to_le_bytes());
    out.extend((body.len() as u16).to_le_bytes());
    out.extend(body);
}

/// A BIFF8 workbook with one shared string of `length` letters, named by
/// `cells` cells.
fn one_string_many_cells(length: usize, cells: usize) -> Vec<u8> {
    let bof = |kind: u16| {
        let mut b = vec![0x00, 0x06];
        b.extend(kind.to_le_bytes());
        b.resize(16, 0);
        b
    };
    let mut book = Vec::new();
    record(&mut book, 0x0809, &bof(0x0005));
    let at = book.len() + 4;
    record(&mut book, 0x0085, b"\0\0\0\0\0\0\x01\0S");
    // The string runs on through CONTINUE records, each with its own flag byte.
    let mut sst = vec![1, 0, 0, 0, 1, 0, 0, 0];
    sst.extend((length as u16).to_le_bytes());
    sst.push(0);
    let first = length.min(8000);
    sst.resize(sst.len() + first, b'a');
    record(&mut book, 0x00FC, &sst);
    let mut left = length - first;
    while left > 0 {
        let n = left.min(8000);
        let mut more = vec![0];
        more.resize(1 + n, b'a');
        record(&mut book, 0x003C, &more);
        left -= n;
    }
    record(&mut book, 0x000A, &[]);
    let sheet = book.len() as u32;
    book[at..at + 4].copy_from_slice(&sheet.to_le_bytes());
    record(&mut book, 0x0809, &bof(0x0010));
    for i in 0..cells {
        let mut cell = ((i / 256) as u16).to_le_bytes().to_vec();
        cell.extend(((i % 256) as u16).to_le_bytes());
        cell.extend([0; 6]);
        record(&mut book, 0x00FD, &cell);
    }
    record(&mut book, 0x000A, &[]);

    let mut file = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).unwrap();
    std::io::Write::write_all(&mut file.create_stream("Workbook").unwrap(), &book).unwrap();
    file.flush().unwrap();
    file.into_inner().into_inner()
}

/// calamine gives every cell its own copy of a shared string, at open: 2 MB of
/// file below would take 13 GB.
#[test]
fn a_shared_string_named_by_many_cells_is_counted_before_opening() {
    let small = one_string_many_cells(20, 500);
    let chunks = chunks_rs::dispatch::get_chunks_from_bytes(&small, "a.xls", "default", 3, 1, 5, 3);
    assert!(!chunks.unwrap().is_empty());
    let large = one_string_many_cells(65_000, 200_000);
    for result in [
        chunks_rs::dispatch::get_chunks_from_bytes(&large, "a.xls", "default", 3, 1, 5, 3)
            .map(drop),
        chunks_rs::dispatch::get_markdown_from_bytes(&large, "a.xls").map(drop),
        chunks_rs::dispatch::get_json_from_bytes(&large, "a.xls").map(drop),
    ] {
        assert_eq!(
            result.unwrap_err().to_string(),
            "parse error: Refused: the cells' shared text comes to 13 GB; the limit is 1.6 GB"
        );
    }
}

/// A damaged column number: the sheet would be 65,000 columns wide.
#[test]
fn a_cell_past_the_last_column_of_the_format_is_refused() {
    let mut data = one_string_many_cells(20, 500);
    let cell = data
        .windows(4)
        .position(|w| w == [0xFD, 0x00, 0x0A, 0x00])
        .unwrap();
    data[cell + 6..cell + 8].copy_from_slice(&65_283u16.to_le_bytes());
    let error = chunks_rs::dispatch::get_chunks_from_bytes(&data, "a.xls", "default", 3, 1, 5, 3)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "parse error: Refused: a cell is in column 65284; an .xls sheet ends at column 256"
    );
}
