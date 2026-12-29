//! `.odp` image chunks say where their picture is shown, with the keys
//! `.pptx` image chunks have.

use crate::chunk::Chunk;

/// A picture a frame shows: its file name, the slide, the frame's alt text.
pub(super) type Shown = (String, usize, String);

/// A picture shown on no slide (a master page's) has a null `slide_number`.
pub(super) fn stamp(chunks: &mut [Chunk], shown: &[Shown], total_slides: &serde_json::Value) {
    let mut first = std::collections::HashMap::new();
    for (name, slide, alt) in shown {
        first.entry(name.as_str()).or_insert((*slide, alt.as_str()));
    }
    for chunk in chunks.iter_mut().filter(|c| c.content_type == "image") {
        let at = first.get(chunk.content.as_str());
        chunk.metadata["slide_number"] = serde_json::json!(at.map(|a| a.0));
        chunk.metadata["alt_text"] =
            serde_json::json!(at.map(|a| a.1).filter(|alt| !alt.is_empty()));
        chunk.metadata["document_metadata"] =
            serde_json::json!({ "source_type": "odp", "total_slides": total_slides });
    }
}
