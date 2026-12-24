//! `.odt` / `.odp` OpenDocument chunking (markdown pipeline, with images).

mod changes;
pub mod container;
pub mod text;

use crate::chunk::Chunk;
use crate::error::{ChunkError, Result};
use crate::formats::md::common::{decode_body, MdBlockType};
use crate::formats::pipeline::{self, Loaded};
use crate::options::ChunkOptions;
use crate::shared::{cover, widen};
use container::{load as load_container, parse_meta, OdfKind};
use text::content_to_markdown;

fn kind_for(file_path: &str) -> Result<OdfKind> {
    let lower = file_path.to_ascii_lowercase();
    if lower.ends_with(".odt") {
        Ok(OdfKind::Text)
    } else if lower.ends_with(".odp") {
        Ok(OdfKind::Presentation)
    } else {
        Err(ChunkError::InvalidArg(format!(
            "Expected .odt or .odp file path, got: {file_path}"
        )))
    }
}

fn load(file_path: &str) -> Result<Loaded> {
    let bytes = std::fs::read(file_path).map_err(ChunkError::Io)?;
    load_bytes(&bytes, file_path)
}

/// No-filesystem entry (wasm/browser). `filename` routes `.odt` vs `.odp`.
pub fn chunk_from_bytes(
    data: &[u8],
    filename: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    chunk_odp(
        &load_bytes(data, filename)?,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

pub fn to_markdown_from_bytes(data: &[u8], filename: &str) -> Result<String> {
    Ok(load_bytes(data, filename)?.markdown)
}

/// `pipeline::chunk` plus the slide identity `.odp` needs. `.odt` has no
/// slides, so the pass is a no-op there.
fn chunk_odp(
    loaded: &Loaded,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    let mut chunks = pipeline::chunk(
        loaded,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    if loaded.metadata.get("source_type").and_then(|v| v.as_str()) == Some("odp") {
        inject_slide_metadata(&mut chunks);
        inject_slide_ranges(&mut chunks, loaded);
    }
    Ok(chunks)
}

/// Give `.odp` chunks the slide identity `.pptx` chunks already carry.
///
/// Slide identity existed only as an unstructured `## Slide N` markdown
/// heading, so a consumer had to string-parse `section_heading` to answer
/// "which slide is this?" — while the same question on a `.pptx` is a metadata
/// lookup. (#52)
///
/// The title is the slide's first line of text, which is what a reader would
/// call its title; `.odp` has no title element the way `.pptx` does.
fn inject_slide_metadata(chunks: &mut [Chunk]) {
    let mut slide: Option<u64> = None;
    let mut title: Option<String> = None;
    let mut titles: std::collections::HashMap<u64, String> = std::collections::HashMap::new();

    for chunk in chunks.iter_mut() {
        let heading_here = slide_number_of(chunk.content.trim());
        let heading_ctx = chunk
            .metadata
            .get("section_heading")
            .and_then(|v| v.as_str())
            .and_then(slide_number_of);

        if let Some(n) = heading_here {
            // The `## Slide N` heading chunk itself starts a new slide.
            slide = Some(n);
            title = None;
        } else if let Some(n) = heading_ctx {
            if slide != Some(n) {
                slide = Some(n);
                title = None;
            }
            if title.is_none() {
                title = chunk
                    .content
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .map(str::to_string);
            }
        }

        if let Some(n) = slide {
            if let Some(t) = &title {
                titles.entry(n).or_insert_with(|| t.clone());
            }
            if let Some(map) = chunk.metadata.as_object_mut() {
                map.insert("slide_number".into(), serde_json::json!(n));
            }
        }
    }

    // Second pass: the `## Slide N` heading chunk is emitted before the slide's
    // first line of text, so its title is not known yet on the way through.
    // Backfill it, rather than leave one chunk per slide with a null title
    // while its siblings have one.
    for chunk in chunks.iter_mut() {
        let Some(n) = chunk.metadata.get("slide_number").and_then(|v| v.as_u64()) else {
            continue;
        };
        let t = titles.get(&n).cloned();
        if let Some(map) = chunk.metadata.as_object_mut() {
            map.insert("slide_title".into(), serde_json::json!(t));
        }
    }
}

/// `slide_number` is one slide; a chunk holding several says which, as a
/// `.pptx` chunk's `slide_range` does.
fn inject_slide_ranges(chunks: &mut [Chunk], loaded: &Loaded) {
    let text = decode_body(loaded.markdown.as_bytes());
    let ids = loaded.ids.for_body(&loaded.markdown, &text);
    let (blocks, Some(ids)) = ids.parse(&text, false) else {
        return;
    };
    // Each block's slide: the last `## Slide N` heading above it. Numbers only
    // go up, so a slide's own text saying "Slide 2" is not a new one.
    let mut slides = std::collections::HashMap::new();
    let mut at = 0;
    for (block, ids) in blocks.iter().zip(ids) {
        if block.block_type == MdBlockType::Heading {
            let heading = block.content.trim_start_matches('#').trim();
            at = slide_number_of(heading).map_or(at, |n| at.max(u32::try_from(n).unwrap_or(at)));
        }
        if at > 0 {
            ids.into_iter().for_each(|id| widen(&mut slides, id, at));
        }
    }
    for chunk in chunks {
        let ids = chunk.metadata["blocks"].as_array().into_iter().flatten();
        let span = cover(ids.filter_map(|id| slides.get(&(id.as_u64()? as usize)).copied()));
        if let Some((first, last)) = span.filter(|(first, last)| first < last) {
            chunk.metadata["slide_range"] = serde_json::json!([first, last]);
        }
    }
}

/// `"Slide 4"` -> `Some(4)`.
fn slide_number_of(text: &str) -> Option<u64> {
    text.strip_prefix("Slide ")?.trim().parse().ok()
}

fn load_bytes(bytes: &[u8], filename: &str) -> Result<Loaded> {
    Ok(load_tracked(bytes, filename)?.0)
}

/// Each tracked change and the byte of the markdown it sits at.
type Changes = Vec<(crate::document::Revision, Option<usize>)>;

fn load_tracked(bytes: &[u8], filename: &str) -> Result<(Loaded, Changes)> {
    let kind = kind_for(filename)?;
    let container = load_container(bytes, kind).map_err(ChunkError::Parse)?;
    let (markdown, slide_count, changes) =
        content_to_markdown(&container.content_xml, kind, &container.image_names)
            .map_err(ChunkError::Parse)?;
    let meta = container
        .meta_xml
        .as_deref()
        .map(parse_meta)
        .unwrap_or_default();
    // Chunk metadata reports `dc:creator`, the last modifier.
    let (title, creator) = (meta.title, meta.last_modified_by);
    let metadata = match kind {
        OdfKind::Text => serde_json::json!({
            "source_type": "odt", "title": title, "creator": creator,
        }),
        OdfKind::Presentation => serde_json::json!({
            "source_type": "odp", "title": title, "creator": creator, "slide_count": slide_count,
        }),
    };
    let loaded = Loaded {
        markdown,
        images: container.images,
        metadata,
        records: None,
        ids: Default::default(),
    };
    Ok((loaded, changes))
}

pub fn chunk(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    chunk_odp(
        &load(file_path)?,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

pub fn chunk_with_options(file_path: &str, opts: &ChunkOptions) -> Result<Vec<Chunk>> {
    chunk_odp(
        &load(file_path)?,
        pipeline::mode_str(opts.mode)?,
        opts.window_size,
        opts.overlap,
        opts.sentences_per_chunk,
        opts.paragraphs_per_page,
    )
}

pub fn chunk_with_images(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    pipeline::chunk_with_images(
        &load(file_path)?,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

pub fn to_markdown(file_path: &str) -> Result<String> {
    Ok(load(file_path)?.markdown)
}

pub fn to_markdown_with_images(file_path: &str) -> Result<crate::chunk::MarkdownWithImages> {
    let l = load(file_path)?;
    Ok((l.markdown, crate::formats::pipeline::dedup_images(l.images)))
}

/// No-filesystem `chunk_with_images` (wasm/browser).
pub fn chunk_with_images_from_bytes(
    data: &[u8],
    filename: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<crate::chunk::ChunksWithImages> {
    pipeline::chunk_with_images(
        &load_bytes(data, filename)?,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

pub fn to_markdown_with_images_from_bytes(
    data: &[u8],
    filename: &str,
) -> Result<crate::chunk::MarkdownWithImages> {
    let l = load_bytes(data, filename)?;
    Ok((l.markdown, crate::formats::pipeline::dedup_images(l.images)))
}

pub fn stream(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<impl Iterator<Item = Result<Chunk>>> {
    Ok(chunk(
        file_path,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?
    .into_iter()
    .map(Ok))
}

/// The structured document (`get_json`): see `formats::pipeline_json`.
pub fn to_document_from_bytes(data: &[u8], filename: &str) -> Result<crate::document::Document> {
    let (loaded, changes) = load_tracked(data, filename)?;
    let mut doc = crate::formats::pipeline_json::document("odt", &loaded, &[]);
    // Where each block starts in the markdown, its sources joined.
    let mut end = 0;
    let ends: Vec<(usize, usize)> = doc
        .blocks
        .iter()
        .map(|b| {
            end += b.common().source.as_ref().map_or(0, String::len);
            (end, b.common().id)
        })
        .collect();
    doc.annotations.revisions = changes
        .into_iter()
        .map(|(r, at)| crate::document::Revision {
            block: at.and_then(|at| {
                let i = ends.partition_point(|&(end, _)| end <= at);
                ends.get(i).map(|&(_, id)| id)
            }),
            ..r
        })
        .collect();
    // The typed fields come from `meta.xml`; what chunk metadata reports stays
    // in `custom`, and outranks a user-defined property of the same name.
    let mut meta = container::properties(data);
    meta.custom.remove("slide_count");
    meta.custom.append(&mut doc.metadata.custom);
    doc.metadata = meta;
    Ok(doc)
}

/// Chunk a structured document as the file it came from is chunked.
pub fn chunk_document(
    doc: &crate::document::Document,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    let mut loaded = crate::formats::pipeline_json::loaded(doc).0;
    if let Some(map) = loaded.metadata.as_object_mut() {
        // Only what the file route reports: user-defined properties are not
        // part of chunk metadata.
        map.retain(|k, _| {
            matches!(
                k.as_str(),
                "source_type" | "title" | "creator" | "slide_count"
            )
        });
        // `creator` is whoever saved last. Documents from 0.7 have that only as
        // `author`; a null `creator` says the file named nobody.
        let nobody = map.get("creator").is_some_and(|v| v.is_null());
        let creator = doc.metadata.last_modified_by.as_ref().or(doc
            .metadata
            .author
            .as_ref()
            .filter(|_| !nobody));
        if creator.is_some() || map.contains_key("creator") {
            map.insert("creator".into(), serde_json::json!(creator));
        }
    }
    chunk_odp(
        &loaded,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}
