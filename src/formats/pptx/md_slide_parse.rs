//! Slide -> the markdown block stream (`SlideMarkdownContent`), derived from
//! the one slide walker (`slide_walk`). The rules are markdown's own: each
//! run wrapped in its emphasis and link, a paragraph a list item when it has
//! (or, outside a title, does not refuse) a bullet, a title's paragraphs joined
//! by a space, tables kept with blank rows, pictures and the background picture
//! as image blocks.

use std::collections::HashMap;

use super::md_blocks::{SlideBlock, SlideMarkdownContent};
use super::slide_walk::{Item, Para, Walked};

/// A paragraph's markdown. Adjacent runs with the same emphasis and link are
/// merged, then each group's non-whitespace core is wrapped in its emphasis
/// (`ooxml_runs::emit`, as DOCX) and its link; runs join verbatim; repeated
/// spaces collapse. (Was: each run wrapped and space-joined.)
fn md_text(p: &Para, rels: &HashMap<String, String>) -> String {
    use crate::formats::ooxml_runs::{emit, plain, BOLD, ITALIC};
    let url = |r: &super::slide_walk::Run| r.link_rid.as_ref().and_then(|id| rels.get(id));
    let mut out = String::new();
    let mut i = 0;
    while i < p.runs.len() {
        let first = &p.runs[i];
        let key = (first.bold, first.italic, url(first));
        let mut text = String::new();
        while i < p.runs.len() && (p.runs[i].bold, p.runs[i].italic, url(&p.runs[i])) == key {
            text.push_str(&p.runs[i].text);
            i += 1;
        }
        let bits = (key.0 as u8 * BOLD) | (key.1 as u8 * ITALIC);
        match key.2 {
            Some(u) if !text.trim().is_empty() => {
                let core = text.trim();
                out.push_str(&text[..text.len() - text.trim_start().len()]);
                out.push('[');
                emit(&mut out, core, bits);
                out.push_str(&format!("]({u})"));
                out.push_str(&text[text.trim_end().len()..]);
            }
            _ => emit(&mut out, &text, bits),
        }
    }
    plain(&out)
}

pub(super) fn markdown_of(w: &Walked, rels: &HashMap<String, String>) -> SlideMarkdownContent {
    let mut slide = SlideMarkdownContent::default();
    for item in w.items.iter().cloned() {
        match item {
            Item::Shape {
                is_title, paras, ..
            } => {
                let blocks: Vec<SlideBlock> = paras
                    .iter()
                    .map(|p| {
                        let text = md_text(p, rels);
                        let inferred = !is_title && !p.explicit_none;
                        if p.has_bullet || (inferred && !p.numbered) {
                            SlideBlock {
                                number: p.number,
                                ..SlideBlock::list_item(text, p.level, p.numbered)
                            }
                        } else {
                            SlideBlock::paragraph(text)
                        }
                    })
                    .collect();
                if is_title && slide.title.is_none() {
                    if !blocks.is_empty() {
                        slide.title = Some(
                            blocks
                                .iter()
                                .map(|b| b.text.as_str())
                                .collect::<Vec<_>>()
                                .join(" "),
                        );
                    }
                } else {
                    slide.blocks.extend(blocks);
                }
            }
            Item::Table { rows, .. } => {
                if !rows.is_empty() {
                    let rows = rows
                        .into_iter()
                        .map(|r| r.into_iter().map(|c| c.text).collect())
                        .collect();
                    slide.blocks.push(SlideBlock::table(rows));
                }
            }
            Item::Picture { alt, rid } => slide.blocks.push(SlideBlock::image(alt, rid)),
            Item::Background { rid } => slide.blocks.push(SlideBlock::image(None, Some(rid))),
        }
    }
    slide
}

#[cfg(test)]
mod graphic_pointer_tests {
    // These pin the one slide walker (`slide_walk`), which records the pointers.
    /// `<c:chart>` and `<dgm:relIds>` are almost always self-closing, but a
    /// producer may write them in start/end form — and the arms existed only
    /// under `Empty`, so such a slide lost its chart and SmartArt text through
    /// `get_markdown` while `get_chunks` kept them. No fixture uses the
    /// start/end form, so this needs a synthetic input.
    #[test]
    fn a_start_form_chart_pointer_is_recorded() {
        let xml = br#"<?xml version="1.0"?>
<p:sld xmlns:p="p" xmlns:a="a" xmlns:c="c" xmlns:dgm="dgm" xmlns:r="r">
 <p:cSld><p:spTree>
  <p:graphicFrame><a:graphic><a:graphicData>
    <c:chart r:id="rId9"></c:chart>
  </a:graphicData></a:graphic></p:graphicFrame>
  <p:graphicFrame><a:graphic><a:graphicData>
    <dgm:relIds r:dm="rId12"></dgm:relIds>
  </a:graphicData></a:graphic></p:graphicFrame>
 </p:spTree></p:cSld></p:sld>"#;

        let slide = super::super::slide_walk::walk(xml).expect("slide must parse");
        assert_eq!(
            slide.chart_rids,
            vec!["rId9".to_string()],
            "a start/end-form <c:chart> pointer was missed"
        );
        assert_eq!(
            slide.diagram_rids,
            vec!["rId12".to_string()],
            "a start/end-form <dgm:relIds> pointer was missed"
        );
    }

    /// The self-closing form, which is what real decks use, must be unchanged.
    #[test]
    fn the_self_closing_form_still_works() {
        let xml = br#"<?xml version="1.0"?>
<p:sld xmlns:p="p" xmlns:a="a" xmlns:c="c" xmlns:r="r">
 <p:cSld><p:spTree><p:graphicFrame><a:graphic><a:graphicData>
   <c:chart r:id="rId3"/>
 </a:graphicData></a:graphic></p:graphicFrame></p:spTree></p:cSld></p:sld>"#;
        let slide = super::super::slide_walk::walk(xml).expect("slide must parse");
        assert_eq!(slide.chart_rids, vec!["rId3".to_string()]);
    }
}
