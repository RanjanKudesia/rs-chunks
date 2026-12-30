//! `a:buAutoNum`: the number each numbered paragraph shows. PowerPoint stores
//! only the type and the start, and counts within one text body.

use super::slide_walk::Para;
use crate::list_number::{letters, roman};

/// `a:pPr@lvl` has nine values.
const LEVELS: usize = 9;

/// `n` as `scheme` (`arabicPeriod`, `romanUcParenBoth`, …) writes it. A scheme
/// of another script is written as a decimal with a period.
fn written(scheme: &str, n: u32) -> String {
    let (kind, form) = ["Period", "ParenR", "ParenBoth", "Plain"]
        .iter()
        .find_map(|form| Some((scheme.strip_suffix(form)?, *form)))
        .unwrap_or_default();
    let n_as = match kind {
        "arabic" => n.to_string(),
        "alphaLc" => letters(n),
        "alphaUc" => letters(n).to_ascii_uppercase(),
        "romanLc" => roman(n),
        "romanUc" => roman(n).to_ascii_uppercase(),
        _ => return format!("{n}."),
    };
    match form {
        "ParenR" => format!("{n_as})"),
        "ParenBoth" => format!("({n_as})"),
        "Plain" => n_as,
        _ => format!("{n_as}."),
    }
}

/// The count of one text body. A list restarts where its type or start
/// changes, or a paragraph without numbering comes between.
#[derive(Default)]
pub(crate) struct Counter {
    /// Per level: scheme, start, and the last number.
    open: [Option<(String, u32, u32)>; LEVELS],
}

impl Counter {
    /// The next (none of them empty) paragraph of the body: `auto` is its
    /// scheme and start when it is numbered. Returns what it shows.
    pub(crate) fn next(&mut self, level: u8, auto: Option<(String, u32)>) -> Option<(String, u32)> {
        let level = usize::from(level).min(LEVELS - 1);
        let Some((scheme, start)) = auto else {
            self.open[level..].fill(None);
            return None;
        };
        let n = match &self.open[level] {
            Some((s, from, last)) if *s == scheme && *from == start => last.saturating_add(1),
            _ => start,
        };
        // Deeper lists count afresh under each item.
        self.open[level + 1..].fill(None);
        let shown = written(&scheme, n);
        self.open[level] = Some((scheme, start, n));
        Some((shown, n))
    }
}

/// Number one body's paragraphs.
pub(super) fn number(paras: &mut [Para]) {
    let mut counter = Counter::default();
    for p in paras {
        let auto = p.auto.take().filter(|_| p.numbered);
        if let Some((marker, n)) = counter.next(p.level, auto) {
            p.marker = Some(marker);
            p.number = Some(n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_count_back() {
        for scheme in ["arabicPeriod", "alphaLcParenR", "romanUcParenBoth"] {
            let mut values = crate::formats::md::list::MarkerValues::default();
            for n in 1..60 {
                let back = values.read(0, &written(scheme, n));
                assert_eq!(back, Some(n), "{scheme} {n}");
            }
        }
    }
}
