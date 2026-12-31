//! The canonical streaming walker over `word/document.xml`.

use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read};

use quick_xml::events::Event;
use quick_xml::Reader;

use crate::entities::read_event_folding_entities;

use crate::document::Revision;
use crate::formats::omml;
use crate::shared::{repeated, MAX_NESTED_TABLES, MAX_REPEATED_BYTES};

use super::block_model::{Chart, DocxBlock, DocxBlockKind};
use super::harvest::{harvest_blip_embed, harvest_image_alt, harvest_note_id};
use super::para_state::ParaState;
use super::rich::{
    coalesce, CellBlock, Pager, Rich, RichCell, RichControl, RichRow, RichSpan, RichTable, VMerge,
};
use super::styles::{on_off, Styles};
use super::sym_table::sym_lookup;
use super::table_render::{render_table_inline, render_table_markdown, TableState};
use super::xml_text::qname_eq;

/// Returns true when the paragraph style name indicates a list item without
/// requiring `<w:numPr>`. Matches Word's built-in list styles (ListNumber,
/// ListBullet, List, and their numbered variants like ListNumber2) as well as
/// the common single-word aliases used by older or third-party templates.
/// "List Paragraph" is only an indent: a list when numbering applies.
fn is_list_style(style: &str) -> bool {
    let lower = style.to_ascii_lowercase();
    lower.starts_with("list") && !lower.starts_with("listparagraph")
}

/// A body-level `<w:altChunk>` placeholder, resolved later in
/// `parse_docx_blocks` (which, unlike this walker, holds the archive).
fn alt_chunk_placeholder(rid: String) -> DocxBlock {
    DocxBlock {
        alt_chunk_rid: Some(rid),
        ..DocxBlock::empty(DocxBlockKind::Paragraph, None)
    }
}

/// The block standing for one chart, after the paragraph or table holding it.
fn chart_block(
    (rid, alt): (String, Option<String>),
    in_paragraph: bool,
    page: Option<u32>,
    in_text_box: bool,
) -> DocxBlock {
    DocxBlock {
        in_text_box,
        chart: Some(Box::new(Chart {
            rid,
            alt,
            in_paragraph,
            ..Chart::default()
        })),
        ..DocxBlock::empty(DocxBlockKind::Table, page)
    }
}

/// Cap on the tracked changes reported, as each annotation part is capped.
const MAX_REVISION_BYTES: usize = 10 * 1024 * 1024;

/// Comments open at one place. One opened past this covers only the paragraph
/// it starts in.
const MAX_OPEN_COMMENTS: usize = 1000;

/// What hides the current run: its own `w:vanish`, else its style's, else
/// the paragraph style's.
#[derive(Default)]
struct Hide {
    own: Option<bool>,
    run_style: Option<String>,
    cell_style: Option<String>,
    /// Lengths of the paragraph's and the cell's text as the run opened.
    mark: (usize, usize),
    /// The current run is hidden text, and so is some of the current table.
    run_hidden: bool,
    table: bool,
}

impl Hide {
    fn run(&self, par_style: Option<&str>, table: Option<&str>, styles: &Styles) -> bool {
        self.own
            .or_else(|| styles.vanish(self.run_style.as_deref()?))
            .or_else(|| styles.vanish(par_style?))
            .or_else(|| styles.vanish(table?))
            .unwrap_or_else(|| styles.default_vanish())
    }
}

/// `RICH`: capture the structure the JSON document needs (spans, the cell
/// grid, comment/bookmark anchors, content controls). Chunking passes false —
/// measured, capturing it unconditionally cost 11% on every DOCX chunk
/// (414 -> 459 ms over the 64-file Word corpus) for data chunking never reads.
///
/// `RICH` is a const generic, so the chunking instantiation contains no rich
/// code at all. A runtime flag still left a larger function and a residual
/// 2.8% (433 -> 445 ms, interleaved A/B); this compiles it away.
pub(super) fn parse_document_xml_blocks_streaming<R: Read, const RICH: bool>(
    reader_src: R,
    styles: &Styles,
    links: &HashMap<String, String>,
) -> Result<(Vec<DocxBlock>, Pager, Vec<super::sections::SectionRefs>), String> {
    let mut reader = Reader::from_reader(BufReader::new(reader_src));
    // Page estimate (rich::Pager): fed in every mode — chunk page numbers
    // and the JSON's location.page both read it.
    let mut pager = Pager::default();
    // Page of the first content in the outermost open table.
    let mut table_page: Option<u32> = None;
    let mut hide = Hide::default();
    // Every picture in the outermost open table, repeats included (see
    // DocxBlock::pictures).
    let mut table_pictures: u32 = 0;
    let mut table_nested: u32 = 0;

    let mut buf = Vec::new();
    let mut blocks: Vec<DocxBlock> = Vec::new();
    // Whether `w:document` was read to its end.
    let mut closed = false;

    let mut in_text = false;
    // One <w:t> can arrive as several events, because quick-xml reports each
    // entity reference separately. Accumulate the element's text verbatim and
    // route it onward once, at </w:t> — joining per event would insert spaces
    // inside words ("AT&amp;T" -> "AT & T").
    let mut wt_buf = String::new();
    let mut in_paragraph = false;
    let mut ps = ParaState::default();
    // Outer paragraphs suspended while a nested one (a text box's `<w:p>`)
    // is open. See para_state.rs for why this exists.
    let mut para_stack: Vec<ParaState> = Vec::new();
    // The paragraph holding the open table: only a text box puts one there.
    let mut around_table: Option<ParaState> = None;
    // A drop cap waiting for the paragraph it starts: its block, to be taken
    // back, with its runs and note references. And one in a table cell.
    let mut drop_cap: Option<(usize, super::runs::Runs, Vec<super::notes::NoteRef>)> = None;
    let mut cell_cap = false;
    // Rich-capture state for the JSON document (never read by chunking).
    let mut open_comments: Vec<String> = Vec::new();
    // What open comments and controls may copy onto the paragraphs in them.
    let mut copies = crate::shared::MAX_REPEATED_BYTES;
    let mut sdt_stack: Vec<RichControl> = Vec::new();
    // What the targets of links may copy onto their runs: by relationship (the
    // JSON and markdown drop the same ones), and by anchor or field (JSON).
    let mut link_copies = crate::shared::MAX_REPEATED_BYTES;
    let mut target_copies = crate::shared::MAX_REPEATED_BYTES;
    let mut sdt_pr_depth: usize = 0;
    // Open fields, innermost last: (instruction text, displaying result yet).
    let mut fields: Vec<(String, bool)> = Vec::new();
    let mut in_instr = false;
    // Open `<w:ins>` / `<w:moveTo>`, innermost last, and the tracked changes
    // finished in the open table.
    let mut revisions: Vec<Revision> = Vec::new();
    let mut table_revisions: Vec<Revision> = Vec::new();
    let mut revision_bytes = MAX_REVISION_BYTES;
    // Inside `<w:txbxContent>`: a text box can hold a table directly, with no
    // paragraph of its own, so this cannot be inferred from `para_stack`.
    let mut txbx_depth: usize = 0;
    // Depth counter for `<w:drawing>` so we only harvest alt attributes
    // from `<wp:docPr>` / `<pic:cNvPr>` while we are actually inside a
    // drawing (those local names also appear in shape XML elsewhere).
    // Depth inside `<w:rt>`, the phonetic-reading half of a ruby annotation
    // (ECMA-376 §17.3.3.25). Its `<w:r><w:t>` looks exactly like ordinary run
    // content to this walker, so the reading was emitted as body text *ahead of*
    // the word it annotates: `<w:ruby>` over 漢字 yielded "ふりがな 漢字". That is
    // corrupted output, not missing output — the base text is what the document
    // says, and the reading is a gloss on it.
    let mut ruby_rt_depth: usize = 0;

    // Stack of in-progress tables. Empty when we're at top-level body
    // content. Pushed on `<w:tbl>` Start, popped on `<w:tbl>` End. Nested
    // tables push additional states without disturbing parent state.
    let mut table_stack: Vec<TableState> = Vec::new();
    // Images inside table cells. Cell paragraphs deliberately do not set
    // `in_paragraph` (the table walker owns them), so the paragraph-level blip
    // harvest never sees them and every picture in a table was dropped.
    let mut table_images: Vec<(String, Option<String>)> = Vec::new();
    // The list and level of each numbered paragraph in the cells, and those
    // that the open one gives itself.
    let mut table_numbers: Vec<(u32, u8)> = Vec::new();
    let mut cell_number: (Option<u32>, u8) = (None, 0);
    let mut table_drawing_depth: i32 = 0;
    let mut table_pending_alt: Option<String> = None;
    // Charts `(r:id, alt)` and embedded objects (their ProgIDs) in cells; both
    // follow the table as blocks of their own.
    let mut table_charts: Vec<(String, Option<String>)> = Vec::new();
    let mut table_objects: Vec<Option<String>> = Vec::new();

    // Markup Compatibility (ECMA-376 Part 3): an `mc:AlternateContent` holds
    // several `mc:Choice` branches and an `mc:Fallback` that all describe the
    // SAME object in different vocabularies. A consumer takes exactly one. This
    // walker reads text by local name, so it can read any Choice — it takes the
    // first and skips the rest; walking every branch would emit a text box
    // (or any shape text) once per branch.
    let mut alt_taken: Vec<bool> = Vec::new();
    let mut skip_depth: usize = 0;
    let mut repeat_budget = MAX_REPEATED_BYTES;
    // Set while the skipped subtree is a `<w:del>` / `<w:moveFrom>`: text the
    // document no longer has, read only for its revision entry.
    let mut removed: Option<Revision> = None;
    // Every section's header/footer references, collected in this one pass.
    let mut sections = super::sections::SectionScan::default();

    loop {
        // Entity references arrive as their own event; fold them back into text.
        let mut spill = String::new();
        let mut is_entity = false;
        let ev = read_event_folding_entities!(reader, &mut buf, &mut spill, &mut is_entity);
        if skip_depth > 0 {
            match &ev {
                Ok(Event::Start(e)) => {
                    skip_depth += 1;
                    in_text |= matches!(e.local_name().as_ref(), b"t" | b"delText");
                    removed_break(e, &mut removed);
                }
                Ok(Event::Empty(e)) => {
                    // Word measured the page with this text still on it.
                    if removed.is_some() && e.local_name().as_ref() == b"lastRenderedPageBreak" {
                        pager.rendered();
                    }
                    removed_break(e, &mut removed);
                }
                Ok(Event::Text(t)) if in_text => wt_buf.push_str(&t.decode().unwrap_or_default()),
                Ok(Event::CData(t)) if in_text => {
                    wt_buf.push_str(&String::from_utf8_lossy(t.as_ref()))
                }
                Ok(Event::End(e)) => {
                    skip_depth -= 1;
                    if matches!(e.local_name().as_ref(), b"t" | b"delText") {
                        in_text = false;
                        if let Some(r) = removed.as_mut() {
                            r.text.push_str(&wt_buf);
                        }
                        wt_buf.clear();
                    }
                    if skip_depth == 0 {
                        if let Some(r) = removed.take().filter(|_| RICH) {
                            let into = if !table_stack.is_empty() {
                                Some(&mut table_revisions)
                            } else if in_paragraph {
                                Some(&mut ps.revisions)
                            } else {
                                // Wrapped around whole paragraphs.
                                let rich = blocks.last_mut().and_then(|b| b.rich.as_mut());
                                rich.map(|r| &mut r.revisions)
                            };
                            keep_revision(r, &mut revision_bytes, into);
                        }
                    }
                }
                _ => {}
            }
            if !matches!(ev, Ok(Event::Eof) | Err(_)) {
                buf.clear();
                continue;
            }
        }
        if let Ok(Event::Start(e)) = &ev {
            // `pPrChange`, `rPrChange`, `tblGridChange`…: a tracked formatting
            // change, which repeats the old properties inside the new ones.
            if e.local_name().as_ref().ends_with(b"Change") {
                skip_depth = 1;
                buf.clear();
                continue;
            }
            let kind = match e.local_name().as_ref() {
                b"del" => Some("deleted"),
                b"moveFrom" => Some("moved_from"),
                _ => None,
            };
            if let Some(kind) = kind {
                removed = Some(revision(kind, e));
                skip_depth = 1;
                buf.clear();
                continue;
            }
        }
        match &ev {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"AlternateContent" => alt_taken.push(false),
                b"Choice" | b"Fallback" => {
                    if alt_taken.last() == Some(&true) {
                        skip_depth = 1;
                        buf.clear();
                        continue;
                    }
                    if let Some(taken) = alt_taken.last_mut() {
                        *taken = true;
                    }
                }
                _ => {}
            },
            Ok(Event::End(e)) if e.local_name().as_ref() == b"AlternateContent" => {
                alt_taken.pop();
            }
            _ => {}
        }
        // Hidden text: judged when its run closes, by what the run added.
        match &ev {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                b"p" => {
                    hide.cell_style = None;
                    cell_number = (None, 0);
                    cell_cap = false;
                }
                b"framePr" => {
                    let kind = attr_named(e, b"dropCap");
                    if matches!(kind.as_deref(), Some("drop" | "margin")) {
                        ps.drop_cap |= in_paragraph;
                        cell_cap |= !in_paragraph;
                    }
                }
                b"pStyle" if !in_paragraph => hide.cell_style = attr_val(e),
                b"numId" if !in_paragraph => {
                    cell_number.0 = attr_val(e).and_then(|v| v.trim().parse().ok());
                }
                b"ilvl" if !in_paragraph => {
                    cell_number.1 = attr_val(e).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                }
                b"r" => {
                    (hide.own, hide.run_style, hide.run_hidden) = (None, None, false);
                    let cell = table_stack.last().map_or(0, |t| t.current_cell.len());
                    hide.mark = (ps.runs.text().len(), cell);
                }
                b"rStyle" => hide.run_style = attr_val(e),
                b"tblStyle" => {
                    if let Some(top) = table_stack.last_mut() {
                        top.style = attr_val(e);
                    }
                }
                b"vanish" if ps.in_rpr || !in_paragraph => {
                    hide.own = Some(on_off(attr_val(e).as_deref()));
                }
                _ => {}
            },
            // Before the paragraph's content, which may be a text box with
            // paragraphs of its own.
            Ok(Event::End(e)) if e.local_name().as_ref() == b"pPr" && !in_paragraph => {
                // The rest of a vertically merged cell does not count.
                if !table_stack
                    .iter()
                    .any(|t| t.cur_cell_is_vmerge_continuation)
                {
                    let own = cell_number.0.map(|id| (id, cell_number.1));
                    let style = hide.cell_style.as_deref();
                    table_numbers.extend(own.or_else(|| styles.numbering(style?)));
                }
            }
            Ok(Event::End(e)) if e.local_name().as_ref() == b"r" => {
                let added = |text: &str, from: usize| {
                    text.get(from..).is_some_and(|t| !t.trim().is_empty())
                };
                let cell = table_stack.last().map(|t| t.current_cell.as_str());
                let in_cell = cell.is_some_and(|t| added(t, hide.mark.1));
                let in_text = cell.is_none() && added(ps.runs.text(), hide.mark.0);
                let style = if in_paragraph {
                    ps.style.as_deref()
                } else {
                    hide.cell_style.as_deref()
                };
                let table = table_stack.last().and_then(|t| t.style.as_deref());
                hide.run_hidden = hide.run(style, table, styles);
                if hide.run_hidden {
                    ps.hidden |= in_text;
                    hide.table |= in_cell;
                    if let Some(top) = table_stack.last_mut() {
                        top.cell_hidden |= in_cell;
                    }
                }
            }
            _ => {}
        }
        // An equation is read whole and takes the place of a text element.
        let ev = match ev {
            Ok(Event::Start(ref e)) if e.local_name().as_ref() == b"oMath" => {
                wt_buf = omml::linear(&mut reader)?;
                Ok(Event::End(quick_xml::events::BytesEnd::new("w:t")))
            }
            ev => ev,
        };
        // Layout facts — page flips and section references — dispatched once
        // per element here, not as more arms in the long name chains below:
        // each arm there is another name comparison for EVERY element.
        match &ev {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let empty = matches!(ev, Ok(Event::Empty(_)));
                match e.local_name().as_ref() {
                    b"document" => closed |= empty,
                    // Anywhere, table cells included: long tables span pages.
                    b"lastRenderedPageBreak" => pager.rendered(),
                    b"br" => {
                        if attr_named(e, b"type").is_some_and(|t| t.eq_ignore_ascii_case("page")) {
                            pager.explicit();
                        }
                    }
                    b"pageBreakBefore" => {
                        if attr_val(e).is_none_or(|v| !matches!(v.as_str(), "0" | "false" | "off"))
                        {
                            pager.break_before();
                        }
                    }
                    b"txbxContent" if !empty => txbx_depth += 1,
                    b"sectPr" | b"titlePg" | b"headerReference" | b"footerReference" => {
                        sections.element(e, empty)
                    }
                    // `cx:chart` comes here too: its part holds no `c:ser`, so
                    // it keeps the drawing's placeholder.
                    // SmartArt's data part is read the same way.
                    name @ (b"chart" | b"relIds") => {
                        let key: &[u8] = if name == b"chart" { b"id" } else { b"dm" };
                        if let Some(rid) = attr_named(e, key) {
                            if table_drawing_depth > 0 {
                                table_charts.push((rid, table_pending_alt.clone()));
                            } else if in_paragraph && ps.drawing_depth > 0 {
                                ps.drawing_shows = true;
                                ps.charts.push((rid, ps.pending_alt.take()));
                            }
                        }
                    }
                    // A picture (embedded or linked), SmartArt or ink.
                    b"blip" | b"contentPart" if ps.drawing_depth > 0 => {
                        ps.drawing_shows = true;
                    }
                    b"object" if !table_stack.is_empty() => {
                        table_page.get_or_insert(pager.content());
                        table_objects.push(None);
                    }
                    b"object" if in_paragraph => {
                        ps.has_drawing = true;
                        ps.drawings += 1;
                        ps.page.get_or_insert(pager.content());
                    }
                    b"OLEObject" => {
                        let id = attr_named(e, b"ProgID").filter(|p| !p.is_empty());
                        if !table_stack.is_empty() {
                            if let Some(last) = table_objects.last_mut() {
                                *last = id;
                            }
                        } else if in_paragraph {
                            // ponytail: one placeholder per paragraph, as for
                            // shapes, so only its first object is named.
                            ps.object = ps.object.take().or(id);
                        }
                    }
                    _ => {}
                }
                if let Some(r) = revisions.last_mut() {
                    match e.local_name().as_ref() {
                        b"tab" => r.text.push('\t'),
                        b"br" | b"cr" => r.text.push('\n'),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"txbxContent" => txbx_depth = txbx_depth.saturating_sub(1),
                b"document" => closed = true,
                name => sections.end(name),
            },
            _ => {}
        }
        match ev {
            Ok(Event::Start(e)) => {
                let name = e.name();
                if qname_eq(name, b"tbl") {
                    drop_cap = None;
                    if table_stack.is_empty() {
                        // The cells' paragraphs must not end the one around.
                        if std::mem::take(&mut in_paragraph) {
                            around_table = Some(std::mem::take(&mut ps));
                        }
                        table_page = None;
                        hide.table = false;
                        table_pictures = 0;
                        table_nested = 0;
                        table_numbers.clear();
                        table_charts.clear();
                        table_objects.clear();
                        table_revisions.clear();
                    }
                    // A text box in a cell puts its table mid-line: the JSON
                    // places a table only between lines.
                    if let Some(top) = table_stack.last_mut().filter(|_| RICH) {
                        if !top.cell_raw.is_empty() && !top.cell_raw.ends_with('\n') {
                            top.cell_raw.push('\n');
                        }
                    }
                    table_stack.push(TableState::default());
                } else if qname_eq(name, b"tr") {
                    if let Some(top) = table_stack.last_mut() {
                        top.current_row.clear();
                        top.in_header_row = false;
                        top.in_tr_pr = false;
                        top.rich_row.clear();
                        top.col = 0;
                    }
                } else if qname_eq(name, b"gridCol") {
                    if let Some(top) = table_stack.last_mut() {
                        top.grid_cols += 1;
                    }
                } else if qname_eq(name, b"trPr") {
                    if let Some(top) = table_stack.last_mut() {
                        top.in_tr_pr = true;
                    }
                } else if qname_eq(name, b"tblHeader") {
                    if let Some(top) = table_stack.last_mut() {
                        if top.in_tr_pr {
                            top.in_header_row = true;
                        }
                    }
                } else if qname_eq(name, b"tc") {
                    if let Some(top) = table_stack.last_mut() {
                        top.in_cell = true;
                        top.current_cell.clear();
                        top.cell_hidden = false;
                        top.cell_span = 1;
                        top.cur_cell_is_vmerge_continuation = false;
                        top.cell_raw.clear();
                        top.vmerge = VMerge::None;
                        top.cell_blocks.clear();
                        top.cell_refs.clear();
                        top.pictures_mark = (table_images.len(), table_pictures);
                    }
                } else if qname_eq(name, b"gridSpan") {
                    if let Some(top) = table_stack.last_mut() {
                        cell_span(top, &e);
                    }
                } else if qname_eq(name, b"vMerge") {
                    if let Some(top) = table_stack.last_mut() {
                        if top.in_cell {
                            // Check for w:val="restart" — absent val or val≠"restart" means continuation
                            let mut is_restart = false;
                            for attr in e.attributes().flatten() {
                                if qname_eq(attr.key, b"val") {
                                    let v = String::from_utf8_lossy(attr.value.as_ref());
                                    is_restart = v.trim() == "restart";
                                    break;
                                }
                            }
                            top.cur_cell_is_vmerge_continuation = !is_restart;
                            top.vmerge = if is_restart {
                                VMerge::Restart
                            } else {
                                VMerge::Continue
                            };
                        }
                    }
                } else if qname_eq(name, b"p") {
                    if table_stack.is_empty() {
                        if in_paragraph {
                            para_stack.push(std::mem::take(&mut ps));
                        }
                        in_paragraph = true;
                        // Clear in place, never `ps = ParaState::default()`:
                        // replacing the struct frees every buffer, so each
                        // paragraph re-grew its text buffers from empty —
                        // measured at +11% on DOCX chunking. `.clear()` keeps
                        // the capacity, as the original per-field reset did.
                        ps.run_raw.clear();
                        ps.page = None;
                        ps.hidden = false;
                        ps.underline = false;
                        ps.strike = false;
                        ps.superscript = false;
                        ps.subscript = false;
                        ps.link_anchor = None;
                        ps.spans.clear();
                        ps.bookmarks.clear();
                        ps.comments.clear();
                        ps.control = None;
                        if RICH {
                            ps.comments = open_comments
                                .iter()
                                .map_while(|c| crate::shared::repeated(c, &mut copies))
                                .collect();
                            ps.control = sdt_stack.last().and_then(|c| c.copy(&mut copies));
                        }
                        ps.runs.clear();
                        ps.is_list = false;
                        ps.list_level = 0;
                        ps.has_drawing = false;
                        ps.shape = false;
                        ps.page_break = false;
                        ps.section_break = false;
                        ps.rendered_break = false;
                        ps.style = None;
                        ps.outline_lvl = None;
                        ps.image_alt = None;
                        ps.image_rid = None;
                        ps.images.clear();
                        ps.pending_alt = None;
                        ps.footnote_refs.clear();
                        ps.endnote_refs.clear();
                        ps.note_refs.clear();
                        ps.num_id = None;
                        ps.in_hyperlink = false;
                        ps.hyperlink_rid.clear();
                        ps.hyperlink_text.clear();
                        ps.hyperlinks.clear();
                        ps.drawing_depth = 0;
                        ps.in_run = false;
                        ps.in_rpr = false;
                        ps.bold = false;
                        ps.italic = false;
                        ps.charts.clear();
                        ps.object = None;
                        ps.drawings = 0;
                        ps.ruby.clear();
                        ps.revisions.clear();
                        ps.drop_cap = false;
                        let boxed = txbx_depth > 0;
                        let cap = drop_cap.take().filter(|c| c.0 + 1 == blocks.len());
                        let cap = cap.and_then(|(_, runs, refs)| {
                            blocks.last().filter(|b| b.in_text_box == boxed)?;
                            let block = blocks.pop()?;
                            Some((block, runs, refs))
                        });
                        if let Some((block, runs, refs)) = cap {
                            (ps.runs, ps.note_refs) = (runs, refs);
                            ps.page = block.page;
                            ps.hidden = block.hidden;
                            ps.page_break = block.page_break;
                            ps.rendered_break = block.rendered_page_break;
                            ps.footnote_refs = block.footnote_refs;
                            ps.endnote_refs = block.endnote_refs;
                            ps.hyperlinks = block.hyperlinks;
                            if let Some(rich) = block.rich {
                                ps.spans = rich.spans;
                                ps.bookmarks = rich.bookmarks;
                                ps.comments.extend(rich.comments);
                                ps.revisions = rich.revisions;
                            }
                        }
                    }
                } else if qname_eq(name, b"numPr") && in_paragraph {
                    ps.is_list = true;
                } else if qname_eq(name, b"br") && in_paragraph {
                    let mut is_page = false;
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"type") {
                            let value = String::from_utf8_lossy(attr.value.as_ref())
                                .trim()
                                .to_ascii_lowercase();
                            if value == "page" {
                                ps.page_break = true;
                                is_page = true;
                            }
                            break;
                        }
                    }
                    if RICH && !is_page && ps.in_run {
                        ps.run_raw.push('\n');
                    }
                    if !is_page {
                        // Soft line break: kept in the text as "\n"; the
                        // paragraph is split into segments when rendered, so
                        // text before the break in the SAME run stays before
                        // it (the old flush ran before the run was added).
                        ps.runs.push('\n');
                        if !ps.in_run {
                            ps.runs.close(false, false);
                        }
                    }
                } else if qname_eq(name, b"sectPr") && in_paragraph {
                    ps.section_break = true;
                } else if qname_eq(name, b"lastRenderedPageBreak") && in_paragraph {
                    ps.rendered_break = true;
                } else if qname_eq(name, b"drawing") && !table_stack.is_empty() {
                    table_page.get_or_insert(pager.content());
                    table_drawing_depth = table_drawing_depth.saturating_add(1);
                } else if (qname_eq(name, b"docPr") || qname_eq(name, b"cNvPr"))
                    && table_drawing_depth > 0
                {
                    if let Some(alt) = harvest_image_alt(&e) {
                        table_pending_alt.get_or_insert(alt);
                    }
                } else if qname_eq(name, b"blip") && table_drawing_depth > 0 {
                    if let Some(rid) = harvest_blip_embed(&e) {
                        table_pictures += 1;
                        // The JSON table places each image in its own cell.
                        // A clone, so the chunking path below is untouched.
                        if let Some(top) = table_stack.last_mut().filter(|_| RICH) {
                            let alt = table_pending_alt.clone();
                            top.push_cell_block(CellBlock::Image(rid.clone(), alt));
                        }
                        if !table_images.iter().any(|(r, _)| *r == rid) {
                            table_images.push((rid, table_pending_alt.take()));
                        }
                    }
                } else if qname_eq(name, b"drawing") && in_paragraph {
                    ps.page.get_or_insert(pager.content());
                    if ps.drawing_depth == 0 {
                        // A shape's alt text must not pass to the next drawing.
                        ps.pending_alt = None;
                        ps.drawing_shows = false;
                    }
                    ps.drawing_depth = ps.drawing_depth.saturating_add(1);
                } else if (qname_eq(name, b"docPr") || qname_eq(name, b"cNvPr"))
                    && in_paragraph
                    && ps.drawing_depth > 0
                {
                    // Alt text belongs to the drawing it sits in, so remember it
                    // for the next blip rather than only for the paragraph's
                    // first image.
                    if let Some(alt) = harvest_image_alt(&e) {
                        ps.drawing_shows = true;
                        if ps.image_alt.is_none() {
                            ps.image_alt = Some(alt.clone());
                        }
                        ps.pending_alt.get_or_insert(alt);
                    }
                } else if qname_eq(name, b"blip") && in_paragraph && ps.drawing_depth > 0 {
                    if let Some(rid) = harvest_blip_embed(&e) {
                        if ps.image_rid.is_none() {
                            ps.image_rid = Some(rid.clone());
                        }
                        // Keep EVERY blip: a paragraph can hold a gallery, and
                        // the first one may be a format we cannot decode.
                        if !ps.images.iter().any(|(r, _)| *r == rid) {
                            ps.images.push((rid, ps.pending_alt.take()));
                        }
                    }
                } else if qname_eq(name, b"footnoteReference")
                    || qname_eq(name, b"endnoteReference")
                {
                    if let Some(id) = harvest_note_id(&e) {
                        let end = qname_eq(name, b"endnoteReference");
                        match table_stack.last_mut() {
                            Some(top) => top.note_reference(end, id),
                            None if in_paragraph => ps.note_reference(end, id),
                            None => {}
                        }
                    }
                } else if qname_eq(name, b"pStyle") && in_paragraph {
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"val") {
                            let v = String::from_utf8_lossy(attr.value.as_ref()).to_string();
                            ps.style = Some(v);
                            break;
                        }
                    }
                } else if qname_eq(name, b"ilvl") && in_paragraph {
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"val") {
                            let raw = String::from_utf8_lossy(attr.value.as_ref()).to_string();
                            if let Ok(v) = raw.trim().parse::<u8>() {
                                ps.list_level = v;
                            }
                            break;
                        }
                    }
                } else if qname_eq(name, b"numId") && in_paragraph {
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"val") {
                            let raw = String::from_utf8_lossy(attr.value.as_ref()).to_string();
                            if let Ok(v) = raw.trim().parse::<u32>() {
                                ps.num_id = Some(v);
                            }
                            break;
                        }
                    }
                } else if qname_eq(name, b"hyperlink") && in_paragraph {
                    ps.in_hyperlink = true;
                    ps.link_from = ps.spans.len();
                    ps.link_runs = 0;
                    ps.hyperlink_text.clear();
                    ps.link_anchor = e.attributes().flatten().find_map(|a| {
                        qname_eq(a.key, b"anchor").then(|| crate::entities::decode_attr(&a))
                    });
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"id") {
                            ps.hyperlink_rid = String::from_utf8_lossy(attr.value.as_ref())
                                .trim()
                                .to_string();
                            break;
                        }
                    }
                } else if qname_eq(name, b"r") && in_paragraph {
                    ps.in_run = true;
                    ps.bold = false;
                    ps.italic = false;
                    ps.run_raw.clear();
                    ps.underline = false;
                    ps.strike = false;
                    ps.superscript = false;
                    ps.subscript = false;
                } else if qname_eq(name, b"rPr") && ps.in_run {
                    ps.in_rpr = true;
                } else if RICH && qname_eq(name, b"sdt") {
                    sdt_stack.push(RichControl::default());
                } else if RICH && qname_eq(name, b"sdtPr") {
                    sdt_pr_depth += 1;
                } else if sdt_pr_depth > 0 && sdt_attr(&e, &mut sdt_stack) {
                    // alias / tag / kind / placeholder recorded
                } else if RICH && qname_eq(name, b"fldSimple") {
                    let instr = e.attributes().flatten().find_map(|a| {
                        // Decoded: a HYPERLINK URL's query string is `&amp;`-escaped.
                        qname_eq(a.key, b"instr").then(|| crate::entities::decode_attr(&a))
                    });
                    fields.push((instr.unwrap_or_default(), true));
                } else if RICH && qname_eq(name, b"instrText") {
                    in_instr = true;
                } else if qname_eq(name, b"outlineLvl") && in_paragraph {
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"val") {
                            let raw = String::from_utf8_lossy(attr.value.as_ref()).to_string();
                            if let Ok(v) = raw.trim().parse::<u32>() {
                                ps.outline_lvl = Some(v);
                            }
                            break;
                        }
                    }
                } else if qname_eq(name, b"rt") {
                    ruby_rt_depth += 1;
                    ps.ruby.clear();
                } else if RICH && (qname_eq(name, b"ins") || qname_eq(name, b"moveTo")) {
                    let kind = if qname_eq(name, b"ins") {
                        "inserted"
                    } else {
                        "moved_to"
                    };
                    revisions.push(revision(kind, &e));
                } else if RICH && qname_eq(name, b"rubyBase") {
                    ps.ruby_from = ps.spans.len();
                } else if qname_eq(name, b"t") {
                    in_text = true;
                    wt_buf.clear();
                }
            }
            Ok(Event::Empty(e)) => {
                let name = e.name();
                if qname_eq(name, b"altChunk") {
                    // A body-level sibling of `<w:p>`; the walker only emits a
                    // block at `</w:p>` or `</w:tbl>`, so this produced nothing
                    // at all. Only at body level for now — an altChunk inside a
                    // table cell is legal but vanishingly rare, and splicing
                    // into a cell needs different handling.
                    if table_stack.is_empty() && !in_paragraph {
                        for attr in e.attributes().flatten() {
                            if qname_eq(attr.key, b"id") {
                                let rid = String::from_utf8_lossy(attr.value.as_ref()).to_string();
                                if !rid.is_empty() {
                                    blocks.push(alt_chunk_placeholder(rid));
                                }
                                break;
                            }
                        }
                    }
                } else if qname_eq(name, b"numPr") && in_paragraph {
                    ps.is_list = true;
                } else if qname_eq(name, b"tab") && !ps.in_rpr && ruby_rt_depth == 0 {
                    // A RUN-content tab (`<w:r><w:tab/></w:r>`). The tab-stop
                    // DEFINITION in `w:pPr/w:tabs` shares the element name but
                    // carries `w:val`/`w:pos` attributes — it is layout, not
                    // text, and must not emit a character.
                    //
                    // Before this arm existed a tab produced NOTHING: 171 tabs
                    // in one .dotm and 283 in one .docx each became zero
                    // characters, fusing `column1<tab>Mid` into `column1Mid`
                    // and flattening an 88-row tab-delimited table into prose.
                    //
                    // Rendering rule (research-settled):
                    // a MID-LINE tab is inert in GFM and is
                    // emitted literally, preserving tab-delimited structure.
                    // A tab while the accumulator is still empty is in the
                    // line's leading-whitespace run, where any tab (or 4
                    // columns of spaces) turns the line into indented code —
                    // so leading tabs are dropped, which the paragraph-edge
                    // trim would do anyway.
                    let is_tab_stop = e
                        .attributes()
                        .flatten()
                        .any(|a| qname_eq(a.key, b"pos") || qname_eq(a.key, b"val"));
                    if !is_tab_stop {
                        // Unconditionally: producers put tabs in their OWN
                        // runs, so "is the accumulator empty" tests run-start,
                        // not line-start. Line-edge tabs are trimmed at every
                        // flush (paragraph, br sub-segment), which is what
                        // keeps the GFM hazard closed.
                        if let Some(top) = table_stack.last_mut() {
                            if top.in_cell {
                                top.current_cell.push('\t');
                            }
                        } else if in_paragraph {
                            ps.runs.push('\t');
                            if !ps.in_run {
                                ps.runs.close(false, false);
                            }
                        }
                        if !RICH {
                        } else if let Some(top) = table_stack.last_mut() {
                            if top.in_cell {
                                top.cell_raw.push('\t');
                            }
                        } else if in_paragraph && ps.in_run {
                            ps.run_raw.push('\t');
                        }
                    }
                } else if (qname_eq(name, b"noBreakHyphen")
                    || qname_eq(name, b"ptab")
                    || qname_eq(name, b"cr")
                    || qname_eq(name, b"br") && !in_paragraph)
                    && ruby_rt_depth == 0
                {
                    // Characters Word writes as elements. Dropped, they joined
                    // what stood either side: `555‑1234` read `5551234`.
                    let ch = if qname_eq(name, b"noBreakHyphen") {
                        '\u{2011}'
                    } else if qname_eq(name, b"ptab") {
                        '\t'
                    } else {
                        '\n'
                    };
                    if let Some(top) = table_stack.last_mut() {
                        if top.in_cell {
                            // A cell is one line of its pipe table.
                            top.current_cell.push(if ch == '\n' { ' ' } else { ch });
                            if RICH {
                                top.cell_raw.push(ch);
                            }
                        }
                    } else if in_paragraph {
                        ps.runs.push(ch);
                        if !ps.in_run {
                            ps.runs.close(false, false);
                        }
                        if RICH && ps.in_run {
                            ps.run_raw.push(ch);
                        }
                    }
                } else if qname_eq(name, b"sym") && ruby_rt_depth == 0 {
                    // `<w:sym w:font="Wingdings" w:char="F04A"/>` — a glyph
                    // from a symbol font. Previously ignored entirely, so a
                    // Wingdings check mark or smiley simply vanished.
                    // ISO/IEC 29500-1: the character code is the low octet;
                    // producers write both the `F0xx` PUA form and the bare
                    // form, so both are accepted. An unmapped glyph emits
                    // NOTHING — a wrong character is worse than a dropped one
                    // (the table generator's contract, see sym_table.rs).
                    let (mut font, mut chr) = (None, None);
                    for a in e.attributes().flatten() {
                        if qname_eq(a.key, b"font") {
                            font = Some(String::from_utf8_lossy(a.value.as_ref()).to_string());
                        } else if qname_eq(a.key, b"char") {
                            chr = Some(String::from_utf8_lossy(a.value.as_ref()).to_string());
                        }
                    }
                    if let (Some(font), Some(chr)) = (font, chr) {
                        if let Ok(v) = u32::from_str_radix(chr.trim(), 16) {
                            let code = if (0xF000..=0xF0FF).contains(&v) {
                                Some((v - 0xF000) as u8)
                            } else {
                                u8::try_from(v).ok()
                            };
                            if let Some(ch) = code.and_then(|c| sym_lookup(&font, c)) {
                                let text = ch.to_string();
                                if let Some(top) = table_stack.last_mut() {
                                    if top.in_cell {
                                        top.current_cell.push_str(&text);
                                        if RICH {
                                            top.cell_raw.push_str(&text);
                                        }
                                    }
                                } else if in_paragraph {
                                    ps.runs.push_str(&text);
                                    if ps.in_run {
                                        if RICH {
                                            ps.run_raw.push_str(&text);
                                        }
                                    } else {
                                        ps.runs.close(false, false);
                                    }
                                    if ps.in_hyperlink {
                                        ps.hyperlink_text.push_str(&text);
                                    }
                                }
                            }
                        }
                    }
                } else if qname_eq(name, b"tblHeader") {
                    if let Some(top) = table_stack.last_mut() {
                        if top.in_tr_pr {
                            top.in_header_row = true;
                        }
                    }
                } else if qname_eq(name, b"gridSpan") {
                    if let Some(top) = table_stack.last_mut() {
                        cell_span(top, &e);
                    }
                } else if qname_eq(name, b"gridCol") {
                    if let Some(top) = table_stack.last_mut() {
                        top.grid_cols += 1;
                    }
                } else if qname_eq(name, b"vMerge") {
                    if let Some(top) = table_stack.last_mut() {
                        if top.in_cell {
                            // Check for w:val="restart" — absent val or val≠"restart" means continuation
                            let mut is_restart = false;
                            for attr in e.attributes().flatten() {
                                if qname_eq(attr.key, b"val") {
                                    let v = String::from_utf8_lossy(attr.value.as_ref());
                                    is_restart = v.trim() == "restart";
                                    break;
                                }
                            }
                            top.cur_cell_is_vmerge_continuation = !is_restart;
                            top.vmerge = if is_restart {
                                VMerge::Restart
                            } else {
                                VMerge::Continue
                            };
                        }
                    }
                } else if qname_eq(name, b"br") && in_paragraph {
                    let mut is_page = false;
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"type") {
                            let value = String::from_utf8_lossy(attr.value.as_ref())
                                .trim()
                                .to_ascii_lowercase();
                            if value == "page" {
                                ps.page_break = true;
                                is_page = true;
                            }
                            break;
                        }
                    }
                    if RICH && !is_page && ps.in_run {
                        ps.run_raw.push('\n');
                    }
                    if !is_page {
                        ps.runs.push('\n');
                        if !ps.in_run {
                            ps.runs.close(false, false);
                        }
                    }
                } else if qname_eq(name, b"sectPr") && in_paragraph {
                    ps.section_break = true;
                } else if qname_eq(name, b"lastRenderedPageBreak") && in_paragraph {
                    ps.rendered_break = true;
                } else if qname_eq(name, b"drawing") && in_paragraph {
                    ps.shape = true;
                    ps.page.get_or_insert(pager.content());
                } else if (qname_eq(name, b"docPr") || qname_eq(name, b"cNvPr"))
                    && in_paragraph
                    && ps.drawing_depth > 0
                {
                    // Alt text belongs to the drawing it sits in, so remember it
                    // for the next blip rather than only for the paragraph's
                    // first image.
                    if let Some(alt) = harvest_image_alt(&e) {
                        ps.drawing_shows = true;
                        if ps.image_alt.is_none() {
                            ps.image_alt = Some(alt.clone());
                        }
                        ps.pending_alt.get_or_insert(alt);
                    }
                } else if (qname_eq(name, b"docPr") || qname_eq(name, b"cNvPr"))
                    && table_drawing_depth > 0
                {
                    if let Some(alt) = harvest_image_alt(&e) {
                        table_pending_alt.get_or_insert(alt);
                    }
                } else if qname_eq(name, b"blip") && table_drawing_depth > 0 {
                    // `<a:blip/>` is self-closing, so it only ever reaches the
                    // Empty arm — the Start-arm branch never sees it.
                    if let Some(rid) = harvest_blip_embed(&e) {
                        table_pictures += 1;
                        // The JSON table places each image in its own cell.
                        // A clone, so the chunking path below is untouched.
                        if let Some(top) = table_stack.last_mut().filter(|_| RICH) {
                            let alt = table_pending_alt.clone();
                            top.push_cell_block(CellBlock::Image(rid.clone(), alt));
                        }
                        if !table_images.iter().any(|(r, _)| *r == rid) {
                            table_images.push((rid, table_pending_alt.take()));
                        }
                    }
                } else if qname_eq(name, b"blip") && in_paragraph && ps.drawing_depth > 0 {
                    if let Some(rid) = harvest_blip_embed(&e) {
                        if ps.image_rid.is_none() {
                            ps.image_rid = Some(rid.clone());
                        }
                        // Keep EVERY blip: a paragraph can hold a gallery, and
                        // the first one may be a format we cannot decode.
                        if !ps.images.iter().any(|(r, _)| *r == rid) {
                            ps.images.push((rid, ps.pending_alt.take()));
                        }
                    }
                } else if qname_eq(name, b"footnoteReference")
                    || qname_eq(name, b"endnoteReference")
                {
                    if let Some(id) = harvest_note_id(&e) {
                        let end = qname_eq(name, b"endnoteReference");
                        match table_stack.last_mut() {
                            Some(top) => top.note_reference(end, id),
                            None if in_paragraph => ps.note_reference(end, id),
                            None => {}
                        }
                    }
                } else if qname_eq(name, b"pStyle") && in_paragraph {
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"val") {
                            let v = String::from_utf8_lossy(attr.value.as_ref()).to_string();
                            ps.style = Some(v);
                            break;
                        }
                    }
                } else if qname_eq(name, b"ilvl") && in_paragraph {
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"val") {
                            let raw = String::from_utf8_lossy(attr.value.as_ref()).to_string();
                            if let Ok(v) = raw.trim().parse::<u8>() {
                                ps.list_level = v;
                            }
                            break;
                        }
                    }
                } else if qname_eq(name, b"numId") && in_paragraph {
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"val") {
                            let raw = String::from_utf8_lossy(attr.value.as_ref()).to_string();
                            if let Ok(v) = raw.trim().parse::<u32>() {
                                ps.num_id = Some(v);
                            }
                            break;
                        }
                    }
                } else if qname_eq(name, b"outlineLvl") && in_paragraph {
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"val") {
                            let raw = String::from_utf8_lossy(attr.value.as_ref()).to_string();
                            if let Ok(v) = raw.trim().parse::<u32>() {
                                ps.outline_lvl = Some(v);
                            }
                            break;
                        }
                    }
                } else if qname_eq(name, b"b") && ps.in_rpr {
                    let mut val = String::new();
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"val") {
                            val = String::from_utf8_lossy(attr.value.as_ref())
                                .trim()
                                .to_string();
                            break;
                        }
                    }
                    ps.bold = val != "false" && val != "0";
                } else if qname_eq(name, b"i") && ps.in_rpr {
                    let mut val = String::new();
                    for attr in e.attributes().flatten() {
                        if qname_eq(attr.key, b"val") {
                            val = String::from_utf8_lossy(attr.value.as_ref())
                                .trim()
                                .to_string();
                            break;
                        }
                    }
                    ps.italic = val != "false" && val != "0";
                } else if RICH && ps.in_rpr && qname_eq(name, b"u") {
                    ps.underline = !matches!(attr_val(&e).as_deref(), Some("none" | "0" | "false"));
                } else if RICH
                    && ps.in_rpr
                    && (qname_eq(name, b"strike") || qname_eq(name, b"dstrike"))
                {
                    ps.strike = !matches!(attr_val(&e).as_deref(), Some("0" | "false" | "off"));
                } else if RICH && ps.in_rpr && qname_eq(name, b"vertAlign") {
                    let v = attr_val(&e);
                    ps.superscript = v.as_deref() == Some("superscript");
                    ps.subscript = v.as_deref() == Some("subscript");
                } else if RICH && in_paragraph && qname_eq(name, b"bookmarkStart") {
                    // `_GoBack` is Word's own "last edit position" marker, not
                    // something an author created.
                    if let Some(n) = attr_named(&e, b"name").filter(|n| n != "_GoBack") {
                        ps.bookmarks.push(n);
                    }
                } else if RICH && qname_eq(name, b"commentRangeStart") {
                    if let Some(id) = attr_named(&e, b"id") {
                        if in_paragraph {
                            ps.comments.push(id.clone());
                        }
                        if open_comments.len() < MAX_OPEN_COMMENTS {
                            open_comments.push(id);
                        }
                    }
                } else if RICH && qname_eq(name, b"commentRangeEnd") {
                    if let Some(id) = attr_named(&e, b"id") {
                        open_comments.retain(|c| *c != id);
                    }
                } else if RICH && in_paragraph && qname_eq(name, b"commentReference") {
                    // A comment on a point rather than a range has only this.
                    if let Some(id) = attr_named(&e, b"id") {
                        ps.comments.push(id);
                    }
                } else if RICH && qname_eq(name, b"fldChar") {
                    match attr_named(&e, b"fldCharType").as_deref() {
                        Some("begin") => fields.push((String::new(), false)),
                        Some("separate") => {
                            if let Some(f) = fields.last_mut() {
                                f.1 = true;
                            }
                        }
                        Some("end") => {
                            fields.pop();
                        }
                        _ => {}
                    }
                } else if qname_eq(name, b"gridBefore") {
                    if let Some(top) = table_stack.last_mut() {
                        if top.in_tr_pr {
                            let before = attr_val(&e).and_then(|v| v.trim().parse::<usize>().ok());
                            top.col = before.unwrap_or(0).min(top.max_span()) as u32;
                        }
                    }
                } else if sdt_pr_depth > 0 {
                    sdt_attr(&e, &mut sdt_stack);
                }
            }
            Ok(Event::End(e)) => {
                let name = e.name();
                if qname_eq(name, b"rt") {
                    ruby_rt_depth = ruby_rt_depth.saturating_sub(1);
                } else if qname_eq(name, b"t") {
                    in_text = false;
                    // Always taken, so `wt_buf` is cleared for the next run —
                    // then discarded inside `<w:rt>`, keeping `<w:rubyBase>`,
                    // which is the actual word. Appending an empty piece is a
                    // no-op, so every routing branch below ignores it.
                    // (Not `continue`: that would skip this loop's `buf.clear()`
                    // and let quick-xml's buffer grow for the whole document.)
                    let txt = std::mem::take(&mut wt_buf);
                    let txt = if ruby_rt_depth > 0 {
                        if RICH && in_paragraph && table_stack.is_empty() {
                            ps.ruby.push_str(&txt);
                        }
                        String::new()
                    } else {
                        txt
                    };
                    if let Some(r) = revisions.last_mut() {
                        r.text.push_str(&txt);
                    }
                    if !txt.trim().is_empty() {
                        let page = pager.content();
                        if !table_stack.is_empty() {
                            table_page.get_or_insert(page);
                        } else if in_paragraph {
                            ps.page.get_or_insert(page);
                        }
                    }
                    if let Some(top) = table_stack.last_mut() {
                        if top.in_cell {
                            // Verbatim, like paragraph text (runs.rs).
                            top.current_cell.push_str(&txt);
                            if RICH {
                                top.cell_raw.push_str(&txt);
                            }
                        }
                    } else if in_paragraph {
                        // Verbatim: runs are joined exactly as written, and
                        // rendered once per paragraph by `Runs::segments`.
                        ps.runs.push_str(&txt);
                        if ps.in_run {
                            if RICH {
                                ps.run_raw.push_str(&txt);
                            }
                        } else {
                            ps.runs.close(false, false);
                            // An equation: a span of its own.
                            if RICH && !txt.is_empty() {
                                let linked = ps.in_hyperlink && !ps.hyperlink_rid.is_empty();
                                ps.spans.push(RichSpan {
                                    text: txt.clone(),
                                    bold: false,
                                    italic: false,
                                    underline: false,
                                    strike: false,
                                    superscript: false,
                                    subscript: false,
                                    link_rid: linked.then(|| ps.hyperlink_rid.clone()),
                                    link_anchor: ps
                                        .link_anchor
                                        .as_ref()
                                        .filter(|a| {
                                            ps.in_hyperlink
                                                && crate::shared::link_fits(
                                                    a.len(),
                                                    1,
                                                    &mut target_copies,
                                                )
                                        })
                                        .cloned(),
                                    field: field_type(&fields),
                                    link_url: field_link(&fields).filter(|u| {
                                        crate::shared::link_fits(u.len(), 1, &mut target_copies)
                                    }),
                                    ruby: None,
                                    hidden: false,
                                });
                            }
                        }
                        if ps.in_hyperlink {
                            ps.hyperlink_text.push_str(&txt);
                            // An equation is a run of the link too.
                            ps.link_runs += usize::from(!ps.in_run);
                        }
                    }
                } else if RICH && (qname_eq(name, b"ins") || qname_eq(name, b"moveTo")) {
                    if let Some(r) = revisions.pop() {
                        let into = if !table_stack.is_empty() {
                            Some(&mut table_revisions)
                        } else if in_paragraph {
                            Some(&mut ps.revisions)
                        } else {
                            // Wrapped around whole paragraphs.
                            let rich = blocks.last_mut().and_then(|b| b.rich.as_mut());
                            rich.map(|r| &mut r.revisions)
                        };
                        keep_revision(r, &mut revision_bytes, into);
                    }
                } else if RICH && qname_eq(name, b"rubyBase") && !ps.ruby.is_empty() {
                    // ponytail: a base of differently formatted runs carries
                    // the reading on its first one.
                    let from = ps.ruby_from.min(ps.spans.len());
                    let mut base = coalesce(ps.spans.split_off(from));
                    if let Some(first) = base.first_mut() {
                        first.ruby = Some(std::mem::take(&mut ps.ruby));
                    }
                    ps.spans.append(&mut base);
                } else if qname_eq(name, b"drawing") {
                    if ps.drawing_depth == 1 {
                        if ps.drawing_shows {
                            ps.has_drawing = true;
                            ps.drawings += 1;
                        } else {
                            ps.shape = true;
                        }
                    }
                    ps.drawing_depth = ps.drawing_depth.saturating_sub(1);
                    // Only unwind the table counter for drawings that actually
                    // opened inside a table — decrementing on every </w:drawing>
                    // drove it negative, so the `> 0` guard below never passed
                    // and no table image was ever harvested.
                    if table_drawing_depth > 0 {
                        table_drawing_depth -= 1;
                        table_pending_alt = None;
                    }
                } else if qname_eq(name, b"hyperlink") && in_paragraph {
                    let anchor = ps.hyperlink_text.trim().to_string();
                    // Every run of the link gets its target: past the budget
                    // the runs keep their text and there is no link.
                    let copies = ps.link_runs.max(1);
                    let fits = links.get(&ps.hyperlink_rid).is_none_or(|u| {
                        crate::shared::link_fits(u.len(), copies, &mut link_copies)
                    });
                    if !fits {
                        for s in ps.spans.iter_mut().skip(ps.link_from) {
                            s.link_rid = None;
                        }
                        ps.hyperlink_rid.clear();
                    }
                    if !anchor.is_empty() && !ps.hyperlink_rid.is_empty() {
                        ps.hyperlinks.push((anchor, ps.hyperlink_rid.clone()));
                    }
                    ps.in_hyperlink = false;
                    ps.hyperlink_rid.clear();
                    ps.hyperlink_text.clear();
                    ps.link_anchor = None;
                } else if qname_eq(name, b"rPr") {
                    ps.in_rpr = false;
                } else if qname_eq(name, b"r") && in_paragraph {
                    ps.link_runs += usize::from(ps.in_hyperlink);
                    if RICH && !ps.run_raw.is_empty() {
                        let link_rid = (ps.in_hyperlink && !ps.hyperlink_rid.is_empty())
                            .then(|| ps.hyperlink_rid.clone());
                        let link_anchor = ps
                            .link_anchor
                            .as_ref()
                            .filter(|a| {
                                ps.in_hyperlink
                                    && crate::shared::link_fits(a.len(), 1, &mut target_copies)
                            })
                            .cloned();
                        ps.spans.push(RichSpan {
                            text: std::mem::take(&mut ps.run_raw),
                            bold: ps.bold,
                            italic: ps.italic,
                            underline: ps.underline,
                            strike: ps.strike,
                            superscript: ps.superscript,
                            subscript: ps.subscript,
                            link_rid,
                            link_anchor,
                            field: field_type(&fields),
                            link_url: field_link(&fields).filter(|u| {
                                crate::shared::link_fits(u.len(), 1, &mut target_copies)
                            }),
                            ruby: None,
                            hidden: hide.run_hidden,
                        });
                    }
                    // Emphasis is applied when the paragraph is rendered
                    // (runs.rs), over merged runs — not per run here.
                    ps.runs.close(ps.bold, ps.italic);
                    ps.in_run = false;
                    ps.in_rpr = false;
                    ps.bold = false;
                    ps.italic = false;
                } else if RICH && qname_eq(name, b"instrText") {
                    in_instr = false;
                } else if RICH && qname_eq(name, b"fldSimple") {
                    fields.pop();
                } else if RICH && qname_eq(name, b"sdtPr") {
                    sdt_pr_depth = sdt_pr_depth.saturating_sub(1);
                    // A run-level control sits INSIDE a paragraph that has
                    // already started; attach it to that paragraph.
                    if sdt_pr_depth == 0 && in_paragraph && ps.control.is_none() {
                        ps.control = sdt_stack.last().and_then(|c| c.copy(&mut copies));
                    }
                } else if RICH && qname_eq(name, b"sdt") {
                    sdt_stack.pop();
                } else if qname_eq(name, b"trPr") {
                    if let Some(top) = table_stack.last_mut() {
                        top.in_tr_pr = false;
                    }
                } else if qname_eq(name, b"tc") {
                    // The cell's first grid column.
                    let at = table_stack.last().map_or(0, |top| top.col as usize);
                    if let Some(top) = table_stack.last_mut().filter(|_| RICH) {
                        let span = top.cell_span.max(1) as u32;
                        let notes = top.rich_notes();
                        let (text, blocks) = top.take_rich_cell();
                        let cell = RichCell {
                            text,
                            colspan: span,
                            vmerge: top.vmerge,
                            col: top.col,
                            blocks,
                            hidden: top.cell_hidden,
                            notes,
                        };
                        top.rich_row.push(cell);
                    }
                    if let Some(top) = table_stack.last_mut() {
                        // Columns `w:gridBefore` skipped are empty, and end
                        // any merge above them.
                        while top.current_row.len() < at {
                            if let Some(above) =
                                top.vmerge_col_content.get_mut(top.current_row.len())
                            {
                                *above = None;
                            }
                            top.current_row.push(String::new());
                        }
                        let marked = top.marked_cell();
                        let raw_cell = super::runs::plain(&std::mem::take(&mut top.current_cell));

                        // A merged cell repeats the text it is merged with. One
                        // that continues nothing is a cell of its own, or its
                        // text would be lost.
                        let above = top
                            .cur_cell_is_vmerge_continuation
                            .then(|| top.vmerge_col_content.get(at).cloned().flatten())
                            .flatten();
                        let continues = above.is_some();
                        // Word shows the merged cell's content only: this
                        // cell's pictures go unused, like its text.
                        if continues {
                            table_images.truncate(top.pictures_mark.0);
                            table_pictures = top.pictures_mark.1;
                        }
                        let cell = above.unwrap_or_else(|| raw_cell.as_str().into());
                        // A covered cell's note references go unused too.
                        if let Some((text, refs)) = marked.filter(|_| !continues) {
                            let row = top.rows.len();
                            top.marked.push((row, top.current_row.len(), text, refs));
                        }

                        let span = top.cell_span.max(1);
                        for i in 0..span {
                            // Update vmerge_col_content for each spanned column
                            let abs_col = at + i;
                            if !continues {
                                if top.vmerge_col_content.len() <= abs_col {
                                    top.vmerge_col_content.resize(abs_col + 1, None);
                                }
                                top.vmerge_col_content[abs_col] =
                                    (top.vmerge == VMerge::Restart).then(|| cell.clone());
                            }
                            let copy = match i == 0 && !continues {
                                true => cell.to_string(),
                                false => repeated(&cell, &mut repeat_budget).unwrap_or_default(),
                            };
                            top.current_row.push(copy);
                        }

                        top.col = top.col.saturating_add(span as u32);
                        top.in_cell = false;
                        top.cell_span = 1;
                        top.cur_cell_is_vmerge_continuation = false;
                    }
                } else if qname_eq(name, b"tr") {
                    if let Some(top) = table_stack.last_mut() {
                        if !top.rich_row.is_empty() {
                            let cells = std::mem::take(&mut top.rich_row);
                            top.rich_rows.push(RichRow {
                                cells,
                                header: top.in_header_row,
                            });
                        }
                        if !top.current_row.is_empty() {
                            let row = std::mem::take(&mut top.current_row);
                            top.header_row_flags.push(top.in_header_row);
                            top.rows.push(row);
                        }
                        top.in_header_row = false;
                        top.in_tr_pr = false;
                    }
                } else if qname_eq(name, b"tbl") {
                    if let Some(mut state) = table_stack.pop() {
                        let rich_table = RichTable {
                            rows: std::mem::take(&mut state.rich_rows),
                        };
                        let deep = table_stack.len() >= MAX_NESTED_TABLES;
                        if let Some(parent) = table_stack.last_mut() {
                            // Nested table: inline-flatten into the cell
                            // currently being built in the parent. Past the
                            // depth limit that text is all the JSON has too.
                            let inline = render_table_inline(&state);
                            let raw_at = if !deep {
                                table_nested += 1;
                                parent.push_cell_block(CellBlock::Table(rich_table));
                                None
                            } else if RICH {
                                Some(parent.flatten_rich(rich_table, &inline))
                            } else {
                                None
                            };
                            parent.nested_references(&state, raw_at);
                            if !inline.is_empty() {
                                if !parent.current_cell.is_empty()
                                    && !parent.current_cell.ends_with(' ')
                                {
                                    parent.current_cell.push(' ');
                                }
                                parent.current_cell.push_str(&inline);
                                // Text after the table is a new word; a
                                // closing space is trimmed with the cell.
                                parent.current_cell.push(' ');
                            }
                        } else {
                            let rendered = render_table_markdown(&state);
                            let notes = super::notes::table_notes(&state, &rich_table);
                            let ids = |endnotes: bool| -> Vec<String> {
                                let refs = notes.iter().flat_map(|n| &n.refs);
                                refs.filter(|r| r.0 == endnotes)
                                    .map(|r| r.1.clone())
                                    .collect()
                            };
                            let (footnote_refs, endnote_refs) = (ids(false), ids(true));
                            // A table whose cells hold only pictures renders as
                            // empty text — but it still has content. Emitting
                            // nothing here discarded the images with it.
                            if !rendered.is_empty() || !table_images.is_empty() {
                                blocks.push(DocxBlock {
                                    kind: DocxBlockKind::Table,
                                    text: rendered,
                                    has_drawing: !table_images.is_empty(),
                                    is_list: false,
                                    list_level: 0,
                                    heading_style: None,
                                    outline_level: None,
                                    page_break: false,
                                    section_break: false,
                                    rendered_page_break: false,
                                    image_alt: None,
                                    image_rid: None,
                                    images: std::mem::take(&mut table_images),
                                    footnote_refs,
                                    endnote_refs,
                                    notes: notes.map(Box::new),
                                    num_id: None,
                                    hyperlinks: Vec::new(),
                                    alt_chunk_rid: None,
                                    continuation: false,
                                    number: None,
                                    page: table_page,
                                    pictures: table_pictures,
                                    nested_tables: table_nested,
                                    cell_numbers: std::mem::take(&mut table_numbers),
                                    in_text_box: txbx_depth > 0,
                                    json_id: 0,
                                    image_ids: Vec::new(),
                                    rich: RICH.then(|| {
                                        Box::new(Rich {
                                            table: Some(rich_table),
                                            control: sdt_stack
                                                .last()
                                                .and_then(|c| c.copy(&mut copies)),
                                            revisions: std::mem::take(&mut table_revisions),
                                            ..Rich::default()
                                        })
                                    }),
                                    chart: None,
                                    object: None,
                                    drawings: 0,
                                    shape: false,
                                    hidden: hide.table,
                                });
                            }
                            let boxed = txbx_depth > 0;
                            for chart in table_charts.drain(..) {
                                blocks.push(chart_block(chart, false, table_page, boxed));
                            }
                            for object in table_objects.drain(..) {
                                blocks.push(DocxBlock {
                                    has_drawing: true,
                                    object,
                                    in_text_box: boxed,
                                    ..DocxBlock::empty(DocxBlockKind::Paragraph, table_page)
                                });
                            }
                            if let Some(outer) = around_table.take() {
                                ps = outer;
                                in_paragraph = true;
                            }
                        }
                    }
                } else if qname_eq(name, b"p") {
                    if in_paragraph {
                        // Also treat style-named list paragraphs (e.g. "ListNumber",
                        // "ListBullet") as list items even when <w:numPr> is absent.
                        let style_ref = ps.style.as_deref().unwrap_or("");
                        let is_list = ps.is_list || is_list_style(style_ref);
                        // A commented range names its comment twice: where it
                        // starts and at its reference.
                        let mut seen = HashSet::new();
                        ps.comments.retain(|id| seen.insert(id.clone()));
                        let mut first_rich = RICH.then(|| {
                            Box::new(Rich {
                                spans: coalesce(std::mem::take(&mut ps.spans)),
                                bookmarks: std::mem::take(&mut ps.bookmarks),
                                comments: std::mem::take(&mut ps.comments),
                                control: ps.control.take(),
                                revisions: std::mem::take(&mut ps.revisions),
                                ..Rich::default()
                            })
                        });

                        let mut segments = ps.runs.segments();
                        let first_block = blocks.len();
                        // Before `images` is moved out below.
                        let pictures = ps.images.len() as u32;
                        if segments.len() <= 1 {
                            // Normal case — no soft breaks, emit one block.
                            blocks.push(DocxBlock {
                                kind: DocxBlockKind::Paragraph,
                                text: segments.pop().unwrap_or_default(),
                                has_drawing: ps.has_drawing,
                                is_list,
                                list_level: ps.list_level,
                                heading_style: ps.style.take(),
                                outline_level: ps.outline_lvl.take(),
                                page_break: ps.page_break,
                                section_break: ps.section_break,
                                rendered_page_break: ps.rendered_break,
                                image_alt: ps.image_alt.take(),
                                image_rid: ps.image_rid.take(),
                                images: std::mem::take(&mut ps.images),
                                footnote_refs: std::mem::take(&mut ps.footnote_refs),
                                endnote_refs: std::mem::take(&mut ps.endnote_refs),
                                notes: None,
                                num_id: ps.num_id,
                                hyperlinks: std::mem::take(&mut ps.hyperlinks),
                                alt_chunk_rid: None,
                                continuation: false,
                                number: None,
                                page: ps.page,
                                pictures,
                                nested_tables: 0,
                                cell_numbers: Vec::new(),
                                in_text_box: txbx_depth > 0,
                                json_id: 0,
                                image_ids: Vec::new(),
                                rich: first_rich.take(),
                                chart: None,
                                object: ps.object.take(),
                                drawings: ps.drawings,
                                shape: ps.shape,
                                hidden: ps.hidden,
                            });
                        } else {
                            // Paragraph had soft line breaks — emit one block per segment.
                            for (i, sub_text) in segments.into_iter().enumerate() {
                                blocks.push(DocxBlock {
                                    kind: DocxBlockKind::Paragraph,
                                    text: sub_text,
                                    // Drawings and break signals only belong to the first
                                    // segment; subsequent ones are plain text continuations.
                                    has_drawing: ps.has_drawing && i == 0,
                                    is_list,
                                    list_level: ps.list_level,
                                    heading_style: ps.style.clone(),
                                    outline_level: ps.outline_lvl,
                                    page_break: ps.page_break && i == 0,
                                    section_break: ps.section_break && i == 0,
                                    rendered_page_break: ps.rendered_break && i == 0,
                                    image_alt: if i == 0 { ps.image_alt.clone() } else { None },
                                    image_rid: if i == 0 { ps.image_rid.clone() } else { None },
                                    images: if i == 0 {
                                        ps.images.clone()
                                    } else {
                                        Vec::new()
                                    },
                                    footnote_refs: if i == 0 {
                                        ps.footnote_refs.clone()
                                    } else {
                                        Vec::new()
                                    },
                                    endnote_refs: if i == 0 {
                                        ps.endnote_refs.clone()
                                    } else {
                                        Vec::new()
                                    },
                                    notes: None,
                                    num_id: ps.num_id,
                                    hyperlinks: if i == 0 {
                                        ps.hyperlinks.clone()
                                    } else {
                                        Vec::new()
                                    },
                                    alt_chunk_rid: None,
                                    continuation: i > 0,
                                    number: None,
                                    page: ps.page,
                                    pictures: if i == 0 { pictures } else { 0 },
                                    nested_tables: 0,
                                    cell_numbers: Vec::new(),
                                    in_text_box: txbx_depth > 0,
                                    json_id: 0,
                                    image_ids: Vec::new(),
                                    rich: if i == 0 { first_rich.take() } else { None },
                                    chart: None,
                                    object: if i == 0 { ps.object.take() } else { None },
                                    drawings: if i == 0 { ps.drawings } else { 0 },
                                    shape: ps.shape && i == 0,
                                    hidden: ps.hidden,
                                });
                            }
                            // Clear shared fields after all sub-blocks are emitted.
                            ps.style = None;
                            ps.outline_lvl = None;
                            ps.image_alt = None;
                            ps.footnote_refs.clear();
                            ps.endnote_refs.clear();
                            ps.hyperlinks.clear();
                        }
                        // Words only: anything else stays its own paragraph.
                        if ps.drop_cap
                            && blocks.len() == first_block + 1
                            && pictures == 0
                            && !ps.has_drawing
                            && !ps.section_break
                            && ps.charts.is_empty()
                        {
                            drop_cap = Some((first_block, ps.runs.clone(), ps.note_refs.clone()));
                        }
                        super::notes::attach(
                            &mut blocks[first_block..],
                            &ps.runs,
                            std::mem::take(&mut ps.note_refs),
                        );
                        ps.runs.clear();

                        for chart in std::mem::take(&mut ps.charts) {
                            blocks.push(chart_block(chart, true, ps.page, txbx_depth > 0));
                        }

                        in_paragraph = false;
                        ps.is_list = false;
                        ps.list_level = 0;
                        ps.num_id = None;
                        ps.in_hyperlink = false;
                        ps.hyperlink_rid.clear();
                        ps.hyperlink_text.clear();
                        ps.has_drawing = false;
                        ps.page_break = false;
                        ps.section_break = false;
                        ps.rendered_break = false;
                        ps.image_rid = None;
                        ps.drawing_depth = 0;
                        ps.in_run = false;
                        ps.in_rpr = false;
                        ps.bold = false;
                        ps.italic = false;
                        if let Some(outer) = para_stack.pop() {
                            ps = outer;
                            in_paragraph = true;
                        }
                    } else if let Some(top) = table_stack.last_mut() {
                        // Separate paragraphs within a table cell with a
                        // single space so multi-paragraph cells stay legible.
                        if top.in_cell
                            && !cell_cap
                            && !top.current_cell.is_empty()
                            && !top.current_cell.ends_with(' ')
                        {
                            top.current_cell.push(' ');
                        }
                        if RICH
                            && top.in_cell
                            && !cell_cap
                            && !top.cell_raw.is_empty()
                            && !top.cell_raw.ends_with('\n')
                        {
                            top.cell_raw.push('\n');
                        }
                    }
                }
            }
            Ok(Event::Text(t)) if in_instr => {
                if let (Some(f), Ok(v)) = (fields.last_mut(), t.decode()) {
                    f.0.push_str(&v);
                }
            }
            Ok(Event::Text(t)) if in_text => {
                let txt = match t.decode() {
                    Ok(v) => v.into_owned(),
                    Err(_) => String::new(),
                };
                wt_buf.push_str(&txt);
            }
            Ok(Event::CData(t)) if in_text => {
                let txt = String::from_utf8_lossy(t.as_ref());
                wt_buf.push_str(&txt);
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("Failed to parse word/document.xml stream: {e}")),
            _ => {}
        }
        buf.clear();
    }

    // Nothing at all from a part that does not read: not an empty document.
    if blocks.is_empty() && !closed {
        return Err("the main document part is broken: nothing in it can be read".into());
    }

    Ok((blocks, pager, sections.finish()))
}

/// `<w:gridSpan w:val="N"/>` on the open cell.
fn cell_span(top: &mut TableState, e: &quick_xml::events::BytesStart<'_>) {
    if let Some(v) = attr_val(e).and_then(|v| v.parse::<usize>().ok()) {
        if top.in_cell && v > 1 {
            top.cell_span = v.min(top.max_span());
        }
    }
}

fn revision(kind: &str, e: &quick_xml::events::BytesStart<'_>) -> Revision {
    Revision {
        kind: kind.into(),
        author: attr_named(e, b"author").filter(|s| !s.is_empty()),
        date: attr_named(e, b"date").filter(|s| !s.is_empty()),
        ..Revision::default()
    }
}

/// A tab or line break inside removed text, for its revision entry.
fn removed_break(e: &quick_xml::events::BytesStart<'_>, removed: &mut Option<Revision>) {
    if let Some(r) = removed {
        match e.local_name().as_ref() {
            b"tab" => r.text.push('\t'),
            b"br" | b"cr" => r.text.push('\n'),
            _ => {}
        }
    }
}

/// An empty one marks a paragraph or row, and has no text.
fn keep_revision(r: Revision, left: &mut usize, into: Option<&mut Vec<Revision>>) {
    let size = r.text.len()
        + r.author.as_ref().map_or(0, String::len)
        + r.date.as_ref().map_or(0, String::len)
        + 64;
    if let Some(into) = into.filter(|_| !r.text.is_empty() && size <= *left) {
        *left -= size;
        into.push(r);
    }
}

fn attr_named(e: &quick_xml::events::BytesStart<'_>, local: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| qname_eq(a.key, local))
        .map(|a| crate::entities::decode_attr(&a).trim().to_string())
}

fn attr_val(e: &quick_xml::events::BytesStart<'_>) -> Option<String> {
    attr_named(e, b"val")
}

/// Type of the innermost field currently displaying its result: the first
/// token of its instruction, upper-cased (producers write `ddeauto` too).
/// Instructions are split across several `w:instrText` runs in real files
/// (poi_02_45690.docm), so they are accumulated before this reads them.
fn field_type(fields: &[(String, bool)]) -> Option<String> {
    fields
        .iter()
        .rev()
        .find(|(_, shown)| *shown)
        .and_then(|(instr, _)| instr.split_whitespace().next())
        .map(|t| t.to_ascii_uppercase())
}

/// Record one `w:sdtPr` child on the innermost content control. Returns true
/// when the element was one of ours.
fn sdt_attr(e: &quick_xml::events::BytesStart<'_>, stack: &mut [RichControl]) -> bool {
    let Some(top) = stack.last_mut() else {
        return false;
    };
    match e.local_name().as_ref() {
        b"alias" => top.alias = attr_val(e).filter(|s| !s.is_empty()),
        b"tag" => top.tag = attr_val(e).filter(|s| !s.is_empty()),
        // The reliable placeholder signal. Bracketed text like "[Your Name]"
        // is NOT one: without this element it is real user data.
        b"showingPlcHdr" => top.placeholder = true,
        k @ (b"text" | b"richText" | b"date" | b"comboBox" | b"dropDownList" | b"checkbox"
        | b"docPartObj" | b"docPartList" | b"picture" | b"citation" | b"group"
        | b"bibliography" | b"equation") => {
            if top.kind.is_none() {
                top.kind = Some(String::from_utf8_lossy(k).to_string());
            }
        }
        _ => return false,
    }
    true
}

/// URL of the innermost displayed HYPERLINK field: its first quoted argument,
/// plus `\l "bookmark"` as a fragment. Instructions are free text split across
/// runs, so this reads the accumulated instruction, not a single run.
fn field_link(fields: &[(String, bool)]) -> Option<String> {
    let (instr, _) = fields.iter().rev().find(|(_, shown)| *shown)?;
    let mut words = instr.trim_start();
    words = words
        .strip_prefix("HYPERLINK")
        .or_else(|| words.strip_prefix("hyperlink"))?;
    let quoted = |s: &str| -> Option<String> {
        let start = s.find('"')? + 1;
        let end = s[start..].find('"')? + start;
        Some(s[start..end].to_string())
    };
    let (target, rest) = match words.trim_start().strip_prefix("\\l") {
        Some(_) => (None, words),
        None => (quoted(words), words),
    };
    let anchor = rest.find("\\l").and_then(|i| quoted(&rest[i + 2..]));
    match (target.filter(|t| !t.is_empty()), anchor) {
        (Some(t), Some(a)) => Some(format!("{t}#{a}")),
        (Some(t), None) => Some(t),
        (None, Some(a)) => Some(format!("#{a}")),
        (None, None) => None,
    }
}

#[cfg(test)]
mod field_link_tests {
    use super::field_link;

    #[test]
    fn hyperlink_field_urls_and_bookmarks() {
        let f = |s: &str| field_link(&[(s.to_string(), true)]);
        assert_eq!(
            f(r#" HYPERLINK "http://ru.wikipedia.org/wiki/X" "#).as_deref(),
            Some("http://ru.wikipedia.org/wiki/X")
        );
        assert_eq!(
            f(r#"HYPERLINK "http://a.org/p" \l "bib1" \o """#).as_deref(),
            Some("http://a.org/p#bib1")
        );
        assert_eq!(f(r#"HYPERLINK \l "_Toc1""#).as_deref(), Some("#_Toc1"));
        assert_eq!(f(" PAGE "), None);
    }
}
