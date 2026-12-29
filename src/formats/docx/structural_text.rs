//! Text splitting used by the DOCX structural/default chunk builders.

pub(super) fn semantic_chunks(text: &str, max_chars: usize) -> Vec<String> {
    if text.len() <= max_chars || text.trim().is_empty() {
        return vec![text.trim().to_string()];
    }

    // Here a `.`, `!` or `?` ends a sentence whatever follows it.
    let sentences = crate::sentences::split(text, |_, i| Some(i + 1));
    let mut out = Vec::new();
    let mut current = String::new();

    for s in sentences {
        let candidate = if current.is_empty() {
            s.text.to_string()
        } else {
            format!("{current}{}{}", s.sep, s.text)
        };

        if candidate.len() <= max_chars {
            current = candidate;
        } else {
            if !current.is_empty() {
                out.push(current.trim().to_string());
            }
            current = s.text.to_string();
        }
    }

    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }

    // A sentence with no end in sight is cut as a section would cut it.
    out.iter()
        .flat_map(|s| {
            crate::shared::cut_ranges(s, super::structural_model::MAX_SECTION_CHARS)
                .into_iter()
                .map(|r| s[r].to_string())
        })
        .collect()
}
