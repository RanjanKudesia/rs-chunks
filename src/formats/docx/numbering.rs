//! List markers as Word displays them: "1.", "a)", "iii.", "1.2.3", "•".
//!
//! Word stores a TEMPLATE, not the marker. A paragraph's numId points at a
//! w:num, which points at an abstractNum whose w:lvl for the paragraph's ilvl
//! gives a format (decimal, lowerLetter, …) and lvlText ("%1.%2."), where %N is
//! the running counter of level N. The counter is state across paragraphs, so
//! a marker cannot be read off a single paragraph — `Counters` walks them in
//! document order.

use std::collections::{HashMap, HashSet};

use quick_xml::events::Event;
use quick_xml::Reader;

#[derive(Debug, Clone, Default)]
pub(crate) struct Level {
    pub(crate) fmt: String,
    pub(crate) text: String,
    pub(crate) start: u32,
    /// `w:isLgl`: letters and Roman numerals show as digits (`Section 1.01`
    /// under `Article I`).
    pub(crate) legal: bool,
    /// `w:lvlRestart`: how many of the levels above restart this one; all of
    /// them where it is not given.
    pub(crate) restart: Option<u8>,
}

/// A `w:num`: the list it counts in, and what it changes there.
#[derive(Debug, Default)]
pub(crate) struct Num {
    pub(crate) abstract_id: u32,
    pub(crate) starts: HashMap<u8, u32>,
    pub(crate) levels: HashMap<u8, Level>,
}

#[derive(Debug, Default)]
pub(crate) struct Numbering {
    pub(crate) abstracts: HashMap<u32, HashMap<u8, Level>>,
    pub(crate) nums: HashMap<u32, Num>,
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
                        b"lvl" if abs.is_some() || override_lvl.is_some() => {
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
                        b"isLgl" => {
                            if let Some((_, l)) = lvl.as_mut() {
                                l.legal = !matches!(v().as_deref(), Some("0" | "false" | "off"));
                            }
                        }
                        b"lvlRestart" => {
                            if let Some((_, l)) = lvl.as_mut() {
                                l.restart = v().and_then(|s| s.parse().ok());
                            }
                        }
                        b"num" => num = attr(&e, b"numId").and_then(|s| s.parse().ok()),
                        b"abstractNumId" => {
                            if let (Some(id), Some(a)) = (num, v().and_then(|s| s.parse().ok())) {
                                n.nums.entry(id).or_default().abstract_id = a;
                            }
                        }
                        b"lvlOverride" => {
                            override_lvl = attr(&e, b"ilvl").and_then(|s| s.parse().ok())
                        }
                        b"startOverride" => {
                            if let (Some(id), Some(il), Some(s)) =
                                (num, override_lvl, v().and_then(|s| s.parse().ok()))
                            {
                                n.nums.entry(id).or_default().starts.insert(il, s);
                            }
                        }
                        _ => {}
                    }
                }
                Ok(Event::End(e)) => match e.local_name().as_ref() {
                    b"lvl" => {
                        let levels = match (abs, num) {
                            (Some(a), _) => Some(n.abstracts.entry(a).or_default()),
                            (_, Some(id)) => Some(&mut n.nums.entry(id).or_default().levels),
                            _ => None,
                        };
                        if let (Some(levels), Some((il, l))) = (levels, lvl.take()) {
                            levels.insert(il, l);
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
        let num = self.nums.get(&num_id)?;
        let own = num.levels.get(&ilvl);
        own.or_else(|| self.abstracts.get(&num.abstract_id)?.get(&ilvl))
    }

    /// Whether the list's top level is numbered rather than bulleted.
    pub(crate) fn ordered(&self, num_id: u32) -> Option<bool> {
        self.level(num_id, 0)
            .map(|l| !matches!(l.fmt.as_str(), "bullet" | "none" | ""))
    }
}

fn format(fmt: &str, n: u32) -> String {
    use crate::list_number::{letters, roman};
    match fmt {
        "lowerLetter" => letters(n),
        "upperLetter" => letters(n).to_uppercase(),
        "lowerRoman" => roman(n),
        "upperRoman" => roman(n).to_uppercase(),
        "decimalZero" => format!("{n:02}"),
        "none" => String::new(),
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
    /// By abstractNumId: every `w:num` of a list counts on from the others.
    counts: HashMap<u32, [Option<u32>; 9]>,
    /// The `w:startOverride`s used: each restarts its level once.
    restarted: HashSet<(u32, u8)>,
}

impl Counters {
    /// Advance and return both the marker Word displays and the counter's
    /// value at that level (`None` for bullets). Markdown can only write decimal
    /// ordered markers, so it uses the value; the JSON uses the marker. Both
    /// advance the SAME counters in the same order, so they always agree.
    pub(crate) fn advance(
        &mut self,
        n: &Numbering,
        num_id: u32,
        ilvl: u8,
    ) -> Option<(String, Option<u32>)> {
        // Style-nested lists ("List Bullet 2") sit deeper than the levels their
        // own numbering defines (often only level 0). Use the deepest defined
        // level at or above the request — and advance THAT level's counter,
        // or a "List Number 2" would print "1." for every item.
        let ilvl = (0..=ilvl.min(8))
            .rev()
            .find(|l| n.level(num_id, *l).is_some())?;
        let lvl = n.level(num_id, ilvl)?;
        let num = n.nums.get(&num_id)?;
        let overrides = &num.starts;
        let start_of = |il: u8| {
            overrides
                .get(&il)
                .copied()
                .or_else(|| n.level(num_id, il).map(|l| l.start))
                .unwrap_or(1)
        };
        let c = self.counts.entry(num.abstract_id).or_default();
        let i = ilvl as usize;
        let restarts = overrides.contains_key(&ilvl) && self.restarted.insert((num_id, ilvl));
        c[i] = Some(match c[i] {
            Some(n) if !restarts => n.saturating_add(1),
            _ => start_of(ilvl),
        });
        // Advancing a level restarts the deeper ones.
        for (k, deeper) in c.iter_mut().enumerate().skip(i + 1) {
            let restart = n.level(num_id, k as u8).and_then(|l| l.restart);
            if restart.is_none_or(|r| i < usize::from(r)) {
                *deeper = None;
            }
        }
        match lvl.fmt.as_str() {
            "none" => return None,
            "bullet" => return Some((bullet(&lvl.text), None)),
            _ => {}
        }
        let mut out = lvl.text.clone();
        for k in (0..=i).rev() {
            let v = c[k].unwrap_or_else(|| start_of(k as u8));
            let f = match n.level(num_id, k as u8).map(|l| l.fmt.as_str()) {
                Some("lowerLetter" | "upperLetter" | "lowerRoman" | "upperRoman") if lvl.legal => {
                    "decimal"
                }
                f => f.unwrap_or("decimal"),
            };
            out = out.replace(&format!("%{}", k + 1), &format(f, v));
        }
        Some((out, c[i]))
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
    use crate::list_number::{letters, roman};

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
