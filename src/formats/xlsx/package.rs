//! A workbook's bytes, opened and checked once for everything that reads them.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::io::Cursor;
use std::ops::Deref;
use std::rc::Rc;

use zip::ZipArchive;

use super::common::{read_zip_entry, rels_targets, sheet_rids};
use super::grid::{check_xls, workbook_stream, CFB_MAGIC};
use super::repair::utf8_parts;
use crate::formats::zip_limits::check_workbook;

/// The file's bytes, or the UTF-8 copy made of them. Cheap to clone.
#[derive(Clone)]
pub(crate) struct Bytes<'a>(Rc<Cow<'a, [u8]>>);

impl Deref for Bytes<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl AsRef<[u8]> for Bytes<'_> {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// Cheap to clone: the directory is shared.
pub(super) type Zip<'a> = ZipArchive<Cursor<Bytes<'a>>>;

type Part = Option<Vec<u8>>;

pub(crate) struct Package<'a> {
    pub data: Bytes<'a>,
    pub ext: String,
    /// Read by calamine's `.xls` reader and no other.
    pub is_xls: bool,
    /// The workbook stream of an `.xls`.
    pub stream: Option<Rc<Vec<u8>>>,
    zip: Option<Zip<'a>>,
    workbook: OnceCell<(Part, Part)>,
    parts: OnceCell<Rc<SheetParts>>,
}

impl<'a> Package<'a> {
    /// Refuses a file too large to be read.
    pub fn new(data: &'a [u8], ext: &str) -> Result<Package<'a>, String> {
        Self::of(Cow::Borrowed(data), ext)
    }

    fn of(data: Cow<'a, [u8]>, ext: &str) -> Result<Package<'a>, String> {
        let compound = data.starts_with(CFB_MAGIC);
        let stream = compound.then(|| workbook_stream(&data)).flatten();
        // An `.xls` under another name is read as one too. An encrypted .xlsx
        // or .xlsb is a compound file as well, but has no workbook stream.
        let is_xls = compound && (stream.is_some() || ext == "xls");
        // An `.xls` is never unpacked, whatever zip it has inside.
        let mut data = Bytes(Rc::new(data));
        let mut zip = match is_xls {
            true => None,
            false => check_workbook(data.clone())?,
        };
        // No reader here takes UTF-16: such parts are rewritten for all of them.
        if let Some(utf8) = zip.clone().and_then(|zip| utf8_parts(zip, false)) {
            data = Bytes(Rc::new(Cow::Owned(utf8)));
            zip = check_workbook(data.clone())?;
        }
        if let Some(stream) = &stream {
            check_xls(stream)?;
        }
        Ok(Package {
            data,
            ext: ext.to_string(),
            is_xls,
            stream: stream.map(Rc::new),
            zip,
            workbook: OnceCell::new(),
            parts: OnceCell::new(),
        })
    }

    /// The workbook again with every XML part valid UTF-8; `None` when all
    /// are already. For a reader that has failed: it reads every part.
    pub fn lossy(&self) -> Option<Package<'static>> {
        let utf8 = utf8_parts(self.zip()?, true)?;
        Package::of(Cow::Owned(utf8), &self.ext).ok()
    }

    /// The zip file, its size already checked.
    pub fn zip(&self) -> Option<Zip<'a>> {
        self.zip.clone()
    }

    /// `xl/workbook.xml` and its relationships.
    pub fn workbook_parts(&self) -> &(Part, Part) {
        self.workbook.get_or_init(|| {
            let Some(mut zip) = self.zip() else {
                return (None, None);
            };
            let mut read = |name| read_zip_entry(&mut zip, name).ok().flatten();
            (read("xl/workbook.xml"), read("xl/_rels/workbook.xml.rels"))
        })
    }

    pub fn parts(&self) -> Rc<SheetParts> {
        self.parts
            .get_or_init(|| {
                Rc::new(match self.workbook_parts() {
                    (Some(workbook), Some(rels)) => SheetParts::of(workbook, rels),
                    _ => SheetParts::default(),
                })
            })
            .clone()
    }

    /// See [`SheetParts::get`].
    pub fn sheet_part(&self, name: &str) -> Option<&str> {
        self.parts();
        self.parts.get()?.get(name)
    }
}

/// The part each sheet is in (see `common::resolve_sheet_part`).
#[derive(Default)]
pub(crate) struct SheetParts(HashMap<String, String>);

impl SheetParts {
    pub fn of(workbook: &[u8], rels: &[u8]) -> SheetParts {
        let targets = rels_targets(rels);
        let part = |(name, rid): (String, String)| {
            let target = targets.get(&rid)?;
            let target = target.trim_start_matches('/').trim_start_matches("xl/");
            Some((name, target.to_string()))
        };
        SheetParts(sheet_rids(workbook).into_iter().filter_map(part).collect())
    }

    /// Every sheet's part.
    pub fn all(&self) -> impl Iterator<Item = &String> {
        self.0.values()
    }

    /// Without the `xl/` prefix; `None` when the workbook does not say.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_takes_the_first_entry_with_an_id_and_the_first_target() {
        let workbook = br#"<sheets><sheet name="a" r:id=""/><sheet name="a" r:id="r2"/>
            <sheet name="a" r:id="r1"/><x:sheet name="b&amp;c" r:id="r1"/>
            <sheet name="lost" r:id="r9"/><broken></sheets><sheet name="late" r:id="r1"/>"#;
        let rels = br#"<Relationships><Relationship Id="r2" Target=""/>
            <Relationship Id="r2" Target="/xl/worksheets/sheet7.xml"/>
            <Relationship Id="r2" Target="no.xml"/><Relationship Id="r1" Target="one.xml"/>"#;
        let parts = SheetParts::of(workbook, rels);
        assert_eq!(parts.get("a"), Some("worksheets/sheet7.xml"));
        assert_eq!(parts.get("b&c"), Some("one.xml"));
        assert_eq!(parts.get("lost"), None);
        // Reading stops at the broken tag.
        assert_eq!(parts.get("late"), None);
    }

    #[test]
    fn an_xls_is_not_opened_as_the_zip_inside_it() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("a.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        let mut data = CFB_MAGIC.to_vec();
        data.extend(zip.finish().unwrap().into_inner());
        assert!(Package::new(&data, "xls").unwrap().zip().is_none());
        // Under another name, without a workbook stream, it is still checked.
        assert!(Package::new(&data, "xlsx").unwrap().zip().is_some());
    }
}
