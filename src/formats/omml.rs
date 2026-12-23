//! Office Math (OMML, ECMA-376 §22.1) in linear form: `(p-v)/dg`, `x^2`,
//! `√(x)`. Reading only its text runs glued numerator to denominator.

use std::io::BufRead;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use crate::entities::read_event_folding_entities;

/// Cap on the equation text, so that wrapping nested parts stays bounded.
const MAX_MATH_BYTES: usize = 64 * 1024;
/// Elements nested deeper than this add their text to their parent's as it is.
const MAX_DEPTH: usize = 64;

#[derive(Default)]
struct Node {
    name: Vec<u8>,
    text: String,
    /// The children that wrote something, by local name.
    parts: Vec<(Vec<u8>, String)>,
    /// `m:chr`, `m:begChr`, `m:endChr`, `m:sepChr` of this element's `*Pr`.
    chars: Vec<(Vec<u8>, String)>,
}

impl Node {
    fn part(&self, name: &[u8]) -> &str {
        let found = self.parts.iter().find(|p| p.0 == name);
        found.map_or("", |p| &p.1)
    }

    fn chr<'a>(&'a self, name: &[u8], default: &'a str) -> &'a str {
        let found = self.chars.iter().find(|c| c.0 == name);
        found.map_or(default, |c| &c.1)
    }

    fn all(&self, name: &[u8], separator: &str) -> String {
        let parts = self.parts.iter().filter(|p| p.0 == name);
        parts
            .map(|p| p.1.as_str())
            .collect::<Vec<_>>()
            .join(separator)
    }

    /// The element as written, from what its children wrote.
    fn write(&self) -> String {
        let script = |mark: &str, name: &[u8]| match self.part(name) {
            "" => String::new(),
            s => format!("{mark}{}", group(s)),
        };
        let base = || group(self.part(b"e"));
        match self.name.as_slice() {
            b"f" => format!("{}/{}", group(self.part(b"num")), group(self.part(b"den"))),
            b"sSup" => base() + &script("^", b"sup"),
            b"sSub" => base() + &script("_", b"sub"),
            b"sSubSup" => base() + &script("_", b"sub") + &script("^", b"sup"),
            b"sPre" => script("_", b"sub") + &script("^", b"sup") + " " + &base(),
            b"limLow" => base() + &script("_", b"lim"),
            b"limUpp" => base() + &script("^", b"lim"),
            b"nary" => {
                let mut s = self.chr(b"chr", "∫").to_string();
                s += &script("_", b"sub");
                s += &script("^", b"sup");
                match self.part(b"e") {
                    "" => s,
                    e => s + " " + e,
                }
            }
            b"rad" => match self.part(b"deg") {
                "" => format!("√({})", self.part(b"e")),
                deg => format!("√({deg}&{})", self.part(b"e")),
            },
            b"d" => format!(
                "{}{}{}",
                self.chr(b"begChr", "("),
                self.all(b"e", self.chr(b"sepChr", "|")),
                self.chr(b"endChr", ")")
            ),
            b"func" => {
                let (name, e) = (self.part(b"fName"), self.part(b"e"));
                match bracketed(e) {
                    true => format!("{name}{e}"),
                    false => format!("{name} {}", group(e)),
                }
            }
            b"mr" => self.all(b"e", ", "),
            b"m" => self.all(b"mr", "; "),
            b"eqArr" => self.all(b"e", "; "),
            _ => {
                let mut s = self.text.clone();
                for (_, part) in &self.parts {
                    s.push_str(part);
                }
                s
            }
        }
    }
}

/// Wrapped in one pair of brackets already.
fn bracketed(s: &str) -> bool {
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return i > 0 && i + c.len_utf8() == s.len();
                }
            }
            _ if depth == 0 => return false,
            _ => {}
        }
    }
    false
}

/// `s` as one operand: in parentheses unless it is one plain token.
fn group(s: &str) -> String {
    let plain = s.chars().all(|c| c.is_alphanumeric() || ".′∞".contains(c));
    if plain || bracketed(s) {
        s.to_string()
    } else {
        format!("({s})")
    }
}

/// `text`, cut to what is left of the equation's cap.
fn capped(mut text: String, left: usize) -> String {
    if text.len() > left {
        let mut at = left;
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        text.truncate(at);
    }
    text
}

fn local(name: &[u8]) -> &[u8] {
    name.rsplit(|b| *b == b':').next().unwrap_or(name)
}

fn character(node: &mut Node, e: &BytesStart) {
    let name = e.local_name();
    if matches!(name.as_ref(), b"chr" | b"begChr" | b"endChr" | b"sepChr") {
        let val = e.attributes().flatten();
        let val = val.into_iter().find(|a| local(a.key.as_ref()) == b"val");
        let val = val.map(|a| crate::entities::decode_attr(&a));
        node.chars
            .push((name.as_ref().to_vec(), val.unwrap_or_default()));
    }
}

/// The equation whose `m:oMath` start tag `reader` has just passed, read to its
/// end tag. Deleted and moved-away parts are left out.
pub(crate) fn linear<R: BufRead>(reader: &mut Reader<R>) -> Result<String, String> {
    let mut stack = vec![Node::default()];
    // Open elements past `MAX_DEPTH`, and inside a `w:del`.
    let (mut deeper, mut removed) = (0usize, 0usize);
    let mut in_text = false;
    let mut left = MAX_MATH_BYTES;
    let mut buf = Vec::new();
    loop {
        let mut spill = String::new();
        match read_event_folding_entities!(reader, &mut buf, &mut spill) {
            Ok(Event::Start(e)) => {
                let name = e.local_name();
                let name = name.as_ref();
                if removed > 0 || matches!(name, b"del" | b"moveFrom") {
                    removed += 1;
                } else {
                    // `m:t`, and `w:t` of a run inside the equation.
                    in_text |= name == b"t";
                    if let Some(node) = stack.last_mut() {
                        character(node, &e);
                    }
                    if stack.len() < MAX_DEPTH {
                        stack.push(Node {
                            name: name.to_vec(),
                            ..Node::default()
                        });
                    } else {
                        deeper += 1;
                    }
                }
            }
            Ok(Event::Empty(e)) if removed == 0 => {
                if let Some(node) = stack.last_mut() {
                    character(node, &e);
                }
            }
            Ok(Event::Text(t)) if in_text => {
                let text = capped(t.decode().unwrap_or_default().into_owned(), left);
                left -= text.len();
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&text);
                }
            }
            Ok(Event::End(e)) => {
                if removed > 0 {
                    removed -= 1;
                } else {
                    in_text &= e.local_name().as_ref() != b"t";
                    if deeper > 0 {
                        deeper -= 1;
                    } else if stack.len() == 1 {
                        return Ok(stack.pop().map(|n| n.write()).unwrap_or_default());
                    } else if let Some(mut node) = stack.pop() {
                        // A `*Pr`'s characters belong to the element it is in.
                        if node.name.ends_with(b"Pr") {
                            if let Some(parent) = stack.last_mut() {
                                parent.chars.append(&mut node.chars);
                            }
                        }
                        let written = capped(node.write(), 2 * MAX_MATH_BYTES);
                        if let Some(parent) = stack.last_mut().filter(|_| !written.is_empty()) {
                            parent.parts.push((node.name, written));
                        }
                    }
                }
            }
            Ok(Event::Eof) => return Err("an equation is not closed".into()),
            Err(e) => return Err(format!("XML parse error in an equation: {e}")),
            _ => {}
        }
        buf.clear();
    }
}
