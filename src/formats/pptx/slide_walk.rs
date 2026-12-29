//! The ONE slide walker. Every PPTX output reads a slide through it: the
//! chunk modes (`slide_xml::parse_slide_xml` → `SlideContent`), markdown
//! (`md_slide_parse::parse_slide_for_markdown` → `SlideMarkdownContent`),
//! notes, and the JSON document.
//!
//! It records what the slide holds and decides nothing about rendering:
//! shapes with their paragraphs and runs, tables with their merge marks,
//! pictures, the background picture, and the pointers to SmartArt and chart
//! parts. The two derivations apply today's rules on top of it.
//!
//! What it replaced: two hand-written walkers over the same XML, which agreed
//! on every word of all 535 fixture slides but had already disagreed three
//! times (CDATA, start-form chart pointers, the entity space before `&amp;`),
//! each found only after a user-visible difference.

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use crate::entities::read_event_folding_entities;

/// A text run, its `<a:t>` text VERBATIM. Runs are joined verbatim too and
/// rendered once per paragraph (`ooxml_runs`): space-joining them put a space
/// inside every word split across formatting runs. Text outside any
/// `<a:r>` (a field's cached value) and a line break (`<a:br/>`, one space)
/// are runs with no formatting.
#[derive(Debug, Clone, Default)]
pub(super) struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    /// `r:id` of the run's `<a:hlinkClick>`.
    pub link_rid: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Para {
    pub runs: Vec<Run>,
    /// `<a:pPr lvl>`, 0-based.
    pub level: u8,
    pub has_bullet: bool,
    pub numbered: bool,
    /// `<a:buNone/>`: the author turned the bullet off.
    pub explicit_none: bool,
    /// `<a:buAutoNum>`: its type and start, until the body is numbered.
    pub auto: Option<(String, u32)>,
    /// The number the slide shows, and its count.
    pub marker: Option<String>,
    pub number: Option<u32>,
}

impl Para {
    /// The paragraph's plain text: runs joined verbatim, repeated spaces
    /// collapsed, edges trimmed.
    pub fn plain(&self) -> String {
        crate::formats::ooxml_runs::plain(
            &self
                .runs
                .iter()
                .map(|r| r.text.as_str())
                .collect::<String>(),
        )
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct Cell {
    /// The cell's paragraphs (each its text verbatim, collapsed and trimmed),
    /// joined by one space.
    pub text: String,
    pub grid_span: u32,
    pub row_span: u32,
    /// Covered by the cell to its left / above (`hMerge` / `vMerge`).
    pub h_merge: bool,
    pub v_merge: bool,
}

#[derive(Debug, Clone)]
pub(super) enum Item {
    /// A `<p:sp>`; `is_title` from its placeholder (`title` / `ctrTitle` /
    /// `subTitle`, or untyped `idx="0"`).
    Shape {
        is_title: bool,
        paras: Vec<Para>,
        hidden: bool,
    },
    /// A `<a:tbl>`; `first_row` = `<a:tblPr firstRow="1">`.
    Table {
        rows: Vec<Vec<Cell>>,
        first_row: bool,
        hidden: bool,
    },
    /// A `<p:pic>`. A self-closing `<p:pic/>` has neither.
    Picture {
        alt: Option<String>,
        rid: Option<String>,
    },
    /// The slide background's picture (`<p:bg>…<a:blip r:embed>`).
    Background { rid: String },
}

#[derive(Debug, Clone, Default)]
pub(super) struct Walked {
    pub items: Vec<Item>,
    pub diagram_rids: Vec<String>,
    pub chart_rids: Vec<String>,
    /// Those of `diagram_rids` and `chart_rids` whose frame is hidden.
    pub hidden_rids: Vec<String>,
    /// `<p:sld show="0">`: hidden from the slide show.
    pub hidden: bool,
}

/// PowerPoint's own limit on a table's columns, and so on a span.
pub(super) const MAX_COLUMNS: u32 = 75;

fn local(name: &[u8]) -> &[u8] {
    name.rsplit(|b| *b == b':').next().unwrap_or(name)
}

fn attr(e: &BytesStart, want: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| local(a.key.as_ref()) == want)
        .map(|a| String::from_utf8_lossy(a.value.as_ref()).trim().to_string())
}

/// Elements whose own `cNvPr` says whether they are hidden.
fn holds_cnvpr(name: &[u8]) -> bool {
    matches!(name, b"sp" | b"graphicFrame" | b"grpSp" | b"cxnSp")
}

fn truthy(v: &str) -> bool {
    let v = v.to_ascii_lowercase();
    v == "1" || v == "true"
}

/// The picture's alt text: `descr`, else `title`. Never `name`, which is the
/// automatic "Picture 3".
fn picture_alt(e: &BytesStart) -> Option<String> {
    let mut descr = None;
    let mut title = None;
    for a in e.attributes().flatten() {
        let v = super::md_blocks::collapse_ws(&crate::entities::decode_attr(&a));
        if v.is_empty() {
            continue;
        }
        match local(a.key.as_ref()) {
            b"descr" => descr = Some(v),
            b"title" => title = Some(v),
            _ => {}
        }
    }
    descr.or(title)
}

#[derive(Default)]
struct State {
    sp_depth: i32,
    /// For each open shape, frame or group: it or one around it is hidden.
    hidden: Vec<bool>,
    sp_is_title: bool,
    sp_ph_checked: bool,
    shape_paras: Vec<Para>,
    in_txbody: bool,
    para: Option<Para>,
    in_ppr: bool,
    run: Option<Run>,
    in_t: bool,
    t_buf: String,
    in_chrome_fld: bool,
    in_pic: bool,
    pic_alt: Option<String>,
    pic_rid: Option<String>,
    in_bg: bool,
    bg_rid: Option<String>,
    in_tbl: bool,
    first_row: bool,
    rows: Vec<Vec<Cell>>,
    row: Vec<Cell>,
    cell: Option<Cell>,
    cell_paras: Vec<String>,
    in_tc_body: bool,
    tc_para: Option<String>,
    in_tc_t: bool,
    tc_t_buf: String,
    /// How much readable content has been seen; decides which branch of an
    /// `mc:AlternateContent` stands.
    read: usize,
}

impl State {
    fn is_hidden(&self) -> bool {
        self.hidden.last() == Some(&true)
    }

    /// Shared by `Start` and `Empty`: elements whose meaning is in their
    /// attributes.
    fn attributes(&mut self, name: &[u8], e: &BytesStart, w: &mut Walked) {
        match name {
            b"sld" => {
                w.hidden =
                    attr(e, b"show").is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("false"))
            }
            b"chart" => {
                if let Some(rid) = attr(e, b"id").filter(|v| !v.is_empty()) {
                    // The newer `cx:` charts are not read: their picture is.
                    self.read += usize::from(!e.name().as_ref().starts_with(b"cx:"));
                    if self.is_hidden() {
                        w.hidden_rids.push(rid.clone());
                    }
                    w.chart_rids.push(rid);
                }
            }
            b"relIds" => {
                if let Some(rid) = attr(e, b"dm").filter(|v| !v.is_empty()) {
                    self.read += 1;
                    if self.is_hidden() {
                        w.hidden_rids.push(rid.clone());
                    }
                    w.diagram_rids.push(rid);
                }
            }
            b"ph" if self.sp_depth > 0 && !self.sp_ph_checked => {
                self.sp_ph_checked = true;
                if let Some(t) = attr(e, b"type") {
                    self.sp_is_title = matches!(
                        t.to_ascii_lowercase().as_str(),
                        "title" | "ctrtitle" | "subtitle"
                    );
                } else if attr(e, b"idx").as_deref() == Some("0") {
                    self.sp_is_title = true;
                }
            }
            b"pPr" => {
                if let Some(p) = self.para.as_mut() {
                    p.level = attr(e, b"lvl").and_then(|v| v.parse().ok()).unwrap_or(0);
                }
            }
            b"buChar" | b"buAutoNum" | b"buNone" if self.in_ppr => {
                if let Some(p) = self.para.as_mut() {
                    p.has_bullet = name != b"buNone";
                    p.numbered = name == b"buAutoNum";
                    p.explicit_none |= name == b"buNone";
                    p.auto = p.numbered.then(|| {
                        let start = attr(e, b"startAt").and_then(|v| v.parse().ok());
                        (attr(e, b"type").unwrap_or_default(), start.unwrap_or(1))
                    });
                }
            }
            b"rPr" => {
                if let Some(r) = self.run.as_mut() {
                    r.bold = attr(e, b"b").is_some_and(|v| truthy(&v));
                    r.italic = attr(e, b"i").is_some_and(|v| truthy(&v));
                }
            }
            b"hlinkClick" => {
                if let Some(r) = self.run.as_mut() {
                    r.link_rid = attr(e, b"id").filter(|v| !v.is_empty());
                }
            }
            b"cNvPr" => {
                // The slide's own tree has one too, outside every shape.
                // A picture is not text: hiding it marks nothing.
                if self.in_pic {
                    self.pic_alt = picture_alt(e);
                } else if let Some(top) = self.hidden.last_mut() {
                    *top |= attr(e, b"hidden").is_some_and(|v| truthy(&v));
                }
            }
            b"blip" if self.in_pic => {
                if let Some(rid) = attr(e, b"embed").filter(|v| !v.is_empty()) {
                    self.read += 1;
                    self.pic_rid = Some(rid);
                }
            }
            b"blip" if self.in_bg => {
                if let Some(rid) = attr(e, b"embed").filter(|v| !v.is_empty()) {
                    self.read += 1;
                    self.bg_rid = Some(rid);
                }
            }
            b"tblPr" if self.in_tbl => {
                self.first_row = attr(e, b"firstRow").is_some_and(|v| v == "1")
            }
            b"fld" => {
                if let Some(t) = attr(e, b"type").map(|t| t.to_ascii_lowercase()) {
                    if t == "slidenum" || t == "ftr" || t.starts_with("datetime") {
                        self.in_chrome_fld = true;
                    }
                }
            }
            _ => {}
        }
    }

    fn start(&mut self, name: &[u8], e: &BytesStart, w: &mut Walked) {
        if holds_cnvpr(name) {
            self.hidden.push(self.is_hidden());
        }
        match name {
            b"sp" => {
                self.sp_depth += 1;
                if self.sp_depth == 1 {
                    self.sp_is_title = false;
                    self.sp_ph_checked = false;
                    self.shape_paras.clear();
                }
            }
            b"txBody" if self.cell.is_some() => self.in_tc_body = true,
            b"txBody" if self.sp_depth > 0 && !self.in_tbl => self.in_txbody = true,
            b"p" if self.in_txbody => self.para = Some(Para::default()),
            b"p" if self.in_tc_body => self.tc_para = Some(String::new()),
            b"pPr" if self.para.is_some() => {
                self.in_ppr = true;
                self.attributes(name, e, w);
            }
            b"r" if self.para.is_some() => self.run = Some(Run::default()),
            b"t" if self.para.is_some() && self.tc_para.is_none() && !self.in_chrome_fld => {
                self.in_t = true;
                self.t_buf.clear();
            }
            b"t" if self.tc_para.is_some() && !self.in_chrome_fld => {
                self.in_tc_t = true;
                self.tc_t_buf.clear();
            }
            b"pic" => {
                self.in_pic = true;
                self.pic_alt = None;
                self.pic_rid = None;
            }
            b"bg" => {
                self.in_bg = true;
                self.bg_rid = None;
            }
            b"tbl" => {
                self.in_tbl = true;
                self.first_row = false;
                self.rows.clear();
            }
            b"tr" if self.in_tbl => self.row.clear(),
            b"tc" if self.in_tbl => {
                let n = |k: &[u8]| attr(e, k).and_then(|v| v.parse().ok()).unwrap_or(1);
                self.cell = Some(Cell {
                    grid_span: n(b"gridSpan").min(MAX_COLUMNS),
                    row_span: n(b"rowSpan"),
                    h_merge: attr(e, b"hMerge").is_some_and(|v| truthy(&v)),
                    v_merge: attr(e, b"vMerge").is_some_and(|v| truthy(&v)),
                    ..Cell::default()
                });
                self.cell_paras.clear();
            }
            _ => self.attributes(name, e, w),
        }
    }

    fn empty(&mut self, name: &[u8], e: &BytesStart, w: &mut Walked) {
        match name {
            // A self-closing picture is still a picture slot.
            b"pic" => {
                self.in_pic = false;
                w.items.push(Item::Picture {
                    alt: None,
                    rid: None,
                });
            }
            // A line break reads as one space, as it always has.
            b"br" => {
                if let Some(p) = self.tc_para.as_mut() {
                    p.push(' ');
                } else if let Some(p) = self.para.as_mut() {
                    p.runs.push(Run {
                        text: " ".into(),
                        ..Run::default()
                    });
                }
            }
            // A self-closing field has no `</a:fld>` to switch chrome off again.
            b"fld" => {}
            _ => self.attributes(name, e, w),
        }
    }

    fn in_paragraph(&self) -> bool {
        self.para.is_some() || self.tc_para.is_some()
    }

    /// An equation, as a run of its own.
    fn math(&mut self, text: String) {
        self.read += 1;
        if let Some(p) = self.tc_para.as_mut() {
            p.push_str(&text);
        } else if let Some(p) = self.para.as_mut() {
            p.runs.push(Run {
                text,
                ..Run::default()
            });
        }
    }

    fn text(&mut self, s: &str) {
        if (self.in_t || self.in_tc_t) && !s.is_empty() {
            self.read += 1;
        }
        if self.in_t {
            self.t_buf.push_str(s);
        }
        if self.in_tc_t {
            self.tc_t_buf.push_str(s);
        }
    }

    fn end(&mut self, name: &[u8], w: &mut Walked) {
        if name == b"fld" {
            self.in_chrome_fld = false;
        }
        match name {
            b"t" if self.in_t => {
                self.in_t = false;
                let piece = std::mem::take(&mut self.t_buf);
                let piece = crate::list_number::own_text(&piece).into_owned();
                match (self.run.as_mut(), self.para.as_mut()) {
                    (Some(r), _) => r.text.push_str(&piece),
                    // Outside any run (a field's value): a run of its own.
                    (None, Some(p)) if !piece.is_empty() => p.runs.push(Run {
                        text: piece,
                        ..Run::default()
                    }),
                    _ => {}
                }
            }
            b"t" if self.in_tc_t => {
                self.in_tc_t = false;
                let piece = std::mem::take(&mut self.tc_t_buf);
                if let Some(p) = self.tc_para.as_mut() {
                    p.push_str(&piece);
                }
            }
            b"r" if self.run.is_some() => {
                let r = self.run.take().expect("checked");
                if let (false, Some(p)) = (r.text.is_empty(), self.para.as_mut()) {
                    p.runs.push(r);
                }
            }
            b"pPr" => self.in_ppr = false,
            b"p" if self.para.is_some() => {
                let p = self.para.take().expect("checked");
                if !p.plain().is_empty() {
                    self.shape_paras.push(p);
                }
            }
            b"p" if self.tc_para.is_some() => {
                let t = crate::formats::ooxml_runs::plain(&self.tc_para.take().expect("checked"));
                if !t.is_empty() {
                    self.cell_paras.push(t);
                }
            }
            b"txBody" if self.in_tc_body => self.in_tc_body = false,
            b"txBody" if self.in_txbody => self.in_txbody = false,
            b"sp" if self.sp_depth > 0 => {
                self.sp_depth -= 1;
                if self.sp_depth == 0 {
                    // Headings are not numbered.
                    if !self.sp_is_title {
                        super::autonum::number(&mut self.shape_paras);
                    }
                    w.items.push(Item::Shape {
                        is_title: self.sp_is_title,
                        paras: std::mem::take(&mut self.shape_paras),
                        hidden: self.is_hidden(),
                    });
                    self.sp_is_title = false;
                    self.sp_ph_checked = false;
                }
            }
            b"pic" if self.in_pic => {
                self.in_pic = false;
                w.items.push(Item::Picture {
                    alt: self.pic_alt.take(),
                    rid: self.pic_rid.take(),
                });
            }
            b"bg" if self.in_bg => {
                self.in_bg = false;
                if let Some(rid) = self.bg_rid.take() {
                    w.items.push(Item::Background { rid });
                }
            }
            b"tc" if self.cell.is_some() => {
                let mut c = self.cell.take().expect("checked");
                c.text = self.cell_paras.join(" ").trim().to_string();
                self.cell_paras.clear();
                self.row.push(c);
            }
            b"tr" if self.in_tbl => {
                if !self.row.is_empty() {
                    self.rows.push(std::mem::take(&mut self.row));
                }
            }
            b"tbl" if self.in_tbl => {
                self.in_tbl = false;
                w.items.push(Item::Table {
                    rows: std::mem::take(&mut self.rows),
                    first_row: self.first_row,
                    hidden: self.is_hidden(),
                });
            }
            _ => {}
        }
        if holds_cnvpr(name) {
            self.hidden.pop();
        }
    }
}

pub(super) fn walk(xml: &[u8]) -> Result<Walked, String> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut st = State::default();
    let mut w = Walked::default();
    // `st.read` as each open `mc:AlternateContent` was entered.
    let mut alternates: Vec<usize> = Vec::new();
    loop {
        let mut spill = String::new();
        let mut is_entity = false;
        match read_event_folding_entities!(reader, &mut buf, &mut spill, &mut is_entity) {
            Ok(Event::Start(ref e))
                if local(e.name().as_ref()) == b"oMath" && st.in_paragraph() =>
            {
                st.math(crate::formats::omml::linear(&mut reader)?);
            }
            Ok(Event::Start(ref e)) => match local(e.name().as_ref()) {
                b"AlternateContent" => alternates.push(st.read),
                // A later branch says the same thing again: take it only when
                // the earlier ones held nothing we can read.
                b"Choice" | b"Fallback" if alternates.last().is_some_and(|&n| n != st.read) => {
                    let mut skipped = Vec::new();
                    reader
                        .read_to_end_into(e.name(), &mut skipped)
                        .map_err(|e| format!("XML parse error in slide: {e}"))?;
                }
                name => st.start(name, e, &mut w),
            },
            Ok(Event::Empty(ref e)) => st.empty(local(e.name().as_ref()), e, &mut w),
            // One `<a:t>` arrives as several events around entity references;
            // concatenate verbatim, trim once at `</a:t>`.
            Ok(Event::Text(ref e)) => st.text(&e.decode().unwrap_or_default()),
            Ok(Event::CData(ref e)) => st.text(&String::from_utf8_lossy(e.as_ref())),
            Ok(Event::End(ref e)) => match local(e.name().as_ref()) {
                b"AlternateContent" => {
                    alternates.pop();
                }
                name => st.end(name, &mut w),
            },
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("XML parse error in slide: {e}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(w)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    const SLIDE: &[u8] = br#"<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree><p:sp><p:txBody>
      <a:p><a:r><a:rPr b="1"/><a:t>Ki</a:t></a:r><a:r><a:rPr b="1"/><a:t>-Yung</a:t></a:r><a:r><a:t> Ahn</a:t></a:r><a:r><a:t>, Barry</a:t></a:r></a:p>
      <a:p><a:r><a:t>line one</a:t></a:r><a:br/><a:r><a:t>line two</a:t></a:r></a:p>
    </p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;

    #[test]
    fn an_equation_reads_in_linear_form() {
        let xml = br#"<p:sld xmlns:p="p" xmlns:a="a" xmlns:m="m"><p:cSld><p:spTree><p:sp><p:txBody>
          <a:p><a:r><a:t>Rate </a:t></a:r><m:oMath><m:f><m:num><m:r><a:rPr/><m:t>p-v</m:t></m:r></m:num><m:den><m:r><m:t>dg</m:t></m:r></m:den></m:f></m:oMath></a:p>
        </p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let s = super::super::slide_xml::parse_slide_xml(xml).unwrap();
        assert_eq!(s.body_paragraphs, ["Rate (p-v)/dg"]);
    }

    /// G31: runs join verbatim — a word split across formatting runs keeps
    /// no phantom space, and a line break still reads as one space.
    #[test]
    fn runs_join_verbatim_and_a_break_is_a_space() {
        let s = super::super::slide_xml::parse_slide_xml(SLIDE).unwrap();
        assert_eq!(s.body_paragraphs, ["Ki-Yung Ahn, Barry\nline one line two"]);
    }

    /// Markdown merges adjacent runs with the same emphasis before marking.
    #[test]
    fn emphasis_wraps_merged_runs() {
        let md = super::super::md_slide_parse::markdown_of(
            &super::walk(SLIDE).unwrap(),
            &HashMap::new(),
        );
        let texts: Vec<&str> = md.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["**Ki-Yung** Ahn, Barry", "line one line two"]);
    }
}
