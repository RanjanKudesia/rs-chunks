//! Two-column forms (`Name | Ann`, `Born | 1990-01-01`): their first row is
//! data, not a header. Shared by the spreadsheet and delimited-text formats.

use super::csv::chunker::{looks_numeric, HEADER_SNIFF_ROWS};

/// Filled rows looked at: the header candidate and the sample below it.
const ROWS: usize = HEADER_SNIFF_ROWS + 1;

/// Words that head a column of mixed values (`Field | Value`).
const HEADING_WORDS: [&str; 11] = [
    "value",
    "values",
    "amount",
    "description",
    "details",
    "answer",
    "response",
    "result",
    "data",
    "content",
    "setting",
];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Number,
    Date,
}

/// `None` for a blank or a missing-value mark.
fn kind(value: &str) -> Option<Kind> {
    let v = value.trim();
    let missing = ["n/a", "na", "null", "none", "-", "–", "—", "..", "?"];
    // `#N/A`, `#REF!` and other cell errors.
    if v.is_empty() || v.starts_with('#') || missing.iter().any(|m| v.eq_ignore_ascii_case(m)) {
        return None;
    }
    let date = v.starts_with(|c: char| c.is_ascii_digit())
        && v.contains(['-', '/', ':'])
        && v.chars()
            .all(|c| c.is_ascii_digit() || "-/:. T".contains(c));
    Some(if date {
        Kind::Date
    } else if looks_numeric(v) {
        Kind::Number
    } else {
        Kind::Text
    })
}

/// Whether `rows`, from the header candidate down, are a two-column form.
pub(crate) fn is_form<R>(rows: impl Iterator<Item = R>) -> bool
where
    R: Iterator<Item = String>,
{
    let mut columns: Vec<usize> = Vec::with_capacity(2);
    let mut sample: Vec<[(usize, String); 2]> = Vec::new();
    for row in rows {
        let mut cells = row.enumerate().filter(|(_, v)| !v.trim().is_empty());
        let Some(first) = cells.next() else {
            continue;
        };
        let second = cells.next();
        if cells.next().is_some() {
            return false;
        }
        for column in [Some(first.0), second.as_ref().map(|c| c.0)]
            .into_iter()
            .flatten()
        {
            if !columns.contains(&column) {
                if columns.len() == 2 {
                    return false;
                }
                columns.push(column);
            }
        }
        sample.push([first, second.unwrap_or_default()]);
        if sample.len() == ROWS {
            break;
        }
    }
    let [a, b] = columns[..] else {
        return false;
    };
    let (a, b) = (a.min(b), a.max(b));
    let cell = |row: &[(usize, String); 2], column| {
        let found = row.iter().find(|c| c.0 == column && !c.1.is_empty());
        found.map_or("", |c| c.1.trim()).to_string()
    };
    let rows: Vec<(String, String)> = sample.iter().map(|r| (cell(r, a), cell(r, b))).collect();
    if rows.len() < 2 {
        return false;
    }

    let labels = rows.iter().filter(|r| !r.0.is_empty());
    let colons = labels
        .clone()
        .filter(|r| r.0.ends_with([':', '：']))
        .count();
    if colons * 2 > labels.count() {
        return true;
    }

    let heading = rows[0].1.to_lowercase();
    if HEADING_WORDS.contains(&heading.as_str()) {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    if !rows
        .iter()
        .all(|r| kind(&r.0) == Some(Kind::Text) && seen.insert(r.0.as_str()))
    {
        return false;
    }
    // Truly mixed: no kind makes up more than two thirds of the values, so a
    // table with a few odd ones (`absent` among scores) keeps its header.
    let mut counts = [0usize; 3];
    for found in rows[1..].iter().filter_map(|r| kind(&r.1)) {
        counts[found as usize] += 1;
    }
    let most = counts.into_iter().max().unwrap_or(0);
    most > 0 && most * 3 <= counts.iter().sum::<usize>() * 2
}

#[cfg(test)]
mod tests {
    fn form(table: &str) -> bool {
        super::is_form(
            table
                .split(';')
                .map(|row| row.split('|').map(str::to_string)),
        )
    }

    #[test]
    fn tells_a_form_from_a_table() {
        for table in [
            "Name|Ann;Born|1990-01-01;Paid|25",
            "Name|Ann;City|Oslo;Paid|$1,250.00;Active|yes",
            "Name:|Ann;City:|Oslo",
            "Field:|Value;Born:|date;Paid:|25",
            "|Name|Ann;;|Born|1990-01-01;|Paid|25",
        ] {
            assert!(form(table), "{table}");
        }
        for table in [
            "Field|Value;Born|1990-01-01;Paid|25",
            "Metric| AMOUNT ;Born|1990-01-01;Paid|25",
            "Country|Population;Norway|5500000;Chad|n/a;Peru|34000000",
            "Name|City;Ann|Oslo;Bob|Rome",
            "Country|Population;Norway|5500000",
            "Year|Sales;2020|5;2021|seven",
            "Name|Ann;Born|1990-01-01;Born|25",
            "Name|Ann|x;Born|1990-01-01;Paid|25",
            "Name|Ann",
            "Product|Stock;Apple|5;Pear|out of stock;Fig|7;Kiwi|9;Lime|12",
            "Student|Score;Ann|81;Bob|absent;Cy|67;Dee|90",
        ] {
            assert!(!form(table), "{table}");
        }
    }
}
