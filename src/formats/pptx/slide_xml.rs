//! The slide XML parser and whole-deck slide reading.

use super::slide_model::SlideContent;
use super::slide_walk::{Item, Walked};

// ── Slide content for the chunk modes ──────────────────────────────────────────

/// The chunk modes' view of a slide, derived from the one slide walker
/// (`slide_walk`): plain text only; a shape's paragraphs joined by newlines into
/// one body paragraph (the first title shape's into the title); a table's rows
/// as `cell | cell` lines, a row that is blank once joined dropped.
pub fn parse_slide_xml(xml_bytes: &[u8]) -> Result<SlideContent, String> {
    Ok(content_of(&super::slide_walk::walk(xml_bytes)?))
}

pub(super) fn content_of(w: &Walked) -> SlideContent {
    let mut slide = SlideContent {
        diagram_rids: w.diagram_rids.clone(),
        chart_rids: w.chart_rids.clone(),
        ..SlideContent::default()
    };
    for item in &w.items {
        match item {
            Item::Shape {
                is_title, paras, ..
            } => {
                let combined = paras
                    .iter()
                    .map(|p| match &p.marker {
                        Some(n) => crate::list_number::mark(n, &p.plain()),
                        None => p.plain(),
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
                    .trim()
                    .to_string();
                if combined.is_empty() {
                    continue;
                }
                if *is_title && slide.title.is_none() {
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
                    .map(|r| {
                        r.iter()
                            .map(|c| c.text.as_str())
                            .collect::<Vec<_>>()
                            .join(" | ")
                    })
                    .filter(|r| !r.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    // An empty table says nothing, so it marks nothing.
                    if !slide.has_table {
                        slide.table_at = slide.body_paragraphs.len();
                    }
                    slide.has_table = true;
                    slide.body_paragraphs.push(text);
                }
            }
            Item::Picture { .. } | Item::Background { .. } => {}
        }
    }
    slide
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
