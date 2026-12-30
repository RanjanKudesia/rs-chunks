//! `.odt` / `.odp` OpenDocument chunking (markdown pipeline, with images).

mod breaks;
mod changes;
pub mod container;
mod extras;
mod lists;
mod slide_images;
mod table;
pub mod text;

use crate::chunk::Chunk;
use crate::document::{Annotations, Comment, Document, HeaderFooter};
use crate::error::{ChunkError, Result};
use crate::formats::docx;
use crate::formats::md::common::{decode_body, MdBlockType};
use crate::formats::md::origins::ink;
use crate::formats::pdf;
use crate::formats::pipeline::{self, Loaded};
use crate::options::ChunkOptions;
use crate::shared::{cover, widen};
use container::{load as load_container, parse_meta, OdfKind};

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

fn read(file_path: &str) -> Result<Vec<u8>> {
    std::fs::read(file_path).map_err(ChunkError::Io)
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
    chunk_loaded(
        data,
        filename,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

fn chunk_loaded(
    data: &[u8],
    filename: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    let file = load_tracked(data, filename)?;
    let mut chunks = chunk_odp(
        file.chunked(),
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    stamp_running(&mut chunks, mode, &file.annotations);
    Ok(paged(chunks, &file))
}

/// Name each chunk's pages, as a PDF's chunks do, where the file has breaks.
fn paged(chunks: Vec<Chunk>, file: &File) -> Vec<Chunk> {
    if file.breaks.0.is_empty() {
        return chunks;
    }
    pdf::paged(chunks, &pdf::lower::pages(&file.document()))
}

/// The header and footer go where DOCX puts them: in the structural chunks'
/// metadata.
fn stamp_running(chunks: &mut [Chunk], mode: &str, a: &Annotations) {
    if !matches!(mode, "default" | "structural") {
        return;
    }
    for (key, parts) in [("header_text", &a.headers), ("footer_text", &a.footers)] {
        let Some(text) = parts.iter().find(|h| h.kind == "default" && !h.unused) else {
            continue;
        };
        let (text, cut) = docx::cut_running(text.text.clone());
        for c in chunks.iter_mut() {
            c.metadata[key] = serde_json::json!(text);
            if cut {
                c.metadata["metadata_truncated"] = true.into();
            }
        }
    }
}

/// The body between the header and footer lines and the comment section.
fn surround(body: String, a: &Annotations) -> String {
    let shown = |parts: &[HeaderFooter]| {
        let used: Vec<HeaderFooter> = parts.iter().filter(|h| !h.unused).cloned().collect();
        docx::header_line(&used)
    };
    docx::with_surrounds(
        &shown(&a.headers),
        &shown(&a.footers),
        &docx::comment_lines(&a.comments),
        body,
    )
}

pub fn markdown_from_document(doc: &Document) -> String {
    surround(
        crate::formats::md::lower::body(&doc.blocks),
        &doc.annotations,
    )
}

pub fn to_markdown_from_bytes(data: &[u8], filename: &str) -> Result<String> {
    let file = load_tracked(data, filename)?;
    Ok(surround(file.loaded.markdown, &file.annotations))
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
/// lookup.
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

/// Each tracked change (or comment) and the byte of the markdown it sits at.
type At<T> = Vec<(T, Option<usize>)>;

struct File {
    /// The body.
    loaded: Loaded,
    /// What the chunk modes read where list numbers make it differ.
    marked: Option<Loaded>,
    /// The same with heading numbers written out, where it has any.
    written: Option<Loaded>,
    changes: At<crate::document::Revision>,
    comments: At<Comment>,
    /// A presentation's pictures, slide by slide.
    shown: Vec<slide_images::Shown>,
    merges: At<Vec<table::Merge>>,
    /// Where pages break and where the body ends, in the markdown's
    /// non-whitespace characters.
    breaks: (Vec<usize>, usize),
    /// Headers, footers and comments.
    annotations: Annotations,
}

impl File {
    fn chunked(&self) -> &Loaded {
        let marked = self.written.as_ref().or(self.marked.as_ref());
        marked.unwrap_or(&self.loaded)
    }

    /// The document's blocks, with their pages.
    fn document(&self) -> Document {
        let mut doc = crate::formats::pipeline_json::document(
            "odt",
            self.marked.as_ref().unwrap_or(&self.loaded),
            &[],
        );
        crate::formats::pipeline_json::unmark(&mut doc);
        let (breaks, end) = &self.breaks;
        crate::formats::pipeline_json::set_pages(&mut doc, &self.loaded.markdown, breaks, *end);
        doc
    }
}

fn load_tracked(bytes: &[u8], filename: &str) -> Result<File> {
    let kind = kind_for(filename)?;
    let mut container = load_container(bytes, kind).map_err(ChunkError::Parse)?;
    let styles = container::part(bytes, "styles.xml").unwrap_or_default();
    let ((markdown, slide_count, changes), found) = text::walk(
        &container.content_xml,
        kind,
        &container.image_names,
        &styles,
    )
    .map_err(ChunkError::Parse)?;
    // The offsets are in order, so the ink is counted once, going forward; one
    // that steps back takes the count of the one before it.
    let (mut from, mut inked) = (0, 0);
    let mut breaks: Vec<usize> = found
        .breaks
        .iter()
        .map(|(_, at)| {
            let Some(at) = at.filter(|&at| markdown.is_char_boundary(at)) else {
                return usize::MAX;
            };
            if at > from {
                inked += ink(&markdown[from..at]);
                from = at;
            }
            inked
        })
        .collect();
    let end = breaks.pop().unwrap_or(usize::MAX);
    for image in found.images {
        if !container.images.iter().any(|(n, _)| *n == image.0) {
            container.images.push(image);
        }
    }
    let (mut headers, mut footers) = extras::master_text(&styles);
    let declared = |text| HeaderFooter {
        hidden: false,
        kind: "default".into(),
        section: None,
        text,
        unused: false,
    };
    headers.extend(found.headers.into_iter().map(declared));
    footers.extend(found.footers.into_iter().map(declared));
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
    let marked = found.marked.map(|markdown| Loaded {
        markdown,
        images: container.images.clone(),
        metadata: metadata.clone(),
        records: None,
        ids: Default::default(),
    });
    let written = marked.as_ref().and_then(|m| {
        let std::borrow::Cow::Owned(markdown) = crate::list_number::show_headings(&m.markdown)
        else {
            return None;
        };
        Some(Loaded {
            markdown,
            images: m.images.clone(),
            metadata: m.metadata.clone(),
            records: None,
            ids: Default::default(),
        })
    });
    let loaded = Loaded {
        markdown,
        images: container.images,
        metadata,
        records: None,
        ids: Default::default(),
    };
    let annotations = Annotations {
        headers,
        footers,
        comments: found.comments.iter().map(|(c, _)| c.clone()).collect(),
        ..Annotations::default()
    };
    Ok(File {
        loaded,
        marked,
        written,
        changes,
        comments: found.comments,
        shown: found.shown,
        merges: found.merges,
        breaks: (breaks, end),
        annotations,
    })
}

pub fn chunk(
    file_path: &str,
    mode: &str,
    window_size: usize,
    overlap: usize,
    sentences_per_chunk: usize,
    paragraphs_per_page: usize,
) -> Result<Vec<Chunk>> {
    chunk_loaded(
        &read(file_path)?,
        file_path,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

pub fn chunk_with_options(file_path: &str, opts: &ChunkOptions) -> Result<Vec<Chunk>> {
    chunk_loaded(
        &read(file_path)?,
        file_path,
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
    chunk_with_images_from_bytes(
        &read(file_path)?,
        file_path,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )
}

pub fn to_markdown(file_path: &str) -> Result<String> {
    to_markdown_from_bytes(&read(file_path)?, file_path)
}

pub fn to_markdown_with_images(file_path: &str) -> Result<crate::chunk::MarkdownWithImages> {
    to_markdown_with_images_from_bytes(&read(file_path)?, file_path)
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
    let file = load_tracked(data, filename)?;
    let (mut chunks, images) = pipeline::chunk_with_images(
        file.chunked(),
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    stamp_running(&mut chunks, mode, &file.annotations);
    if let Some(total) = file.loaded.metadata.get("slide_count") {
        slide_images::stamp(&mut chunks, &file.shown, total);
    }
    Ok((paged(chunks, &file), images))
}

pub fn to_markdown_with_images_from_bytes(
    data: &[u8],
    filename: &str,
) -> Result<crate::chunk::MarkdownWithImages> {
    let file = load_tracked(data, filename)?;
    Ok((
        surround(file.loaded.markdown, &file.annotations),
        crate::formats::pipeline::dedup_images(file.loaded.images),
    ))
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
    let file = load_tracked(data, filename)?;
    let mut doc = file.document();
    let File {
        changes,
        comments,
        merges,
        annotations,
        ..
    } = file;
    doc.annotations.headers = annotations.headers;
    doc.annotations.footers = annotations.footers;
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
    let block_at = |at: Option<usize>| {
        let at = at?;
        let i = ends.partition_point(|&(end, _)| end <= at);
        ends.get(i).map(|&(_, id)| id)
    };
    for (merges, at) in merges {
        let id = block_at(at);
        if let Some(b) = doc.blocks.iter_mut().find(|b| Some(b.common().id) == id) {
            table::apply(b, &merges);
        }
    }
    doc.annotations.revisions = changes
        .into_iter()
        .map(|(r, at)| crate::document::Revision {
            block: block_at(at),
            ..r
        })
        .collect();
    doc.annotations.comments = comments
        .into_iter()
        .map(|(c, at)| Comment {
            blocks: block_at(at).into_iter().collect(),
            ..c
        })
        .collect();
    let place: std::collections::HashMap<usize, usize> = (0..)
        .zip(&doc.blocks)
        .map(|(i, b)| (b.common().id, i))
        .collect();
    for c in &doc.annotations.comments {
        for i in c.blocks.iter().filter_map(|id| place.get(id)) {
            doc.blocks[*i].common_mut().comments.push(c.id.clone());
        }
    }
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
    let marked = crate::formats::pipeline_json::marked(doc);
    let mut loaded = crate::formats::pipeline_json::loaded(&marked).0;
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
    let mut chunks = chunk_odp(
        &loaded,
        mode,
        window_size,
        overlap,
        sentences_per_chunk,
        paragraphs_per_page,
    )?;
    stamp_running(&mut chunks, mode, &doc.annotations);
    Ok(pdf::paged(chunks, &pdf::lower::pages(doc)))
}
