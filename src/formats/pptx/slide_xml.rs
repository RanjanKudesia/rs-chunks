//! The slide XML parser and whole-deck slide reading.

use super::archive::{find_notes_for_slide, parse_notes_xml, read_zip_entry, PptxArchive};
use super::slide_model::SlideContent;
use super::slide_walk::Item;

// ── Slide content for the chunk modes ──────────────────────────────────────────

/// The chunk modes' view of a slide, derived from the one slide walker
/// (`slide_walk`): plain text only; a shape's paragraphs joined by newlines into
/// one body paragraph (the first title shape's into the title); a table's rows
/// as `cell | cell` lines, a row that is blank once joined dropped.
pub fn parse_slide_xml(xml_bytes: &[u8]) -> Result<SlideContent, String> {
    let w = super::slide_walk::walk(xml_bytes)?;
    let mut slide = SlideContent {
        has_table: w.has_table,
        diagram_rids: w.diagram_rids,
        chart_rids: w.chart_rids,
        ..SlideContent::default()
    };
    for item in w.items {
        match item {
            Item::Shape { is_title, paras } => {
                let combined = paras.iter().map(|p| p.plain()).collect::<Vec<_>>().join("\n").trim().to_string();
                if combined.is_empty() {
                    continue;
                }
                if is_title && slide.title.is_none() {
                    slide.title = Some(combined);
                } else {
                    slide.body_paragraphs.push(combined);
                }
            }
            // A blank cell is a POSITION, not noise: it stays, so a value keeps
            // its column (oxml_03_2006Calendar: Feb 1st 2006 under WEDNESDAY).
            // A row blank once joined is a spacer and is dropped.
            Item::Table { rows, .. } => {
                let text = rows
                    .iter()
                    .map(|r| r.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join(" | "))
                    .filter(|r| !r.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    slide.body_paragraphs.push(text);
                }
            }
            Item::Picture { .. } | Item::Background { .. } => {}
        }
    }
    Ok(slide)
}

/// Read and parse all slides from the archive. Returns (slide_number, SlideContent) pairs
/// in sorted order; does not filter out empty slides — callers decide what to skip.
pub fn read_all_slides(
    archive: &mut PptxArchive,
    slide_names: &[(usize, String)],
) -> Result<Vec<(usize, SlideContent)>, String> {
    let mut slides = Vec::with_capacity(slide_names.len());
    for (slide_num, name) in slide_names {
        let xml_bytes = read_zip_entry(archive, name)?;
        let mut slide = parse_slide_xml(&xml_bytes)?;
        // SmartArt keeps its text in a sibling part, so pull it in and append it
        // to the body — otherwise every diagram label is silently dropped.
        // Best-effort: a broken diagram must not fail the slide.
        for part in super::diagram::resolve_diagram_parts(archive, name, &slide.diagram_rids) {
            if let Ok(bytes) = read_zip_entry(archive, &part) {
                slide
                    .body_paragraphs
                    .extend(super::diagram::parse_diagram_xml(&bytes));
            }
        }
        // Charts, same shape. The rows are pushed as body paragraphs so every
        // chunking mode picks them up through `all_text()`.
        for part in super::chart::resolve_chart_parts(archive, name, &slide.chart_rids) {
            if let Ok(bytes) = read_zip_entry(archive, &part) {
                let rows = super::chart::parse_chart_xml(&bytes);
                if !rows.is_empty() {
                    slide.body_paragraphs.push("Chart".to_string());
                    for row in rows {
                        slide.body_paragraphs.push(row.join(" | "));
                    }
                }
            }
        }
        // Load speaker notes via the slide's .rels file (best-effort; ignore failures).
        if let Some(notes_path) = find_notes_for_slide(archive, name) {
            if let Ok(notes_bytes) = read_zip_entry(archive, &notes_path) {
                slide.notes_text = parse_notes_xml(&notes_bytes);
            }
        }
        slides.push((*slide_num, slide));
    }
    Ok(slides)
}

#[cfg(test)]
mod cdata_tests {
    /// CDATA inside `<a:t>` is text, and dropping it lost the whole paragraph.
    ///
    /// There was no `CData` arm, so the event fell through `_ => {}` and the
    /// paragraph vanished from `get_chunks` while `get_markdown` kept it — the
    /// third way these two parsers disagreed. No fixture contains CDATA (Power-
    /// Point never writes it), so only a synthetic input can pin this.
    #[test]
    fn cdata_in_a_text_run_is_not_dropped() {
        let xml = br#"<?xml version="1.0"?>
<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree>
 <p:sp><p:txBody>
  <a:p><a:r><a:t><![CDATA[Quarterly review notes]]></a:t></a:r></a:p>
  <a:p><a:r><a:t>before <![CDATA[middle]]> after</a:t></a:r></a:p>
 </p:txBody></p:sp>
</p:spTree></p:cSld></p:sld>"#;

        let slide = super::parse_slide_xml(xml).expect("slide must parse");
        let text = slide.all_text();
        assert!(
            text.contains("Quarterly review notes"),
            "a CDATA-only paragraph was dropped: {text:?}"
        );
        assert!(
            text.contains("before middle after"),
            "CDATA mixed with text was dropped: {text:?}"
        );
    }
}
