//! Damaged-file run: small real files from `../test_files`, damaged the same
//! way every time, through every chunk mode, Markdown, JSON and images.
//! Nothing may panic or take more than 10 seconds. Run one format at a time,
//! under a memory limit:
//!
//! `FMT=doc cargo test --release --test damaged_files -- --ignored --nocapture`
//!
//! `FILE=path` runs one file as it is; `CALL=json` limits the calls; `SAVE=path`
//! keeps the input of the case in progress.

use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use chunks_rs::dispatch as engine;

const MODES: [&str; 7] = [
    "default",
    "structural",
    "section",
    "semantic",
    "sentence",
    "sliding_window",
    "page_aware",
];

/// Every entry point on one input; returns what went wrong.
fn run(data: &[u8], name: &str, label: &str) -> Vec<String> {
    let mut found = Vec::new();
    let only = std::env::var("CALL").ok();
    let mut call = |what: &str, f: &dyn Fn() -> Option<String>| {
        if only.as_deref().is_some_and(|o| o != what) {
            return;
        }
        let start = Instant::now();
        let error = f();
        let secs = start.elapsed().as_secs_f64();
        if only.is_some() {
            println!("{what}: {secs:.2}s {}", error.as_deref().unwrap_or("ok"));
        }
        // "(parser panic)" is the clean error for a panic caught in calamine.
        let panicked = |e: &String| e.replace("(parser panic)", "").contains("panic");
        if error.as_ref().is_some_and(panicked) {
            found.push(format!("{label} {what}: {}", error.unwrap()));
        }
        if secs > 10.0 {
            found.push(format!("{label} {what}: {secs:.0}s"));
        }
    };
    for mode in MODES {
        call(mode, &|| {
            let r = engine::get_chunks_from_bytes(data, name, mode, 3, 1, 5, 3);
            r.err().map(|e| e.to_string())
        });
        call(&format!("{mode}+images"), &|| {
            let r = engine::get_chunks_with_images_from_bytes(data, name, mode, 3, 1, 5, 3);
            r.err().map(|e| e.to_string())
        });
    }
    call("markdown", &|| {
        let r = engine::get_markdown_from_bytes(data, name);
        r.err().map(|e| e.to_string())
    });
    call("markdown+images", &|| {
        let r = engine::get_markdown_with_images_from_bytes(data, name);
        r.err().map(|e| e.to_string())
    });
    call("json", &|| {
        let r = engine::get_json_from_bytes(data, name);
        r.err().map(|e| e.to_string())
    });
    found
}

fn files(dir: &Path, ext: &str, out: &mut Vec<(u64, PathBuf)>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, ext, out);
        } else if path.extension().is_some_and(|e| e == ext) {
            let size = path.metadata().map_or(0, |m| m.len());
            if (4_000..200_000).contains(&size) {
                out.push((size, path));
            }
        }
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }

    /// One way of damaging `data`, picked by `kind`.
    fn damage(&mut self, data: &[u8], kind: usize) -> Vec<u8> {
        let mut d = data.to_vec();
        match kind % 8 {
            k @ 0..=2 => {
                for _ in 0..[1, 8, 64][k] {
                    let at = self.below(d.len());
                    d[at] ^= 1 << self.below(8);
                }
            }
            3 => d.truncate(self.below(d.len())),
            4 => d.truncate(d.len() * 9 / 10),
            5 => {
                let n = 512.min(d.len() / 2);
                let (a, b) = (self.below(d.len() - n), self.below(d.len() - n));
                for i in 0..n {
                    d.swap(a + i, b + i);
                }
            }
            // A length or count field gone to the maximum.
            6 => {
                for _ in 0..4 {
                    let at = self.below(d.len().saturating_sub(4));
                    d[at..at + 4].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0x7F]);
                }
            }
            _ => {
                let at = self.below(d.len());
                let n = self.below(4096).min(d.len() - at);
                d[at..at + n].fill(0);
            }
        }
        d
    }
}

/// The package with one part damaged and zipped again, so that the damage
/// reaches the parser instead of failing the checksum.
fn damage_part(data: &[u8], random: &mut Random, kind: usize) -> Option<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(Cursor::new(data)).ok()?;
    let target = random.below(zip.len());
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..zip.len() {
        let mut part = zip.by_index(i).ok()?;
        let name = part.name().ok()?.into_owned();
        let mut body = Vec::new();
        part.read_to_end(&mut body).ok()?;
        if i == target && body.len() > 8 {
            body = random.damage(&body, kind);
        }
        out.start_file(name, zip::write::SimpleFileOptions::default())
            .ok()?;
        out.write_all(&body).ok()?;
    }
    Some(out.finish().ok()?.into_inner())
}

#[test]
#[ignore = "a long run over damaged files; see the top of this file"]
fn damaged_files() {
    if let Ok(file) = std::env::var("FILE") {
        let found = run(&std::fs::read(&file).unwrap(), &file, &file);
        assert!(found.is_empty(), "{found:#?}");
        return;
    }
    let ext = std::env::var("FMT").expect("FMT=<extension> or FILE=<path>");
    let mut all = Vec::new();
    files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../test_files"),
        &ext,
        &mut all,
    );
    all.sort();
    all.dedup_by_key(|f| f.0);
    assert!(!all.is_empty(), "no .{ext} fixtures");
    // Three spread over the sizes, the largest among them.
    let n = all.len();
    let mut picked = vec![n / 3, n * 2 / 3, n - 1];
    picked.dedup();
    let started = Instant::now();
    let (mut cases, mut found) = (0, Vec::new());
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    'rounds: for round in 0.. {
        for &i in &picked {
            let (_, path) = &all[i];
            let data = std::fs::read(path).unwrap();
            let file = path.file_name().unwrap().to_string_lossy();
            let damaged = match damage_part(&data, &mut random, round) {
                Some(d) if round % 2 == 1 => d,
                _ => random.damage(&data, round / 2),
            };
            println!("case {cases}: round {round} {file}");
            // What is running now, kept for when the run is killed.
            if let Ok(save) = std::env::var("SAVE") {
                std::fs::write(save, &damaged).unwrap();
            }
            found.extend(run(&damaged, &file, &format!("round {round} {file}")));
            cases += 1;
        }
        if round >= 4000 || started.elapsed().as_secs() > 40 {
            break 'rounds;
        }
    }
    println!("{ext}: {} files, {cases} cases", picked.len());
    assert!(found.is_empty(), "{found:#?}");
}
