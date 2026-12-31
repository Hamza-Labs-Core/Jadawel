// SPDX-License-Identifier: MPL-2.0
//! Where the color rules of a pivot table are after its results got another size.
use std::collections::BTreeMap;

use crate::model::MergedRange;
use crate::pivot_show::{Frame, Side};

/// The most lines that are looked at for one block of rules.
const MAX_LINES: usize = 2_000_000;

/// The lines of a report along one side, counted from its start: titles, then those of each
/// item, then totals.
#[derive(Clone, Copy)]
struct Lines {
    items: u32,
    totals: u32,
    end: u32,
    group: u32,
}

impl Lines {
    /// `None` if a side of this length does not have these parts.
    fn of(length: u32, side: Side) -> Option<Self> {
        let totals = length.checked_sub(side.totals)?;
        let is_whole = side.group > 0
            && side.titles > 0
            && side.titles <= totals
            && (totals - side.titles).is_multiple_of(side.group);
        is_whole.then_some(Self {
            items: side.titles,
            totals,
            end: length,
            group: side.group,
        })
    }

    fn details(self) -> u32 {
        (self.totals - self.items) / self.group
    }
}

/// The new place of one line that has a rule.
fn moved(line: u32, old: Lines, new: Lines) -> u32 {
    let to = if line >= old.totals {
        new.totals + (line - old.totals)
    } else if line < old.items {
        line.min(new.items - 1)
    } else {
        let to = new.items + (line - old.items);
        to.min(new.totals - 1).max(new.items)
    };
    to.min(new.end - 1)
}

/// The new first and last row of a rule. One for all items also gets the new ones.
fn rows((first, last): (u32, u32), old: Lines, new: Lines) -> (u32, u32) {
    let start = moved(first, old, new);
    let end = if first <= old.items && last + 1 == old.totals && old.items < old.totals {
        new.totals - 1
    } else if first < old.totals && last + 1 == old.end {
        new.end - 1
    } else {
        moved(last, old, new)
    };
    (start, end.max(start))
}

/// Which columns have a rule after the change. A rule belongs to some of the values that are
/// beside each other for each item, and to those in the totals or not. `from` says which of
/// the old values each new one was.
fn columns(covered: &[bool], old: Lines, new: Lines, from: &[Option<usize>]) -> Vec<bool> {
    let line = |at: u32| covered.get(at as usize).copied().unwrap_or(false);
    let count = old.details();
    let item = |at: u32, value: u32| line(old.items + at * old.group + value);
    let total = |value: u32| old.totals + value < old.end && line(old.totals + value);
    let has_titles = (0..old.items).any(line);
    // Without fields for the columns, the totals are all there is.
    let every: Vec<bool> = (0..old.group)
        .map(|value| match count {
            0 => total(value),
            _ => (0..count).all(|at| item(at, value)),
        })
        .collect();
    // A value that was not there before only gets a rule that was for several, or for all.
    let takes_new = old.group > 1 || has_titles;
    let new_item = takes_new && every.iter().all(|on| *on);
    let new_total = takes_new && (0..old.group).all(total);
    // The old number of a value, and whether all items had the rule there.
    let origin = |value: u32| {
        let was = from.get(value as usize).copied().flatten()?;
        Some((was as u32, *every.get(was)?))
    };
    let mut out = vec![has_titles; new.items as usize];
    for at in 0..new.details() {
        for value in 0..new.group {
            out.push(match origin(value) {
                Some((was, every)) => every || (at < count && item(at, was)),
                None => new_item,
            });
        }
    }
    for value in 0..new.end - new.totals {
        out.push(match origin(value) {
            Some((was, every)) => total(was) || (every && new.details() == 0),
            None => new_total,
        });
    }
    if out.contains(&true) {
        return out;
    }
    // Its items are gone, and the rule waits at the last one. Its values can be gone too.
    let start = match new.details() {
        0 => new.totals,
        count => new.items + (count - 1) * new.group,
    };
    for value in 0..new.group {
        let had = |(was, _)| (0..count).any(|at| item(at, was)) || total(was);
        if origin(value).is_some_and(had) {
            if let Some(on) = out.get_mut((start + value) as usize) {
                *on = true;
            }
        }
    }
    out
}

/// The areas of a rule after a report changed. There are none if all values that the rule is
/// for are gone. `None` if it cannot be told where they are. `from` says which of the old
/// values each new one was.
pub(super) fn follow(
    areas: &[MergedRange],
    (old, old_frame): (MergedRange, Frame),
    (new, new_frame): (MergedRange, Frame),
    from: &[Option<usize>],
) -> Option<Vec<MergedRange>> {
    let height = |r: MergedRange| r.end_row - r.start_row + 1;
    let width = |r: MergedRange| r.end_col - r.start_col + 1;
    let old_rows = Lines::of(height(old), old_frame.rows)?;
    let new_rows = Lines::of(height(new), new_frame.rows)?;
    let old_cols = Lines::of(width(old), old_frame.cols)?;
    let new_cols = Lines::of(width(new), new_frame.cols)?;
    if areas
        .len()
        .checked_mul((width(old) + width(new)) as usize)?
        > MAX_LINES
    {
        return None;
    }
    // The columns of a rule in the same rows belong together.
    let mut blocks: BTreeMap<(u32, u32), Vec<bool>> = BTreeMap::new();
    for area in areas {
        let rows = (area.start_row - old.start_row, area.end_row - old.start_row);
        let covered = blocks.entry(rows);
        let covered = covered.or_insert_with(|| vec![false; width(old) as usize]);
        let cols = area.start_col - old.start_col..=area.end_col - old.start_col;
        for col in cols {
            covered[col as usize] = true;
        }
    }
    let mut found = Vec::new();
    for (block, covered) in blocks {
        let (start, end) = rows(block, old_rows, new_rows);
        let columns = columns(&covered, old_cols, new_cols, from);
        let mut open = None;
        for (at, on) in columns.iter().chain([&false]).enumerate() {
            let col = new.start_col + at as u32;
            match (open, *on) {
                (None, true) => open = Some(col),
                (Some(first), false) => {
                    found.push(MergedRange {
                        start_row: new.start_row + start,
                        start_col: first,
                        end_row: new.start_row + end,
                        end_col: col - 1,
                    });
                    open = None;
                }
                _ => {}
            }
        }
    }
    Some(found)
}
