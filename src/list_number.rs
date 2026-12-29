//! List numbers as a document shows them, for the formats that store a counter
//! and a style instead of the printed number.

/// `a`..`z`, `aa`, `bb`: Word, PowerPoint and OpenDocument repeat the letter.
pub(crate) fn letters(n: u32) -> String {
    // Word stops at 30 letters.
    if n > 780 {
        return n.to_string();
    }
    let n = n.max(1) - 1;
    let ch = (b'a' + (n % 26) as u8) as char;
    ch.to_string().repeat((n / 26 + 1) as usize)
}

/// `a`..`z`, `aa`, `ab`: HTML counts as spreadsheet columns do.
#[allow(dead_code)]
pub(crate) fn columns(mut n: u32) -> String {
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push((b'a' + (n % 26) as u8) as char);
        n /= 26;
    }
    out.iter().rev().collect()
}

pub(crate) fn roman(mut n: u32) -> String {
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
    // A numeral grows by a letter each thousand; Word counts to 32,767.
    if n == 0 || n > 32_767 {
        return n.to_string();
    }
    let mut s = String::new();
    for (v, r) in T {
        while n >= *v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}

/// A list item's line in chunk text: its number, then its text. A bullet says
/// nothing the text does not, so callers pass `None` for one.
#[allow(dead_code)]
pub(crate) fn line(number: Option<&str>, text: &str) -> String {
    match number {
        Some(n) if !n.is_empty() => format!("{n} {text}"),
        _ => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_as_the_document_shows_them() {
        assert_eq!([1, 26, 27, 28].map(letters), ["a", "z", "aa", "bb"]);
        assert_eq!(
            [1, 26, 27, 28, 703].map(columns),
            ["a", "z", "aa", "ab", "aaa"]
        );
        assert_eq!([4, 19, 2024].map(roman), ["iv", "xix", "mmxxiv"]);
        // A huge start value stays short.
        assert!([letters(u32::MAX), columns(u32::MAX), roman(u32::MAX)]
            .iter()
            .all(|s| s.len() < 12));
        assert_eq!(line(Some("2."), "x"), "2. x");
        assert_eq!(line(None, "x"), "x");
    }
}
