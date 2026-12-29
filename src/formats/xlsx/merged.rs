//! Merged cells: the value of a merge is repeated where a reader would see
//! it. The file keeps it in the first cell only, so without this the rows
//! under a merged category, and the columns under a merged heading, lose it.
//!
//! Down, in each further row of the merge that holds something else, the
//! first column gets the value. Across, in the header row only, the covered
//! cells get it too, so that each column is labelled.

use std::collections::HashMap;

use calamine::{Data, Range};

use super::common::{
    cell_to_string, header_below_title, parse_range_ref, row_is_empty_public, Title,
};
use super::grid::GridBudget;
use super::page_aware::range_ref_from_indices;

/// First row, first column, last row, last column, from 0.
pub(crate) type Rect = (usize, usize, usize, usize);

/// Merges kept per sheet; a hostile file gets no more.
const MAX_MERGES: usize = 10_000;
/// A longer value is not worth repeating.
const MAX_VALUE: usize = 256;

/// Whether no more merges are taken.
pub(super) fn full(merges: &[Rect]) -> bool {
    merges.len() >= MAX_MERGES
}

/// Add a merge of more than one cell, while there is room.
pub(super) fn push(merges: &mut Vec<Rect>, rect: Rect) {
    if !full(merges) && (rect.0 < rect.2 || rect.1 < rect.3) {
        merges.push(rect);
    }
}

/// The merges as the structured document writes them: `"A2:A5"`.
pub(super) fn names(merges: &[Rect]) -> Vec<String> {
    merges
        .iter()
        .map(|&(r0, c0, r1, c1)| range_ref_from_indices(r0, c0, r1, c1))
        .collect()
}

/// The reverse of [`names`].
pub(super) fn from_names(names: &[String]) -> Vec<Rect> {
    let mut merges = Vec::new();
    for rect in names.iter().filter_map(|n| parse_range_ref(n)) {
        push(&mut merges, rect);
    }
    merges.sort_unstable();
    merges
}

/// Repeat the values of `merges` (sorted) over the grid. Returns the cells
/// written, sorted: they are not the file's. No cell is overwritten, none
/// outside the grid is made, and the copies stop when the budget does.
pub(super) fn fill(
    range: &mut Range<Data>,
    merges: &[Rect],
    budget: &mut GridBudget,
) -> Vec<(u32, u32)> {
    let mut written = Vec::new();
    let (Some(first), Some(last)) = (range.start(), range.end()) else {
        return written;
    };
    if !merges.is_empty() {
        let grid = (
            first.0 as usize,
            first.1 as usize,
            last.0 as usize,
            last.1 as usize,
        );
        down(range, grid, merges, budget, &mut written);
        across(range, grid, merges, budget, &mut written);
        written.sort_unstable();
    }
    written
}

/// The merge's value, if it is one to repeat.
fn value_at(range: &Range<Data>, row: usize, col: usize) -> Option<(Data, usize)> {
    let value = range.get_value((row as u32, col as u32))?;
    let len = match value {
        Data::Empty => return None,
        Data::String(s) => s.len(),
        other => cell_to_string(other).len(),
    };
    (1..=MAX_VALUE).contains(&len).then(|| (value.clone(), len))
}

/// Write `value` into an empty cell. `false` when the budget is used up.
fn copy(
    range: &mut Range<Data>,
    at: (u32, u32),
    (value, len): &(Data, usize),
    budget: &mut GridBudget,
    written: &mut Vec<(u32, u32)>,
) -> bool {
    if !matches!(range.get_value(at), Some(Data::Empty)) {
        return true;
    }
    if !budget.repeat(*len) {
        return false;
    }
    range.set_value(at, value.clone());
    written.push(at);
    true
}

fn down(
    range: &mut Range<Data>,
    (top, left, bottom, right): Rect,
    merges: &[Rect],
    budget: &mut GridBudget,
    written: &mut Vec<(u32, u32)>,
) {
    // The rows that hold something, as the file has them.
    let filled: Vec<usize> = range
        .rows()
        .enumerate()
        .filter(|(_, row)| !row_is_empty_public(row))
        .map(|(i, _)| top + i)
        .collect();
    // How far down each column has been done, so that merges laid over one
    // another are walked once.
    let mut done: HashMap<usize, usize> = HashMap::new();
    for &(r0, c0, r1, _) in merges {
        if r1 <= r0 || !(top..=bottom).contains(&r0) || !(left..=right).contains(&c0) {
            continue;
        }
        let from = (r0 + 1).max(done.get(&c0).copied().unwrap_or(0));
        let to = r1.min(bottom);
        if from > to {
            continue;
        }
        let Some(value) = value_at(range, r0, c0) else {
            continue;
        };
        for &row in &filled[filled.partition_point(|&r| r < from)..] {
            if row > to {
                break;
            }
            if !copy(range, (row as u32, c0 as u32), &value, budget, written) {
                return;
            }
        }
        done.insert(c0, to + 1);
    }
}

/// Only text is copied, so which row is the header does not change.
fn across(
    range: &mut Range<Data>,
    (top, left, _, right): Rect,
    merges: &[Rect],
    budget: &mut GridBudget,
    written: &mut Vec<(u32, u32)>,
) {
    let rows: Vec<&[Data]> = range.rows().collect();
    let Some(header) = header_below_title(&rows, Title::of(&rows, 0).skip) else {
        return;
    };
    // A merged title has nothing beside it, and stays one.
    if rows[header]
        .iter()
        .filter(|c| !matches!(c, Data::Empty))
        .nth(1)
        .is_none()
    {
        return;
    }
    let header = top + header;
    let mut done = 0;
    for &(r0, c0, _, c1) in merges {
        if r0 != header || c1 <= c0 || !(left..=right).contains(&c0) {
            continue;
        }
        let Some(value) = value_at(range, r0, c0).filter(|(v, _)| matches!(v, Data::String(_)))
        else {
            continue;
        };
        for col in (c0 + 1).max(done)..=c1.min(right) {
            if !copy(range, (r0 as u32, col as u32), &value, budget, written) {
                return;
            }
        }
        done = done.max(c1.min(right) + 1);
    }
}

/// [`across`] for a table that has a header row of its own: `cells` are those
/// of sheet row `row` from column `first_col`, and `merges` is sorted.
pub(super) fn fill_header(cells: &mut [Data], merges: &[Rect], row: usize, first_col: usize) {
    let mut filled = cells.iter().filter(|c| !matches!(c, Data::Empty));
    if filled.nth(1).is_none() {
        return;
    }
    let mut done = 0;
    for &(r0, c0, _, c1) in &merges[merges.partition_point(|m| m.0 < row)..] {
        if r0 != row {
            break;
        }
        let Some(at) = c0.checked_sub(first_col).filter(|_| c1 > c0) else {
            continue;
        };
        let Some(Data::String(value)) = cells.get(at) else {
            continue;
        };
        if !(1..=MAX_VALUE).contains(&value.len()) {
            continue;
        }
        let value = cells[at].clone();
        let end = (c1 - first_col + 1).min(cells.len());
        for cell in &mut cells[(at + 1).max(done).min(end)..end] {
            if matches!(cell, Data::Empty) {
                *cell = value.clone();
            }
        }
        done = done.max(end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(rows: u32, cols: u32, cells: &[(u32, u32, &str)]) -> Range<Data> {
        let mut range = Range::new((0, 0), (rows - 1, cols - 1));
        for &(r, c, v) in cells {
            range.set_value((r, c), Data::String(v.into()));
        }
        range
    }

    #[test]
    fn huge_and_overlapping_merges_stay_inside_the_grid() {
        let cells: Vec<(u32, u32, &str)> = (0..1000u32).map(|r| (r, 1, "x")).collect();
        let mut range = grid(1000, 2, &[&[(0, 0, "a")][..], &cells].concat());
        // Thousands of merges over one another, each a million rows long and
        // reaching past the sheet's last column.
        let mut merges = Vec::new();
        for _ in 0..20_000 {
            push(&mut merges, (0, 0, 1_048_575, 16_383));
        }
        assert_eq!(merges.len(), MAX_MERGES);
        let written = fill(&mut range, &merges, &mut GridBudget::default());
        assert_eq!(written.len(), 999);
        assert_eq!(range.end(), Some((999, 1)));
    }

    #[test]
    fn a_long_value_is_not_repeated() {
        let long = "y".repeat(MAX_VALUE + 1);
        let mut range = grid(2, 2, &[(0, 0, &long), (0, 1, "b"), (1, 1, "c")]);
        assert!(fill(&mut range, &[(0, 0, 1, 0)], &mut GridBudget::default()).is_empty());
    }

    #[test]
    fn only_merges_of_more_than_one_cell_inside_the_sheet_are_read() {
        let names = ["B2", "B2:B2", "A1:A99999999", "C3:C4", "A1:B1"].map(String::from);
        assert_eq!(from_names(&names), [(0, 0, 0, 1), (2, 2, 3, 2)]);
    }
}
