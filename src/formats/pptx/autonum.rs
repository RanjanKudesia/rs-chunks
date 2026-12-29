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

/// The count a marker stands for, for a document that keeps only the marker.
/// `previous` is the count before it at its level, which tells `i.` after
/// `h.` from a roman one.
pub(super) fn counted(marker: &str, previous: Option<u32>) -> Option<u32> {
    let core = marker.trim_matches(['(', ')', '.']);
    if let Ok(n) = core.parse() {
        return Some(n);
    }
    let lower = core.to_ascii_lowercase();
    let first = *lower.as_bytes().first()?;
    let letter = (first.is_ascii_lowercase() && lower.bytes().all(|b| b == first))
        .then(|| (lower.len().min(30) as u32 - 1) * 26 + u32::from(first - b'a') + 1);
    let value = |b| match b {
        b'i' => 1,
        b'v' => 5,
        b'x' => 10,
        b'l' => 50,
        b'c' => 100,
        b'd' => 500,
        b'm' => 1000,
        _ => 0,
    };
    let (mut sum, mut most) = (0i64, 0);
    for b in lower.bytes().rev().take(64) {
        let v = value(b);
        sum += if v < most { -v } else { v };
        most = most.max(v);
    }
    let numeral = u32::try_from(sum)
        .ok()
        .filter(|&n| n > 0 && roman(n) == lower);
    let follows = |n| previous.is_some_and(|p| p.checked_add(1) == Some(n));
    match (letter, numeral) {
        (Some(l), Some(_)) if follows(l) => Some(l),
        (Some(_), Some(n)) if follows(n) => Some(n),
        // A lone `c` or `m` starts a list of letters, not at a hundred.
        (Some(l), Some(_)) if lower.len() == 1 && !"ivx".contains(&lower) => Some(l),
        (letter, numeral) => numeral.or(letter),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_count_back() {
        for scheme in ["arabicPeriod", "alphaLcParenR", "romanUcParenBoth"] {
            let mut previous = None;
            for n in 1..60 {
                let back = counted(&written(scheme, n), previous);
                assert_eq!(back, Some(n), "{scheme} {n}");
                previous = back;
            }
        }
    }
}
