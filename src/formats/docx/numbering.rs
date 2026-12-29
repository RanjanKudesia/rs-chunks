//! List markers as Word displays them: "1.", "a)", "iii.", "1.2.3", "•".
//!
//! Word stores a TEMPLATE, not the marker. A paragraph's numId points at a
//! w:num, which points at an abstractNum whose w:lvl for the paragraph's ilvl
//! gives a format (decimal, lowerLetter, …) and lvlText ("%1.%2."), where %N is
//! the running counter of level N. The counter is state across paragraphs, so
//! a marker cannot be read off a single paragraph — `Counters` walks them in
//! document order.

use std::collections::HashMap;

use quick_xml::events::Event;
use quick_xml::Reader;

#[derive(Debug, Clone, Default)]
struct Level {
    fmt: String,
    text: String,
    start: u32,
}

#[derive(Debug, Default)]
pub(crate) struct Numbering {
    abstracts: HashMap<u32, HashMap<u8, Level>>,
    /// numId -> (abstractNumId, per-level start overrides)
    nums: HashMap<u32, (u32, HashMap<u8, u32>)>,
}

fn attr(e: &quick_xml::events::BytesStart<'_>, local: &[u8]) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        let k = a.key.as_ref();
        (k.rsplit(|b| *b == b':').next() == Some(local)).then(|| crate::entities::decode_attr(&a))
    })
}

impl Numbering {
    pub(crate) fn parse(xml: &str) -> Numbering {
        let mut n = Numbering::default();
        let mut reader = Reader::from_str(xml);
        let mut abs: Option<u32> = None;
        let mut lvl: Option<(u8, Level)> = None;
        let mut num: Option<u32> = None;
        let mut override_lvl: Option<u8> = None;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                    let v = || attr(&e, b"val");
                    match e.local_name().as_ref() {
                        b"abstractNum" => {
                            abs = attr(&e, b"abstractNumId").and_then(|s| s.parse().ok())
                        }
                        b"lvl" if abs.is_some() => {
                            let il = attr(&e, b"ilvl").and_then(|s| s.parse().ok()).unwrap_or(0);
                            lvl = Some((
                                il,
                                Level {
                                    start: 1,
                                    ..Level::default()
                                },
                            ));
                        }
                        b"numFmt" => {
                            if let Some((_, l)) = lvl.as_mut() {
                                l.fmt = v().unwrap_or_default();
                            }
                        }
                        b"lvlText" => {
                            if let Some((ilvl, l)) = lvl.as_mut() {
                                l.text = v().unwrap_or_default();
                                // Every item repeats it, and Word's own limit
                                // is shorter: a longer one gives the plain
                                // marker of its level.
                                if l.text.len() > 255 {
                                    l.text = match l.fmt.as_str() {
                                        "bullet" => String::new(),
                                        _ => format!("%{}.", ilvl.saturating_add(1)),
                                    };
                                }
                            }
                        }
                        b"start" => {
                            if let Some((_, l)) = lvl.as_mut() {
                                l.start = v().and_then(|s| s.parse().ok()).unwrap_or(1);
                            }
                        }
                        b"num" => num = attr(&e, b"numId").and_then(|s| s.parse().ok()),
                        b"abstractNumId" => {
                            if let (Some(id), Some(a)) = (num, v().and_then(|s| s.parse().ok())) {
                                n.nums.entry(id).or_default().0 = a;
                            }
                        }
                        b"lvlOverride" => {
                            override_lvl = attr(&e, b"ilvl").and_then(|s| s.parse().ok())
                        }
                        b"startOverride" => {
                            if let (Some(id), Some(il), Some(s)) =
                                (num, override_lvl, v().and_then(|s| s.parse().ok()))
                            {
                                n.nums.entry(id).or_default().1.insert(il, s);
                            }
                        }
                        _ => {}
                    }
                }
                Ok(Event::End(e)) => match e.local_name().as_ref() {
                    b"lvl" => {
                        if let (Some(a), Some((il, l))) = (abs, lvl.take()) {
                            n.abstracts.entry(a).or_default().insert(il, l);
                        }
                    }
                    b"abstractNum" => abs = None,
                    b"num" => num = None,
                    b"lvlOverride" => override_lvl = None,
                    _ => {}
                },
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        n
    }

    fn level(&self, num_id: u32, ilvl: u8) -> Option<&Level> {
        let (abs, _) = self.nums.get(&num_id)?;
        self.abstracts.get(abs)?.get(&ilvl)
    }

    /// Whether the list's top level is numbered rather than bulleted.
    pub(crate) fn ordered(&self, num_id: u32) -> Option<bool> {
        self.level(num_id, 0)
            .map(|l| !matches!(l.fmt.as_str(), "bullet" | "none" | ""))
    }
}

fn roman(mut n: u32) -> String {
    const T: &[(u32, &str)] = &[
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut s = String::new();
    for (v, r) in T {
        while n >= *v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}

fn letters(n: u32) -> String {
    // Word repeats the letter: a..z, aa..zz, aaa..
    let n = n.max(1) - 1;
    let ch = (b'a' + (n % 26) as u8) as char;
    ch.to_string().repeat((n / 26 + 1) as usize)
}

fn format(fmt: &str, n: u32) -> String {
    match fmt {
        "lowerLetter" => letters(n),
        "upperLetter" => letters(n).to_uppercase(),
        "lowerRoman" => roman(n),
        "upperRoman" => roman(n).to_uppercase(),
        "decimalZero" => format!("{n:02}"),
        // ponytail: CJK / ordinal-text / chicago formats render as decimal;
        // add each when a real document needs it.
        _ => n.to_string(),
    }
}

/// Symbol-font bullet glyphs live in the Private Use Area; map the common
/// ones to the character a reader actually sees.
fn bullet(text: &str) -> String {
    match text {
        "\u{f0b7}" | "\u{f06c}" => "•".into(),
        "\u{f0a7}" => "▪".into(),
        "\u{f0d8}" => "➢".into(),
        "\u{f0fc}" => "✓".into(),
        "o" => "◦".into(),
        "" => "•".into(),
        t => t.into(),
    }
}

/// Running counters, advanced in document order.
#[derive(Default)]
pub(crate) struct Counters {
    counts: HashMap<u32, [u32; 9]>,
}

impl Counters {
    /// Advance and return both the marker Word displays and the counter's
    /// value at that level (0 for bullets). Markdown can only write decimal
    /// ordered markers, so it uses the value; the JSON uses the marker. Both
    /// advance the SAME counters in the same order, so they always agree.
    pub(crate) fn advance(
        &mut self,
        n: &Numbering,
        num_id: u32,
        ilvl: u8,
    ) -> Option<(String, u32)> {
        // Style-nested lists ("List Bullet 2") sit deeper than the levels their
        // own numbering defines (often only level 0). Use the deepest defined
        // level at or above the request — and advance THAT level's counter,
        // or a "List Number 2" would print "1." for every item.
        let ilvl = (0..=ilvl.min(8))
            .rev()
            .find(|l| n.level(num_id, *l).is_some())?;
        let lvl = n.level(num_id, ilvl)?;
        if lvl.fmt == "none" {
            return None;
        }
        if lvl.fmt == "bullet" {
            return Some((bullet(&lvl.text), 0));
        }
        let overrides = &n.nums.get(&num_id)?.1;
        let start_of = |il: u8| {
            overrides
                .get(&il)
                .copied()
                .or_else(|| n.level(num_id, il).map(|l| l.start))
                .unwrap_or(1)
        };
        let c = self.counts.entry(num_id).or_insert([0; 9]);
        let i = ilvl as usize;
        c[i] = if c[i] == 0 { start_of(ilvl) } else { c[i] + 1 };
        // Advancing a level restarts every deeper one.
        for deeper in c.iter_mut().skip(i + 1) {
            *deeper = 0;
        }
        let snapshot = *c;
        let mut out = lvl.text.clone();
        for k in (0..=i).rev() {
            let v = if snapshot[k] == 0 {
                start_of(k as u8)
            } else {
                snapshot[k]
            };
            let f = n
                .level(num_id, k as u8)
                .map(|l| l.fmt.as_str())
                .unwrap_or("decimal");
            out = out.replace(&format!("%{}", k + 1), &format(f, v));
        }
        Some((out, snapshot[i]))
    }
}

/// Whether a list paragraph is ordered: its numbering's top level, or — with
/// no numbering at all — a "List Number…" style name ("Unnumbered…" is not).
pub(crate) fn is_ordered(n: &Numbering, num_id: Option<u32>, style: Option<&str>) -> bool {
    num_id.and_then(|id| n.ordered(id)).unwrap_or_else(|| {
        let s = style.unwrap_or("").to_ascii_lowercase();
        s.contains("number") && !s.contains("unnumber")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legal() -> Numbering {
        Numbering::parse(
            r#"<w:numbering>
              <w:abstractNum w:abstractNumId="0">
                <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>
                <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1.%2."/></w:lvl>
                <w:lvl w:ilvl="2"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%3)"/></w:lvl>
              </w:abstractNum>
              <w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:lvlText w:val="&#xF0B7;"/></w:lvl></w:abstractNum>
              <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
              <w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>
              <w:num w:numId="3"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="5"/></w:lvlOverride></w:num>
            </w:numbering>"#,
        )
    }

    #[test]
    fn multi_level_counters_render_their_templates() {
        let n = legal();
        let mut c = Counters::default();
        let got: Vec<_> = [(0, 0), (0, 1), (0, 1), (0, 2), (0, 0), (0, 1)]
            .iter()
            .map(|(_, l)| c.advance(&n, 1, *l).map(|a| a.0).unwrap())
            .collect();
        assert_eq!(got, ["1.", "1.1.", "1.2.", "a)", "2.", "2.1."]);
    }

    #[test]
    fn deeper_than_defined_falls_back_and_still_counts() {
        let n = Numbering::parse(
            r#"<w:numbering><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/>
               <w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl></w:abstractNum>
               <w:num w:numId="6"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#,
        );
        let mut c = Counters::default();
        let got: Vec<_> = (0..3)
            .map(|_| c.advance(&n, 6, 1).map(|a| a.0).unwrap())
            .collect();
        assert_eq!(got, ["1.", "2.", "3."]);
    }

    #[test]
    fn symbol_bullets_and_start_overrides() {
        let n = legal();
        let mut c = Counters::default();
        assert_eq!(c.advance(&n, 2, 0).map(|a| a.0).as_deref(), Some("•"));
        assert_eq!(n.ordered(2), Some(false));
        assert_eq!(c.advance(&n, 3, 0).map(|a| a.0).as_deref(), Some("5."));
        assert_eq!(roman(14), "xiv");
        assert_eq!(letters(27), "aa");
    }
}
