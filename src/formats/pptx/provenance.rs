//! Chunk → block provenance for PowerPoint.
//!
//! Every mode emits the slides' text (`SlideContent::all_text`; the sentence
//! mode title and paragraphs only) in order and changes nothing but
//! whitespace. So a chunk is walked, whitespace aside, against the text of
//! its slides, from where the previous chunk stopped or from the start of
//! its first slide; the blocks passed over are the ones it holds.

use std::collections::HashSet;

use super::common::{ChunkRecordInput, ContentType};
use super::slide_walk::Item;
use super::source::Source;

/// The blocks that hold the text of a hidden shape.
fn hidden_blocks(src: &Source, owners: &[super::json::Owners]) -> HashSet<usize> {
    let mut out = HashSet::new();
    for (slide, owners) in src.slides.iter().zip(owners) {
        for (item, ids) in slide.walked.items.iter().zip(&owners.items) {
            if let Item::Shape { hidden: true, .. } | Item::Table { hidden: true, .. } = item {
                out.extend(ids);
            }
        }
        let diagrams = slide.diagrams.iter().zip(&slide.hidden_diagrams);
        let diagrams = diagrams.filter(|(d, _)| !d.is_empty());
        let charts = owners.charts.iter().zip(&slide.hidden_charts);
        let parts = owners.diagrams.iter().zip(diagrams.map(|(_, h)| h));
        out.extend(parts.chain(charts).filter(|(_, h)| **h).map(|(id, _)| *id));
    }
    out
}

/// A slide's text without whitespace, and where each block's run of it ends.
#[derive(Default)]
struct SlideText {
    number: u64,
    text: String,
    runs: Vec<(usize, Option<usize>)>,
}

impl SlideText {
    fn push(&mut self, text: &str, block: Option<usize>) {
        self.text
            .extend(text.chars().filter(|c| !c.is_whitespace()));
        self.runs.push((self.text.len(), block));
    }
}

fn slide_texts(src: &Source, sentences: bool, owners: &[super::json::Owners]) -> Vec<SlideText> {
    src.slides
        .iter()
        .zip(owners)
        .zip(src.slide_contents())
        .map(|((slide, owners), (number, content))| {
            // The text's parts in `SlideContent` order, each a list of
            // (text, block): the first title shape with text, the other
            // shapes and tables, SmartArt paragraphs, chart rows.
            let mut parts: Vec<Vec<(String, usize)>> = Vec::new();
            let mut titled = false;
            for (item, ids) in slide.walked.items.iter().zip(&owners.items) {
                match item {
                    Item::Shape {
                        is_title, paras, ..
                    } => {
                        let part: Vec<_> = paras
                            .iter()
                            .map(|p| p.plain())
                            .zip(ids.iter().copied())
                            .collect();
                        if part.iter().all(|(t, _)| t.trim().is_empty()) {
                            continue;
                        }
                        if *is_title && !titled {
                            titled = true;
                            parts.insert(0, part);
                        } else {
                            parts.push(part);
                        }
                    }
                    // Every cell, merged ones too, as the chunk text joins them.
                    Item::Table { rows, .. } => {
                        let rows = rows
                            .iter()
                            .map(|r| {
                                r.iter()
                                    .map(|c| c.text.as_str())
                                    .collect::<Vec<_>>()
                                    .join(" | ")
                            })
                            .filter(|r| !r.trim().is_empty());
                        parts.push(rows.zip(ids.iter().copied().cycle()).collect());
                    }
                    Item::Picture { .. } | Item::Background { .. } => {}
                }
            }
            for (texts, id) in slide
                .diagrams
                .iter()
                .filter(|d| !d.is_empty())
                .zip(&owners.diagrams)
            {
                parts.extend(texts.iter().map(|t| vec![(t.clone(), *id)]));
            }
            let charts = slide.chart_titles.iter().zip(&slide.charts);
            for ((titles, rows), id) in charts.zip(&owners.charts) {
                parts.push(vec![("Chart".into(), *id)]);
                parts.extend(titles.iter().map(|t| vec![(t.clone(), *id)]));
                parts.extend(rows.iter().map(|r| vec![(r.join(" | "), *id)]));
            }
            parts.retain(|p| p.iter().any(|(t, _)| !t.trim().is_empty()));

            let mut s = SlideText {
                number: number as u64,
                ..Default::default()
            };
            // As `all_text`: "Table:" stands before the first table.
            let mark =
                (!sentences && content.has_table).then(|| usize::from(titled) + content.table_at);
            for (i, part) in parts.iter().enumerate() {
                if mark == Some(i) {
                    s.push("Table:", None);
                }
                for (text, block) in part {
                    s.push(text, Some(*block));
                }
            }
            if let Some(notes) = content
                .notes_text
                .as_deref()
                .filter(|n| !sentences && !n.trim().is_empty())
            {
                s.push("[Notes]", None);
                s.push(notes, None);
            }
            s
        })
        .collect()
}

/// Walk `chunk` (no whitespace) from `at` in `slides[i]`, moving to a later
/// slide — a named section may skip some — when one is used up.
fn walk(
    slides: &[SlideText],
    mut i: usize,
    mut at: usize,
    mut chunk: &str,
    last: usize,
) -> Option<(Vec<usize>, (usize, usize))> {
    let mut ids = Vec::new();
    loop {
        let s = &slides[i];
        let take = chunk.len().min(s.text.len() - at);
        // `get`: where the texts differ, `take` may fall inside a character.
        if s.text.get(at..at + take)? != chunk.get(..take)? {
            return None;
        }
        // The runs are in order, so the first that matters is found, not
        // scanned for: one slide can be cut into thousands of chunks.
        let skip = s.runs.partition_point(|r| r.0 <= at);
        let mut from = skip.checked_sub(1).map_or(0, |k| s.runs[k].0);
        for &(end, block) in &s.runs[skip..] {
            if from >= at + take {
                break;
            }
            if from < end {
                ids.extend(block);
            }
            from = end;
        }
        chunk = &chunk[take..];
        at += take;
        if chunk.is_empty() {
            return Some((ids, (i, at)));
        }
        i = (i + 1..=last).find(|&j| {
            let t = &slides[j].text;
            !t.is_empty() && (chunk.starts_with(t.as_str()) || t.starts_with(chunk))
        })?;
        at = 0;
    }
}

pub(super) fn stamp(src: &Source, mode: &str, records: &mut [ChunkRecordInput]) {
    let owners = if src.slides.iter().all(|s| s.owners.is_some()) {
        src.slides.iter().filter_map(|s| s.owners.clone()).collect()
    } else {
        super::json::owners(src)
    };
    let slides = slide_texts(src, mode == "sentence", &owners);
    let hidden = hidden_blocks(src, &owners);
    let mut cursor = (0, 0);
    let mut window = None;
    for r in records {
        // The slides' own text has no list numbers.
        let words = crate::list_number::unnumbered(&r.content);
        let chunk: String = words.chars().filter(|c| !c.is_whitespace()).collect();
        let bound = |k: usize| r.metadata["slide_range"][k].as_u64().unwrap_or(0);
        let place = |n: u64| slides.iter().position(|s| s.number == n);
        let (Some(first), Some(last)) = (place(bound(0)), place(bound(1))) else {
            continue;
        };
        // A named section's heading is the section's name, not slide text.
        let named = mode == "section"
            && !src.sections.is_empty()
            && r.content_type == ContentType::HeadingSection;
        let found = if named || chunk.is_empty() {
            None
        } else {
            // Windows overlap, so each starts over; the parts of one do not.
            let index = r.metadata["window_index"].as_u64();
            let same = std::mem::replace(&mut window, index) == index;
            let resumes = same && (first..=last).contains(&cursor.0);
            resumes
                .then(|| walk(&slides, cursor.0, cursor.1, &chunk, last))
                .flatten()
                .or_else(|| walk(&slides, first, 0, &chunk, last))
        };
        let ids = found.map_or_else(Vec::new, |(ids, end)| {
            cursor = end;
            ids
        });
        if ids.iter().any(|id| hidden.contains(id)) {
            r.metadata["has_hidden_text"] = true.into();
        }
        crate::shared::put_blocks(&mut r.metadata, ids);
    }
}
