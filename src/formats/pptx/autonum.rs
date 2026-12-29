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

/// Number one body's paragraphs (none of them empty). A list restarts where its
/// type or start changes, or a paragraph without numbering comes between.
pub(super) fn number(paras: &mut [Para]) {
    // Per level: scheme, start, and the last number.
    let mut open: [Option<(String, u32, u32)>; LEVELS] = Default::default();
    for p in paras {
        let level = usize::from(p.level).min(LEVELS - 1);
        let Some((scheme, start)) = p.auto.take().filter(|_| p.numbered) else {
            open[level..].fill(None);
            continue;
        };
        let n = match &open[level] {
            Some((s, from, last)) if *s == scheme && *from == start => last.saturating_add(1),
            _ => start,
        };
        // Deeper lists count afresh under each item.
        open[level + 1..].fill(None);
        p.marker = Some(written(&scheme, n));
        p.number = Some(n);
        open[level] = Some((scheme, start, n));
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
