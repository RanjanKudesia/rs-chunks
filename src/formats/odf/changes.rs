//! Tracked changes. `text:tracked-changes`, ahead of the body, holds who
//! changed what and the deleted text; the body marks where with `text:change`
//! (a deletion) and `text:change-start` / `-end` (an insertion).

use std::collections::HashMap;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use super::text::{attr, collapse_ws, decode_entities, local};
use crate::document::Revision;
use crate::entities::read_event_folding_entities;

/// Cap on the text reported for all changes together.
const MAX_REVISION_BYTES: usize = 10 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Changes {
    /// `changed-region` id -> its insertion or deletion, until the body
    /// reaches it.
    declared: HashMap<String, Revision>,
    /// The changes the body has reached, in order, each with the markdown
    /// block it sits in.
    pub(super) found: Vec<(Revision, Option<usize>)>,
    /// Insertions whose `change-end` is still to come.
    open: Vec<(String, usize)>,
    /// Changes in the block being read.
    pending: Vec<usize>,
    bytes: usize,
}

impl Changes {
    /// Read `text:tracked-changes`, its start tag already consumed.
    pub(super) fn declare(&mut self, reader: &mut Reader<&[u8]>) -> Result<(), String> {
        let (mut id, mut region) = (String::new(), Revision::default());
        let (mut in_info, mut field) = (false, String::new());
        let mut depth = 0usize;
        let mut buf = Vec::new();
        loop {
            let mut spill = String::new();
            match read_event_folding_entities!(reader, &mut buf, &mut spill) {
                Ok(Event::Start(e)) => {
                    depth += 1;
                    match local(e.name().as_ref()) {
                        b"changed-region" => {
                            id = region_id(&e);
                            region = Revision::default();
                        }
                        b"insertion" => region.kind = "inserted".into(),
                        b"deletion" => region.kind = "deleted".into(),
                        b"change-info" => in_info = true,
                        name => field = String::from_utf8_lossy(name).into_owned(),
                    }
                }
                Ok(Event::Empty(e)) if !in_info => match local(e.name().as_ref()) {
                    b"tab" | b"s" => region.text.push(' '),
                    b"line-break" => region.text.push('\n'),
                    _ => {}
                },
                Ok(Event::Text(t)) => {
                    let text = decode_entities(&t.decode().unwrap_or_default());
                    if !in_info {
                        region.text.push_str(&text);
                    } else if field == "creator" {
                        region.author.get_or_insert_default().push_str(&text);
                    } else if field == "date" {
                        region.date.get_or_insert_default().push_str(&text);
                    }
                }
                Ok(Event::End(e)) => {
                    if depth == 0 {
                        return Ok(());
                    }
                    depth -= 1;
                    match local(e.name().as_ref()) {
                        b"change-info" => in_info = false,
                        b"p" | b"h" if !in_info => region.text.push('\n'),
                        // Formatting changes have no kind and are not listed.
                        b"changed-region" if !region.kind.is_empty() => {
                            self.declared
                                .insert(std::mem::take(&mut id), std::mem::take(&mut region));
                        }
                        name if name == field.as_bytes() => field.clear(),
                        _ => {}
                    }
                }
                Ok(Event::Eof) => return Err("ODF content.xml ends in tracked changes".into()),
                Err(e) => return Err(format!("ODF content.xml is malformed: {e}")),
                _ => {}
            }
            buf.clear();
        }
    }

    /// A `text:change`, `change-start` or `change-end` in the body.
    pub(super) fn mark(&mut self, name: &[u8], e: &BytesStart) {
        let Some(id) = attr(e, b"text:change-id") else {
            return;
        };
        if name == b"change-end" {
            self.open.retain(|(open, _)| *open != id);
        } else if let Some(r) = self.declared.remove(&id) {
            if name == b"change-start" {
                self.open.push((id, self.found.len()));
            }
            self.pending.push(self.found.len());
            self.found.push((r, None));
        }
    }

    /// Body text, which an open insertion also reports.
    pub(super) fn text(&mut self, s: &str) {
        for &(_, i) in &self.open {
            if self.bytes + s.len() > MAX_REVISION_BYTES {
                return;
            }
            self.bytes += s.len();
            self.found[i].0.text.push_str(s);
        }
    }

    /// The block being read became markdown block `at`, or nothing.
    pub(super) fn close_block(&mut self, at: Option<usize>) {
        for i in self.pending.drain(..) {
            self.found[i].1 = at;
        }
        self.text("\n");
    }

    /// The changes, their text tidied; those with none are dropped.
    pub(super) fn finish(self) -> Vec<(Revision, Option<usize>)> {
        let mut found = self.found;
        for (r, _) in &mut found {
            let lines: Vec<String> = r.text.split('\n').map(collapse_ws).collect();
            r.text = lines.join("\n").trim().to_string();
        }
        found.retain(|(r, _)| !r.text.is_empty());
        found
    }
}

/// `xml:id`, or the older `text:id`.
fn region_id(e: &BytesStart) -> String {
    attr(e, b"text:id").unwrap_or_default()
}
