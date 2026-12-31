use super::common::{list_item, parse_page, HtmlBlockType};
use crate::formats::md::common::fenced;
use crate::formats::md::inline::{escape_block_start, literal};
use crate::formats::md::list::{writable, MarkerValues, MdList};

fn escape_pipe(s: &str) -> String {
    s.replace('|', "\\|").replace(['\n', '\r'], " ")
}

pub(crate) fn blocks_to_markdown(blocks: &[super::common::HtmlBlock]) -> String {
    let mut parts: Vec<String> = Vec::new();

    for block in blocks {
        let md = match block.block_type {
            HtmlBlockType::Image => continue,
            HtmlBlockType::Heading => {
                let level = (block.heading_level as usize).clamp(1, 6);
                let hashes = "#".repeat(level);
                format!("{} {}", hashes, literal(block.content.trim()))
            }
            HtmlBlockType::Paragraph => {
                escape_block_start(&literal(block.content.trim())).into_owned()
            }
            HtmlBlockType::Code => fenced("", block.content.trim_end()),
            HtmlBlockType::List => {
                let guarded = |text| escape_block_start(&literal(text)).into_owned();
                let mut list = MdList::default();
                let mut out = String::new();
                let numbered = block.markers.iter().any(Option::is_some);
                let mut values = MarkerValues::default();
                // The level of the numbered item just written.
                let mut in_item = None;
                for (i, item) in block.content.lines().enumerate() {
                    let (level, text) = list_item(item);
                    let text = text.trim_end();
                    if !text.is_empty() {
                        let level = level as u8;
                        let marker = block.markers.get(i).and_then(Option::as_deref);
                        let number = marker.and_then(|m| values.read(level, m)).filter(writable);
                        // One more paragraph of a numbered item.
                        if marker.is_none() && in_item == Some(level) {
                            out.push_str(&list.paragraph(level, &guarded(text)));
                            continue;
                        }
                        in_item = match marker {
                            Some(_) => Some(level),
                            None => in_item.filter(|&l| l < level),
                        };
                        // A list with numbers says which lines have none.
                        let ordered = if numbered {
                            number.is_some()
                        } else {
                            block.is_ordered
                        };
                        out.push_str(&list.line(0, level, ordered, number, marker, &guarded(text)));
                    }
                }
                out.trim_end().to_string()
            }
            HtmlBlockType::Table => {
                let rows: Vec<Vec<String>> = block
                    .content
                    .lines()
                    .map(|row| {
                        row.split(" | ")
                            .map(|cell| escape_pipe(&literal(cell.trim())))
                            .collect()
                    })
                    .filter(|row: &Vec<String>| !row.is_empty())
                    .collect();

                if rows.is_empty() {
                    continue;
                }
                let max_cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);

                let mut out = String::new();
                for (i, row) in rows.iter().enumerate() {
                    out.push('|');
                    for col in 0..crate::shared::row_width(row.len(), rows.len(), max_cols) {
                        let cell = row.get(col).map(String::as_str).unwrap_or("");
                        out.push(' ');
                        out.push_str(cell);
                        out.push_str(" |");
                    }
                    out.push('\n');
                    if i == 0 {
                        out.push('|');
                        for _ in 0..max_cols {
                            out.push_str(" --- |");
                        }
                        out.push('\n');
                    }
                }
                out.trim_end().to_string()
            }
        };

        if !md.trim().is_empty() {
            parts.push(md);
        }
    }

    parts.join("\n\n").trim().to_string()
}

pub(crate) fn html_to_markdown_str(html: &str) -> String {
    blocks_to_markdown(&parse_page(html))
}
