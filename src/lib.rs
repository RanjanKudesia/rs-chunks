//! # chunks-rs
//!
//! Fast, high-fidelity document chunking for RAG pipelines — a pure-Rust engine
//! covering 36 file formats (Office, OpenDocument, PDF, email, ebooks,
//! notebooks, delimited text, and more).
//!
//! Every format returns the same [`Chunk`] shape (`content`, `content_type`,
//! `metadata`), supports multiple chunking strategies ([`ChunkMode`]), and can
//! stream large documents chunk-by-chunk.
//!
//! ```no_run
//! use chunks_rs::formats::csv;
//! let chunks = csv::chunk("data.csv", "row", 10, 5, 1, true, None, "utf-8", true).unwrap();
//! for c in &chunks {
//!     println!("[{}] {}", c.content_type, c.content);
//! }
//! ```

// Clippy 1.98 introduced `chunks_exact_to_as_chunks`, flagging nine
// long-standing call sites the day CI first ran. `as_chunks` needs a newer
// MSRV than this crate promises, and chasing every new nightly lint under
// `-D warnings` is churn, not correctness. Revisit when the MSRV moves.
#![allow(clippy::chunks_exact_to_as_chunks)]

pub mod chunk;
pub mod dispatch;
pub mod document;
pub mod error;
pub mod formats;
pub mod options;

pub(crate) mod entities;
pub(crate) mod image_naming;
pub(crate) mod list_number;
pub(crate) mod sentences;
pub(crate) mod shared;
pub(crate) mod text_encoding;

pub use chunk::{Chunk, ChunksWithImages, ExtractedImage, ExtractedImages, MarkdownWithImages};
pub use dispatch::{
    chunk_document, get_chunks, get_chunks_from_bytes, get_chunks_with_images_from_bytes, get_json,
    get_json_from_bytes, get_markdown, get_markdown_from_bytes,
    get_markdown_with_images_from_bytes, render_markdown, JSON_FORMATS,
};
pub use document::Document;
pub use error::{ChunkError, Result};
pub use options::{ChunkMode, ChunkOptions};
