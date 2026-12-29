//! Excel number format codes: a number as the sheet shows it (en-US).
//! Dates and times are not rendered here; [`NumFmt::time_kind`] tells which is which.

use super::common::round15;

/// Longer codes are cut (Excel's own limit).
const MAX_CODE: usize = 255;
/// Most decimal places shown.
const MAX_PLACES: usize = 30;

/// A date/time format with no date part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum TimeKind {
    /// A time of day (`h:mm`).
    Clock,
    /// Elapsed time (`[h]:mm`), where hours may pass 24.
    Elapsed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Tok {
    Lit(char),
    /// `0`, `#` or `?`.
    Digit(u8),
    Point,
    Comma,
    Percent,
    /// `E+` (true) or `E-`.
    Exp(bool),
    Slash,
    General,
    At,
    /// A date or time code letter; `[h]` is `Elapsed`.
    Date(char),
    Elapsed,
}

#[derive(Debug)]
struct Section {
    /// `[>100]`: operator (`<`, `l` <=, `>`, `g` >=, `=`, `n` <>) and bound.
    cond: Option<(char, f64)>,
    toks: Vec<Tok>,
}

/// A parsed format code. A code that cannot be understood has no sections.
#[derive(Debug)]
pub(super) struct NumFmt {
    sections: Vec<Section>,
}

impl NumFmt {
    pub(super) fn parse(code: &str) -> NumFmt {
        NumFmt {
            sections: parse_sections(code).unwrap_or_default(),
        }
    }

    pub(super) fn time_kind(&self) -> Option<TimeKind> {
        let toks = &self.sections.first()?.toks;
        if !is_date(toks) {
            return None;
        }
        let mut elapsed = false;
        let codes: Vec<char> = toks
            .iter()
            .filter_map(|t| match t {
                Tok::Date(c) => Some(*c),
                Tok::Elapsed => {
                    elapsed = true;
                    Some('h')
                }
                _ => None,
            })
            .collect();
        for (i, &c) in codes.iter().enumerate() {
            match c {
                'h' | 's' | 'A' => {}
                // `m` is minutes next to hours or seconds, else a month (`M`: mmm and longer).
                'm' => {
                    let hour_before = codes[..i].iter().rev().find(|&&c| c != 'm') == Some(&'h');
                    let second_after = codes[i + 1..].iter().find(|&&c| c != 'm') == Some(&'s');
                    if !(hour_before || second_after || elapsed) {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        Some(if elapsed {
            TimeKind::Elapsed
        } else {
            TimeKind::Clock
        })
    }

    /// The text the sheet shows, or `None` to keep the plain number: General, dates and times,
    /// codes not understood, and formats that would show nothing.
    pub(super) fn show(&self, value: f64) -> Option<String> {
        if !value.is_finite() {
            return None;
        }
        // Text sections (`@`) never apply to numbers.
        let numeric: Vec<&Section> = self
            .sections
            .iter()
            .take(3)
            .filter(|s| !s.toks.contains(&Tok::At))
            .collect();
        let negative = value < 0.0;
        let conditional = numeric.iter().any(|s| s.cond.is_some());
        let (section, minus) = if conditional {
            let s = *numeric
                .iter()
                .find(|s| s.cond.is_none_or(|c| holds(c, value)))?;
            // A condition only negatives can meet stands for the sign itself.
            let own_sign = matches!(s.cond, Some(('<' | 'l', b)) if b <= 0.0)
                || matches!(s.cond, Some(('=', b)) if b < 0.0);
            (s, negative && !own_sign)
        } else {
            match numeric.as_slice() {
                [] => return None,
                [_, neg, ..] if negative => (*neg, false),
                [_, _, zero] if value == 0.0 => (*zero, false),
                [first, ..] => (*first, negative),
            }
        };
        if is_date(&section.toks) {
            return None;
        }
        let (body, zero) = render(&section.toks, value.abs())?;
        let mut out = body.trim().to_string();
        if out.is_empty() {
            return None;
        }
        let mut minus = minus;
        // A negative section that only changes the colour must not lose the sign.
        if negative && !conditional && numeric.len() > 1 && std::ptr::eq(section, numeric[1]) {
            let positive = render(&numeric[0].toks, value.abs());
            minus = positive.is_some_and(|(p, _)| p.trim() == out)
                && !out.starts_with('-')
                && !out.ends_with('-')
                && !out.contains('(');
        }
        // General with its sign is the plain number.
        if section.toks == [Tok::General] && minus == negative {
            return None;
        }
        if zero {
            // Never "-0"; a lone dash is how accounting formats show zero.
            if let Some(rest) = out.strip_prefix('-').filter(|r| !r.is_empty()) {
                out = rest.to_string();
            }
        } else if minus {
            out.insert(0, '-');
        }
        Some(out)
    }
}

fn holds((op, bound): (char, f64), v: f64) -> bool {
    match op {
        '<' => v < bound,
        'l' => v <= bound,
        '>' => v > bound,
        'g' => v >= bound,
        '=' => v == bound,
        _ => v != bound,
    }
}

fn is_date(toks: &[Tok]) -> bool {
    toks.iter()
        .any(|t| matches!(t, Tok::Date(_) | Tok::Elapsed))
}

fn parse_sections(code: &str) -> Option<Vec<Section>> {
    let chars: Vec<char> = code.chars().take(MAX_CODE).collect();
    let mut sections = Vec::new();
    let mut toks = Vec::new();
    let mut cond = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let rest = &chars[i..];
        let starts = |word: &str| {
            rest.len() >= word.len()
                && word
                    .chars()
                    .zip(rest)
                    .all(|(a, b)| a.eq_ignore_ascii_case(b))
        };
        i += 1;
        match c {
            ';' => {
                sections.push(Section {
                    cond: cond.take(),
                    toks: std::mem::take(&mut toks),
                });
            }
            '"' => {
                let len = chars[i..].iter().position(|&c| c == '"')?;
                toks.extend(chars[i..i + len].iter().map(|&c| Tok::Lit(c)));
                i += len + 1;
            }
            '\\' | '!' => {
                toks.push(Tok::Lit(*chars.get(i)?));
                i += 1;
            }
            // Padding and fill characters are dropped.
            '_' | '*' => i += 1,
            '[' => {
                let len = chars[i..].iter().position(|&c| c == ']')?;
                let inner: String = chars[i..i + len].iter().collect();
                i += len + 1;
                bracket(&inner, &mut toks, &mut cond)?;
            }
            '0' | '#' | '?' => toks.push(Tok::Digit(c as u8)),
            '.' => toks.push(Tok::Point),
            ',' => toks.push(Tok::Comma),
            '%' => toks.push(Tok::Percent),
            '/' => toks.push(Tok::Slash),
            '@' => toks.push(Tok::At),
            'E' | 'e' if matches!(chars.get(i), Some('+' | '-')) => {
                toks.push(Tok::Exp(chars[i] == '+'));
                i += 1;
            }
            _ if starts("general") => {
                toks.push(Tok::General);
                i += 6;
            }
            _ if starts("am/pm") => {
                toks.push(Tok::Date('A'));
                i += 4;
            }
            _ if starts("a/p") => {
                toks.push(Tok::Date('A'));
                i += 2;
            }
            _ if c.is_ascii_alphabetic() => {
                let l = c.to_ascii_lowercase();
                if !"ymdhsegba".contains(l) {
                    return None;
                }
                let run = 1 + chars[i..]
                    .iter()
                    .take_while(|n| n.eq_ignore_ascii_case(&c))
                    .count();
                i += run - 1;
                toks.push(Tok::Date(if l == 'm' && run > 2 { 'M' } else { l }));
            }
            _ => toks.push(Tok::Lit(c)),
        }
    }
    sections.push(Section { cond, toks });
    (sections.len() <= 4).then_some(sections)
}

/// `[...]`: a colour, a condition, a currency and locale, or elapsed time.
fn bracket(inner: &str, toks: &mut Vec<Tok>, cond: &mut Option<(char, f64)>) -> Option<()> {
    let low = inner.to_ascii_lowercase();
    if let Some(currency) = inner.strip_prefix('$') {
        let symbol = currency.split('-').next().unwrap_or("");
        toks.extend(symbol.chars().map(Tok::Lit));
    } else if inner.starts_with(['<', '>', '=']) {
        let ops = [
            ("<=", 'l'),
            (">=", 'g'),
            ("<>", 'n'),
            ("<", '<'),
            (">", '>'),
            ("=", '='),
        ];
        let (text, op) = ops.iter().find(|(t, _)| inner.starts_with(t))?;
        *cond = Some((*op, inner[text.len()..].trim().parse().ok()?));
    } else if !low.is_empty() && low.chars().all(|c| matches!(c, 'h' | 'm' | 's')) {
        toks.push(Tok::Elapsed);
    } else {
        let colours = [
            "black", "blue", "cyan", "green", "magenta", "red", "white", "yellow", "color",
            "dbnum", "natnum",
        ];
        colours.iter().any(|c| low.starts_with(c)).then_some(())?;
    }
    Some(())
}

/// The 15 significant digits Excel works with: the value is `0.d1d2d3... * 10^point`.
struct Dec {
    digits: Vec<u8>,
    point: i32,
}

impl Dec {
    fn new(v: f64) -> Dec {
        let s = format!("{v:.14e}");
        let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let digits = mantissa
            .bytes()
            .filter(u8::is_ascii_digit)
            .map(|b| b - b'0')
            .collect();
        let point = if v == 0.0 {
            0
        } else {
            exp.parse::<i32>().unwrap_or(0) + 1
        };
        Dec { digits, point }
    }

    /// Integer and fraction digits, rounded half away from zero at `places`.
    /// The integer part is empty for zero.
    fn round(&self, places: usize) -> (String, String) {
        let keep = self.point + places as i32;
        let digit = |i: i32| {
            usize::try_from(i)
                .ok()
                .and_then(|i| self.digits.get(i))
                .copied()
                .unwrap_or(0)
        };
        let mut all: Vec<u8> = (0..keep.max(0)).map(digit).collect();
        let mut point = self.point;
        if keep >= 0 && digit(keep) >= 5 {
            let mut i = all.len();
            loop {
                if i == 0 {
                    all.insert(0, 1);
                    point += 1;
                    break;
                }
                i -= 1;
                if all[i] == 9 {
                    all[i] = 0;
                } else {
                    all[i] += 1;
                    break;
                }
            }
        }
        let text = |d: u8| char::from(b'0' + d);
        let split = usize::try_from(point).unwrap_or(0).min(all.len());
        let int: String = all[..split]
            .iter()
            .map(|&d| text(d))
            .skip_while(|&c| c == '0')
            .collect();
        let mut frac = "0".repeat(usize::try_from(-point).unwrap_or(0).min(places));
        frac.extend(all[split..].iter().map(|&d| text(d)));
        frac.truncate(places);
        while frac.len() < places {
            frac.push('0');
        }
        (int, frac)
    }
}

/// The text of a number section for `v >= 0`, and whether the number shown is zero.
fn render(toks: &[Tok], v: f64) -> Option<(String, bool)> {
    if let Some(slash) = toks.iter().position(|t| *t == Tok::Slash) {
        if slash > 0 && matches!(toks[slash - 1], Tok::Digit(_)) {
            return fraction(toks, slash, v);
        }
    }
    let mut dec = Dec::new(v);
    let is_digit = |t: &Tok| matches!(t, Tok::Digit(_));
    // Commas group thousands between digits, scale by 1000 after the last one.
    let mut grouped = false;
    let mut body = Vec::with_capacity(toks.len());
    for (i, &t) in toks.iter().enumerate() {
        match t {
            Tok::Percent => {
                dec.point += 2;
                body.push(Tok::Lit('%'));
            }
            Tok::Comma => {
                let before = toks[..i].iter().rev().find(|t| **t != Tok::Comma);
                if !before.is_some_and(is_digit) {
                    body.push(Tok::Lit(','));
                } else if toks[i..]
                    .iter()
                    .take_while(|t| !matches!(t, Tok::Point | Tok::Exp(_)))
                    .any(is_digit)
                {
                    grouped = true;
                } else {
                    dec.point -= 3;
                }
            }
            Tok::Slash => body.push(Tok::Lit('/')),
            t => body.push(t),
        }
    }
    if v == 0.0 {
        dec.point = 0;
    }
    if body.contains(&Tok::General) {
        let mut out = String::new();
        for t in &body {
            match t {
                Tok::General => out.push_str(&round15(v).to_string()),
                Tok::Lit(c) => out.push(*c),
                Tok::Point => out.push('.'),
                Tok::Digit(d) => out.push(char::from(*d)),
                _ => return None,
            }
        }
        return Some((out, v == 0.0));
    }
    let exp_at = body.iter().position(|t| matches!(t, Tok::Exp(_)));
    let (mantissa, exponent) = body.split_at(exp_at.unwrap_or(body.len()));
    let point_at = mantissa.iter().position(|t| *t == Tok::Point);
    let (int_toks, frac_toks) = mantissa.split_at(point_at.unwrap_or(mantissa.len()));
    let places = frac_toks
        .iter()
        .filter(|t| is_digit(t))
        .count()
        .min(MAX_PLACES);
    let mut exp = 0;
    let (int, frac) = if exponent.is_empty() {
        dec.round(places)
    } else {
        // The exponent is a multiple of the integer places: `##0.0E+0` is engineering.
        let width = int_toks.iter().filter(|t| is_digit(t)).count().max(1) as i32;
        let point = dec.point;
        if v != 0.0 {
            exp = (point - 1).div_euclid(width) * width;
        }
        let mantissa_at = |exp: i32| {
            Dec {
                digits: dec.digits.clone(),
                point: point - exp,
            }
            .round(places)
        };
        let mut m = mantissa_at(exp);
        if m.0.len() as i32 > width {
            exp += width;
            m = mantissa_at(exp);
        }
        m
    };
    let zero = int.is_empty() && frac.bytes().all(|b| b == b'0');

    // With no integer placeholder but a point (`.00`), the integer digits still show.
    let mut out = if int_toks.iter().any(is_digit) {
        integer(int_toks, &int, grouped)
    } else {
        let mut lead = literals(int_toks);
        if point_at.is_some() {
            lead.push_str(&int);
        }
        lead
    };
    let mut tail: Vec<char> = Vec::new();
    let mut digits = frac.chars();
    let mut shown = 0;
    for t in frac_toks {
        match t {
            Tok::Point => tail.push('.'),
            Tok::Lit(c) => tail.push(*c),
            Tok::Digit(_) if shown < places => {
                shown += 1;
                tail.push(digits.next().unwrap_or('0'));
            }
            _ => {}
        }
    }
    // Trailing zeros: dropped under `#`, blank under `?`.
    let mut slots = frac_toks
        .iter()
        .filter_map(|t| match t {
            Tok::Digit(d) => Some(*d),
            _ => None,
        })
        .take(places)
        .collect::<Vec<_>>();
    let mut i = tail.len();
    while i > 0 && !slots.is_empty() {
        i -= 1;
        if !tail[i].is_ascii_digit() {
            continue;
        }
        match slots.pop() {
            Some(b'#') if tail[i] == '0' => {
                tail.remove(i);
            }
            Some(b'?') if tail[i] == '0' => tail[i] = ' ',
            _ => break,
        }
    }
    out.extend(tail);
    if let Some(Tok::Exp(plus)) = exponent.first() {
        out.push('E');
        if exp < 0 {
            out.push('-');
        } else if *plus {
            out.push('+');
        }
        out.push_str(&integer(
            &exponent[1..],
            &exp.unsigned_abs().to_string(),
            false,
        ));
    }
    Some((out, zero))
}

fn literals(toks: &[Tok]) -> String {
    toks.iter()
        .filter_map(|t| match t {
            Tok::Lit(c) => Some(*c),
            _ => None,
        })
        .collect()
}

/// Lays `digits` into the placeholders from the right; the leftmost takes what is left over.
fn integer(toks: &[Tok], digits: &str, grouped: bool) -> String {
    let first = toks.iter().position(|t| matches!(t, Tok::Digit(_)));
    let mut rest = digits.chars().rev().peekable();
    let mut out = Vec::new(); // reversed
    let mut count = 0;
    let mut put = |out: &mut Vec<char>, c: char| {
        if grouped && count > 0 && count % 3 == 0 {
            out.push(if c == ' ' { ' ' } else { ',' });
        }
        count += 1;
        out.push(c);
    };
    for (i, t) in toks.iter().enumerate().rev() {
        match t {
            Tok::Lit(c) => out.push(*c),
            Tok::Digit(d) => {
                match (rest.next(), d) {
                    (Some(c), _) => put(&mut out, c),
                    (None, b'0') => put(&mut out, '0'),
                    (None, b'?') => put(&mut out, ' '),
                    _ => {}
                }
                if Some(i) == first {
                    for c in rest.by_ref() {
                        put(&mut out, c);
                    }
                }
            }
            _ => {}
        }
    }
    out.into_iter().rev().collect()
}

/// `# ?/?` and `# ?/8`.
fn fraction(toks: &[Tok], slash: usize, v: f64) -> Option<(String, bool)> {
    let is_digit = |t: &Tok| matches!(t, Tok::Digit(_));
    let num_start = toks[..slash]
        .iter()
        .rposition(|t| !is_digit(t))
        .map_or(0, |i| i + 1);
    let (head, num_toks) = toks[..slash].split_at(num_start);
    // A fixed denominator is written in digits; `0` is also a placeholder.
    let after = &toks[slash + 1..];
    let den_len = after
        .iter()
        .take_while(|t| matches!(t, Tok::Digit(_) | Tok::Lit('1'..='9')))
        .count();
    let (den_toks, suffix) = after.split_at(den_len);
    let fixed = den_toks.iter().any(|t| matches!(t, Tok::Lit(_)));
    let int_end = head.iter().rposition(is_digit).map_or(0, |i| i + 1);
    let (int_toks, gap) = head.split_at(int_end);
    let has_int = !int_toks.is_empty();
    if den_len == 0 {
        return None;
    }

    let mut whole = if has_int { v.trunc() } else { 0.0 };
    let part = v - whole;
    let (mut num, den) = if fixed {
        let den: String = den_toks
            .iter()
            .map(|t| match t {
                Tok::Lit(c) => *c,
                Tok::Digit(d) => char::from(*d),
                _ => '0',
            })
            .collect();
        let den: f64 = den.parse().ok()?;
        ((part * den).round(), den)
    } else {
        // ponytail: a linear search over denominators of up to 3 digits, Excel's own limit.
        let max = 10u32.pow(den_len.min(3) as u32) - 1;
        let mut best = (part.round(), 1.0, (part - part.round()).abs());
        for d in 2..=max {
            let d = f64::from(d);
            let n = (part * d).round();
            let error = (part - n / d).abs();
            if error < best.2 - 1e-12 {
                best = (n, d, error);
            }
        }
        (best.0, best.1)
    };
    if has_int && num >= den {
        whole += 1.0;
        num -= den;
    }
    let zero = whole == 0.0 && num == 0.0;
    let digits = |v: f64| Dec::new(v).round(0).0;

    let mut out = String::new();
    if has_int {
        let mut int = digits(whole);
        if zero && int.is_empty() {
            int.push('0');
        }
        out = integer(int_toks, &int, false);
    } else {
        out.push_str(&literals(int_toks));
    }
    out.push_str(&literals(gap));
    if num != 0.0 || !has_int {
        let mut n = digits(num);
        if n.is_empty() {
            n.push('0');
        }
        let pad = |len: usize, toks: &[Tok]| {
            let blanks = toks.iter().filter(|t| **t == Tok::Digit(b'?')).count();
            " ".repeat(blanks.saturating_sub(len))
        };
        let d = digits(den);
        out.push_str(&pad(n.len(), num_toks));
        out.push_str(&n);
        out.push('/');
        out.push_str(&d);
        if !fixed {
            out.push_str(&pad(d.len(), den_toks));
        }
    }
    out.push_str(&literals(suffix));
    Some((out, zero))
}

#[cfg(test)]
#[path = "numfmt_tests.rs"]
mod tests;
