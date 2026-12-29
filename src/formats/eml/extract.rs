//! MIME email (`.eml`) extraction: parse via `mail-parser`, assemble a clean
//! markdown document (header block + body + attachments), mirroring the `.msg`
//! pipeline so both email formats share output shape and the Markdown chunker.

use std::borrow::Cow;
use std::collections::HashSet;

use mail_parser::{Address, Encoding, Message, MessageParser, MessagePart, MimeHeaders, PartType};

use crate::formats::html::to_markdown::html_to_markdown_str;
use crate::formats::md::inline::{literal, literal_address, plain_lines};

#[derive(Default, Clone)]
pub struct EmlAttachment {
    pub filename: Option<String>,
    pub mime: Option<String>,
    /// Byte size of the decoded part; parsed for completeness, not yet surfaced.
    #[allow(dead_code)]
    pub size: usize,
    /// Extracted text for nested `message/rfc822` attachments.
    pub embedded_text: Option<String>,
}

#[derive(Default, Clone)]
pub struct EmlDocument {
    pub subject: Option<String>,
    pub from: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub date: Option<String>,
    pub message_id: Option<String>,
    /// `In-Reply-To` and `References`. mail-parser has always exposed these and
    /// nothing read them — the cheapest email-specific structure there is, and
    /// the only thing that lets a consumer reconstruct a thread. (#37)
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
    pub body: String,
    pub attachments: Vec<EmlAttachment>,
    /// Inline / attached images as (filename, bytes) for `list_images`.
    pub images: crate::chunk::ExtractedImages,
}

/// Format an address header into `Name <email>` / `email` display strings.
fn format_addresses(addr: Option<&Address>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(addr) = addr else { return out };
    for a in addr.iter() {
        let name = a
            .name()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let email = a
            .address()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        match (name, email) {
            (Some(n), Some(e)) => out.push(format!("{n} <{e}>")),
            (None, Some(e)) => out.push(e),
            (Some(n), None) => out.push(n),
            (None, None) => {}
        }
    }
    out
}

/// A text part's words. `text/enriched` (RFC 1896) and its forerunner
/// `text/richtext` (RFC 1341) are plain text with `<bold>`-style commands, and
/// only there is a `<word>` a command: in `text/plain` it is text.
fn plain_words<'t>(part: Option<&MessagePart>, text: &'t str) -> Cow<'t, str> {
    let kind = part.and_then(full_content_type).unwrap_or_default();
    if !["text/enriched", "text/richtext"]
        .iter()
        .any(|k| kind.eq_ignore_ascii_case(k))
    {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        // `<<` is a literal `<`.
        if let Some(after) = rest.strip_prefix('<') {
            out.push('<');
            rest = after;
            continue;
        }
        let name = rest.split_once('>').map(|(n, _)| n).filter(|n| {
            let n = n.strip_prefix('/').unwrap_or(n);
            !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
        let Some(name) = name else {
            out.push('<');
            continue;
        };
        rest = &rest[name.len() + 1..];
        match name.to_ascii_lowercase().as_str() {
            "lt" => out.push('<'),
            "nl" | "np" | "paragraph" => out.push('\n'),
            // A command's argument (a colour, a font) and a comment are not text.
            hidden @ ("param" | "comment") => {
                let close = format!("</{hidden}>");
                if let Some(end) = rest.to_ascii_lowercase().find(&close) {
                    rest = &rest[end + close.len()..];
                }
            }
            _ => {}
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Select the best readable body, as Markdown: text/plain (its characters
/// are text, never markup), then HTML, then a last-resort concatenation of
/// any text parts (covers delivery-status reports). With it come the ids of the
/// parts that last resort read, which are then not attachments as well.
fn select_body(msg: &Message) -> (String, HashSet<usize>) {
    let mut used = HashSet::new();
    // For an HTML-only message mail-parser offers its own rendering as the
    // text body, which runs table cells and headings together
    // (`Hello AnnThanksQty5`). The engine's reader keeps them apart.
    let part = msg.text_part(0);
    let plain = part.is_none_or(|p| !matches!(p.body, PartType::Html(_)));
    if plain {
        if let Some(text) = msg.body_text(0) {
            let t = text.trim();
            if !t.is_empty() {
                // The declared charset can be wrong; check the result before
                // trusting it. (#72)
                let t = redecode_if_charset_mismatched(msg, t).unwrap_or_else(|| t.to_string());
                let words = literal(plain_words(part, &t).trim());
                return (plain_lines(&words).into_owned(), used);
            }
        }
    }
    if let Some(html) = msg.body_html(0) {
        let html = redecode_if_charset_mismatched(msg, &html).unwrap_or_else(|| html.to_string());
        let md = html_to_markdown_str(&html);
        if !md.trim().is_empty() {
            return (md.trim().to_string(), used);
        }
    }
    // Fallback: gather every text part in document order — except
    // styling/scripting resources (see `is_non_prose_text`) and named files,
    // which stay attachments.
    let mut collected = String::new();
    for (id, part) in msg.parts.iter().enumerate() {
        if part.attachment_name().is_some() || is_non_prose_text(full_content_type(part).as_deref())
        {
            continue;
        }
        if let PartType::Text(t) = &part.body {
            let t = plain_words(Some(part), t.trim());
            if !t.is_empty() {
                if !collected.is_empty() {
                    collected.push_str("\n\n");
                }
                collected.push_str(&t);
                used.insert(id);
            }
        }
    }
    (plain_lines(&literal(&collected)).into_owned(), used)
}

fn image_ext(mime: Option<&str>) -> &'static str {
    match mime {
        Some(m) if m.contains("png") => ".png",
        Some(m) if m.contains("jpeg") || m.contains("jpg") => ".jpg",
        Some(m) if m.contains("gif") => ".gif",
        Some(m) if m.contains("webp") => ".webp",
        Some(m) if m.contains("bmp") => ".bmp",
        _ => ".bin",
    }
}

/// Parse a single RFC822 message (bytes) into an `EmlDocument`. Best-effort:
/// even a mostly-malformed message yields whatever headers/body parsed.
///
/// `Err` means the message could not be parsed at all — distinct from a message
/// that parsed and is simply empty. Both used to come back as
/// `EmlDocument::default()`, so "this message is empty" and "we lost this
/// message" were the same answer, and in an mbox the loss showed only as a
/// blank `## Message N` (TECH_DEBT F7).
pub fn parse_message_bytes(raw: &[u8]) -> std::result::Result<EmlDocument, String> {
    // `mail-parser` can panic on some adversarial MIME structures (e.g. an
    // invalid multipart part-id). Under PyO3 that panic was caught at the
    // boundary; as a native library we must contain it ourselves so a single
    // malformed message never aborts the host. The guard stays — only what it
    // produces on failure changes.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        match MessageParser::default().parse(raw) {
            // `mail-parser` parses parts lazily, so part access inside
            // `document_from_message` can also panic — keep it inside the guard.
            Some(msg) => Ok(document_from_message(&msg)),
            None => Err("not a parseable RFC822 message".to_string()),
        }
    }));
    result.unwrap_or_else(|payload| {
        let what = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic payload".to_string());
        Err(format!("internal parser panic: {what}"))
    })
}

/// Attachment text worth inlining, or `None`.
///
/// A `text/*` content type is not a promise. `mimekit_missing-subtype.eml`
/// carries a gzip named `document.xml.gz` under a `text/` type, and inlining
/// its bytes would inject binary noise into the chunk. Require the decoded text
/// to be overwhelmingly printable before trusting the label.
fn readable_attachment_text(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let total = trimmed.chars().count();
    let printable = trimmed
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        .count();
    // 5% slack for the odd stray control character in real mail.
    if printable * 20 < total * 19 || trimmed.contains('\u{0}') {
        return None;
    }
    Some(trimmed.to_string())
}

/// Fraction of a string that is U+FFFD. A charset mismatch produces these in
/// bulk; ordinary text has none.
fn replacement_ratio(text: &str) -> f32 {
    let total = text.chars().count();
    if total == 0 {
        return 0.0;
    }
    text.chars().filter(|c| *c == '\u{fffd}').count() as f32 / total as f32
}

/// Re-decode a body whose declared charset clearly did not match the bytes.
///
/// `mimekit_jwz.mbox` has a Japanese message declaring `charset=ISO-2022-JP`
/// while the bytes on disk are UTF-8; honouring the label produced 687
/// replacement characters from a file with only 16 invalid sequences of its
/// own. A declared charset is a claim, and this is the same rule
/// `text_encoding.rs` already applies to `.txt` — verify before trusting. (#72)
///
/// Only untransformed bodies are retried; base64/quoted-printable ones have
/// already been transfer-decoded and re-deriving them here would be wrong.
fn redecode_if_charset_mismatched(msg: &Message<'_>, decoded: &str) -> Option<String> {
    if replacement_ratio(decoded) < 0.05 {
        return None;
    }
    let raw = msg.raw_message();
    let part = msg
        .text_body
        .first()
        .and_then(|id| msg.parts.get(*id as usize))?;
    if !matches!(part.encoding, Encoding::None) {
        return None;
    }
    let (from, to) = (part.offset_body as usize, part.offset_end as usize);
    let slice = raw.get(from..to.min(raw.len()))?;
    let text = std::str::from_utf8(slice).ok()?;
    // Only take the retry if it is genuinely cleaner.
    (replacement_ratio(text) < replacement_ratio(decoded)).then(|| text.trim().to_string())
}

/// Message-ids out of a threading header, which may hold one id or many.
fn header_ids(value: &mail_parser::HeaderValue<'_>) -> Vec<String> {
    match value {
        mail_parser::HeaderValue::Text(t) => vec![t.to_string()],
        mail_parser::HeaderValue::TextList(list) => list.iter().map(|t| t.to_string()).collect(),
        _ => Vec::new(),
    }
}

/// A `text/*` part whose content is styling or scripting, not prose. In a
/// `multipart/related` HTML message these are RESOURCES the root part
/// references (RFC 2387), yet they were inlined as body text:
/// `tika_testRFC822_oddfrom.eml` produced 54 chunks of which 44 were pure CSS
/// — 94.5% of the output, and for a retrieval index worse than dropping the
/// message, because every stylesheet chunk becomes a confident, meaningless
/// vector. The printability gate cannot catch this: CSS is perfectly
/// printable. The subtype is the only honest discriminator.
fn is_non_prose_text(mime: Option<&str>) -> bool {
    matches!(
        mime.map(|m| m.to_ascii_lowercase()).as_deref(),
        Some("text/css") | Some("text/javascript") | Some("application/javascript")
    )
}

fn full_content_type(part: &mail_parser::MessagePart) -> Option<String> {
    part.content_type().map(|ct| match ct.subtype() {
        Some(sub) => format!("{}/{}", ct.ctype(), sub),
        None => ct.ctype().to_string(),
    })
}

pub fn document_from_message(msg: &Message) -> EmlDocument {
    let (body, in_body) = select_body(msg);
    let mut doc = EmlDocument {
        subject: msg
            .subject()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        from: format_addresses(msg.from()).into_iter().next(),
        to: format_addresses(msg.to()),
        cc: format_addresses(msg.cc()),
        bcc: format_addresses(msg.bcc()),
        date: msg.date().map(|d| d.to_rfc3339()),
        message_id: msg.message_id().map(|s| s.to_string()),
        in_reply_to: header_ids(msg.in_reply_to()),
        references: header_ids(msg.references()),
        body,
        ..Default::default()
    };

    // Attachments (incl. nested messages and images).
    let mut img_counter = 0usize;
    for &id in &msg.attachments {
        let id = id as usize;
        let Some(part) = msg.parts.get(id).filter(|_| !in_body.contains(&id)) else {
            continue;
        };
        match &part.body {
            PartType::Message(nested) => {
                let nested_doc = document_from_message(nested);
                let nested_md = document_to_markdown(&nested_doc, 3);
                doc.attachments.push(EmlAttachment {
                    filename: part.attachment_name().map(|s| s.to_string()),
                    mime: Some("message/rfc822".to_string()),
                    size: nested_md.len(),
                    embedded_text: (!nested_md.is_empty()).then_some(nested_md),
                });
                // Carry nested images up.
                for img in nested_doc.images {
                    doc.images.push(img);
                }
            }
            PartType::Binary(bytes) | PartType::InlineBinary(bytes) => {
                let mime = full_content_type(part);
                let is_image = mime
                    .as_deref()
                    .map(|m| m.starts_with("image/"))
                    .unwrap_or(false);
                if is_image {
                    let ext = image_ext(mime.as_deref());
                    let name = part
                        .attachment_name()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| {
                            img_counter += 1;
                            format!("image_{img_counter}{ext}")
                        });
                    doc.images.push((name, bytes.to_vec()));
                }
                doc.attachments.push(EmlAttachment {
                    filename: part.attachment_name().map(|s| s.to_string()),
                    mime,
                    size: bytes.len(),
                    embedded_text: None,
                });
            }
            PartType::Text(t) => {
                // A text attachment's content is content (#35) — unless it is
                // styling/scripting, which is listed by name and size only.
                let mime = full_content_type(part);
                let embedded = if is_non_prose_text(mime.as_deref()) {
                    None
                } else {
                    readable_attachment_text(&plain_words(Some(part), t))
                        .map(|t| plain_lines(&literal(&t)).into_owned())
                };
                doc.attachments.push(EmlAttachment {
                    filename: part.attachment_name().map(|s| s.to_string()),
                    mime,
                    size: t.len(),
                    embedded_text: embedded,
                });
            }
            PartType::Html(t) => {
                // An HTML attachment goes through the same converter the HTML
                // *body* uses. Inlining the raw markup would dump a DOCTYPE and
                // a stylesheet into the chunk instead of the words. (#35)
                let text = html_to_markdown_str(t.as_ref());
                doc.attachments.push(EmlAttachment {
                    filename: part.attachment_name().map(|s| s.to_string()),
                    mime: full_content_type(part),
                    size: t.len(),
                    embedded_text: readable_attachment_text(&text),
                });
            }
            _ => {}
        }
    }

    // Inline images referenced by Content-ID that aren't flagged as attachments.
    for part in &msg.parts {
        if let PartType::InlineBinary(bytes) = &part.body {
            let mime = full_content_type(part);
            if mime
                .as_deref()
                .map(|m| m.starts_with("image/"))
                .unwrap_or(false)
            {
                let already = doc
                    .images
                    .iter()
                    .any(|(_, b)| b.as_slice() == bytes.as_ref());
                if !already {
                    let ext = image_ext(mime.as_deref());
                    img_counter += 1;
                    doc.images
                        .push((format!("inline_{img_counter}{ext}"), bytes.to_vec()));
                }
            }
        }
    }

    doc
}

/// Assemble the markdown document. `heading_level` controls the subject heading
/// depth (1 for a top-level `.eml`, deeper for nested messages).
pub fn document_to_markdown(doc: &EmlDocument, heading_level: usize) -> String {
    let mut out = String::new();
    let hashes = "#".repeat(heading_level.clamp(1, 6));
    if let Some(subject) = &doc.subject {
        out.push_str(&format!("{hashes} {}\n\n", literal(subject)));
    }

    let mut hdr: Vec<String> = Vec::new();
    if let Some(from) = &doc.from {
        hdr.push(format!("**From:** {}", literal_address(from)));
    }
    if !doc.to.is_empty() {
        hdr.push(format!("**To:** {}", literal_address(&doc.to.join(", "))));
    }
    if !doc.cc.is_empty() {
        hdr.push(format!("**Cc:** {}", literal_address(&doc.cc.join(", "))));
    }
    if let Some(d) = &doc.date {
        hdr.push(format!("**Date:** {d}"));
    }
    if !hdr.is_empty() {
        out.push_str(&hdr.join("  \n"));
        out.push_str("\n\n");
    }

    if !doc.body.is_empty() {
        out.push_str(&doc.body);
        out.push_str("\n\n");
    }

    if !doc.attachments.is_empty() {
        out.push_str("## Attachments\n\n");
        for att in &doc.attachments {
            let name = att
                .filename
                .clone()
                .unwrap_or_else(|| "(unnamed)".to_string());
            let mime = att
                .mime
                .as_ref()
                .map(|m| format!(" ({m})"))
                .unwrap_or_default();
            out.push_str(&format!("- {}{mime}\n", literal(&name)));
            if let Some(text) = &att.embedded_text {
                out.push_str(&format!("\n{text}\n"));
            }
        }
    }

    out.trim().to_string()
}
