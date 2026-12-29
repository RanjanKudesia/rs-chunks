//! How much a zip-based file may unpack to.
//!
//! A few kilobytes of zip can hold gigabytes. The central directory lists the
//! unpacked size of every part, so the total is checked when the file is
//! opened, before anything is read; and the `zip` crate stops a part read with
//! an error at its listed size, so a size that lies cannot get past the check.
//! Every archive is opened through here.

use std::collections::HashMap;
use std::io::{Cursor, Read, Seek};

use zip::ZipArchive;

/// All parts of a file together.
const MAX_UNPACKED: u64 = 1_000_000_000;
/// The XML of a document, deck or book, which costs up to 70 times its size
/// once it is text and blocks. The most in 260 real files is 15 MB. Workbooks
/// have no such limit of their own: a sheet is read cell by cell, under the
/// grid's budget.
pub(crate) const MAX_XML: u64 = 128_000_000;

/// Open a document, deck or book. `invalid` introduces the message for bytes
/// that are not a zip file at all.
pub(crate) fn open<R: Read + Seek>(reader: R, invalid: &str) -> Result<ZipArchive<R>, String> {
    open_within(reader, invalid, MAX_UNPACKED, MAX_XML)
}

/// Open a workbook, or a file that may be one.
pub(crate) fn open_workbook<R: Read + Seek>(
    reader: R,
    invalid: &str,
) -> Result<ZipArchive<R>, String> {
    open_within(reader, invalid, MAX_UNPACKED, u64::MAX)
}

/// The workbook check for a file handed to calamine. Bytes that are not a zip
/// file pass: calamine says what is wrong with them.
pub(crate) fn check_workbook(data: &[u8]) -> Result<(), String> {
    match ZipArchive::new(Cursor::new(data)) {
        Ok(mut archive) => within(&mut archive, MAX_UNPACKED, u64::MAX),
        Err(_) => Ok(()),
    }
}

fn open_within<R: Read + Seek>(
    reader: R,
    invalid: &str,
    max_total: u64,
    max_xml: u64,
) -> Result<ZipArchive<R>, String> {
    let mut archive = ZipArchive::new(reader).map_err(|e| format!("{invalid}: {e}"))?;
    within(&mut archive, max_total, max_xml)?;
    Ok(archive)
}

fn within<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    max_total: u64,
    max_xml: u64,
) -> Result<(), String> {
    let (mut total, mut xml) = (0u64, 0u64);
    for i in 0..archive.len() {
        // An entry that cannot be opened here cannot be read later either.
        let Ok(part) = archive.by_index_raw(i) else {
            continue;
        };
        total = total.saturating_add(part.size());
        if !part.name().is_ok_and(|n| is_binary(&n)) {
            xml = xml.saturating_add(part.size());
        }
    }
    let refused = |what: &str, size: u64, limit: u64| {
        Err(format!(
            "Refused: {what} to {}; the limit is {}",
            bytes(size),
            bytes(limit)
        ))
    };
    if total > max_total {
        return refused("the file unpacks", total, max_total);
    }
    if xml > max_xml {
        return refused("the file's XML unpacks", xml, max_xml);
    }
    Ok(())
}

/// To be called before a part whose name the file chose is read as XML. One
/// named like a picture is not in the XML total `open` checks, so XML is not
/// read from it.
pub(crate) fn check_xml_name(name: &str) -> Result<(), String> {
    if is_binary(name) {
        return Err(format!(
            "Refused: '{name}' is named like a binary file and is used as XML"
        ));
    }
    Ok(())
}

/// Pictures, media, fonts and embedded files: by name, what is never parsed as
/// the document's XML.
fn is_binary(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    [
        "png", "jpg", "jpeg", "gif", "bmp", "tif", "tiff", "emf", "wmf", "wdp", "webp", "mp3",
        "mp4", "m4a", "m4v", "mov", "avi", "wmv", "wav", "mpg", "mpeg", "ttf", "otf", "woff",
        "woff2", "odttf", "bin", "xlsx", "docx", "pptx", "pdf", "zip",
    ]
    .contains(&ext.as_str())
}

/// The pictures already read from one archive. A document can place a picture
/// any number of times; its part is unpacked once.
#[derive(Default)]
pub(crate) struct Pictures(HashMap<String, Option<String>>);

impl Pictures {
    /// The name the picture at `path` is published under, adding its bytes to
    /// `out` the first time. `None` when the part cannot be read or is of a
    /// type that is not extracted.
    pub(crate) fn name<R: Read + Seek>(
        &mut self,
        archive: &mut ZipArchive<R>,
        path: &str,
        out: &mut crate::chunk::ExtractedImages,
    ) -> Option<String> {
        if let Some(known) = self.0.get(path) {
            return known.clone();
        }
        let mut read = || {
            let mut data = Vec::new();
            archive.by_name(path).ok()?.read_to_end(&mut data).ok()?;
            let name = crate::image_naming::name_for_path(&data, path)?;
            if !out.iter().any(|(n, _)| n == &name) {
                out.push((name.clone(), data));
            }
            Some(name)
        };
        let name = read();
        self.0.insert(path.to_string(), name.clone());
        name
    }
}

pub(crate) fn bytes(n: u64) -> String {
    let (unit, name) = if n >= 1_000_000_000 {
        (1e9, "GB")
    } else {
        (1e6, "MB")
    };
    let text = format!("{:.1}", n as f64 / unit);
    format!("{} {name}", text.trim_end_matches(".0"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_of(parts: &[(&str, usize)]) -> Vec<u8> {
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, size) in parts {
            out.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            out.write_all(&vec![0; *size]).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    fn open(data: &[u8]) -> Result<(), String> {
        open_within(Cursor::new(data), "not a zip", 3_000_000, 1_000_000).map(drop)
    }

    #[test]
    fn a_file_under_the_limits_opens_and_one_over_is_refused() {
        open(&zip_of(&[("a.xml", 1_000_000), ("b.png", 2_000_000)])).unwrap();
        assert_eq!(
            open(&zip_of(&[("a.png", 1_500_000), ("b.png", 1_600_000)])).unwrap_err(),
            "Refused: the file unpacks to 3.1 MB; the limit is 3 MB"
        );
        // Small parts add up.
        assert_eq!(
            open(&zip_of(&[("a.xml", 600_000), ("b.rels", 600_000)])).unwrap_err(),
            "Refused: the file's XML unpacks to 1.2 MB; the limit is 1 MB"
        );
    }

    #[test]
    fn a_part_longer_than_listed_stops_at_the_listed_size() {
        let mut data = zip_of(&[("a.xml", 500_000)]);
        // The size in the central directory, 24 bytes into its entry.
        let at = data.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap() + 24;
        data[at..at + 4].copy_from_slice(&10u32.to_le_bytes());
        let mut archive = open_within(Cursor::new(&data), "not a zip", 1_000, 1_000).unwrap();
        let mut read = Vec::new();
        let error = archive.by_index(0).unwrap().read_to_end(&mut read);
        assert!(error.is_err());
        assert!(read.len() < 100_000, "read {} bytes", read.len());
    }
}
