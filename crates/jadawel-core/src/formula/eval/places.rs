// SPDX-License-Identifier: MPL-2.0
//! Rectangles on a sheet, kept so that it takes a few looks to find those in the way of another
//! one, however many there are.
use crate::model::{MergedRange, MAX_EXCEL_ROWS};
use std::collections::BTreeMap;
use std::iter::successors;

/// The rows are halved again and again, down to single ones: 1 stands for all of them, and the
/// halves of `n` are `2 * n` and `2 * n + 1`. The last ones start here.
const SINGLE: u32 = MAX_EXCEL_ROWS.next_power_of_two();
/// So many are looked at one by one, and so often, before they are put in order.
const FEW: usize = 32;

/// From a row or a part of the rows and a first column to the last column. Those of one row or
/// part have no column in common.
type Spans<T> = BTreeMap<(u32, u32), (u32, T)>;

#[cfg(test)]
thread_local! {
    /// How often a test looked at a rectangle, a row or a cell.
    pub(super) static LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count this in a test.
pub(super) fn looks(count: usize) {
    #[cfg(test)]
    LOOKS.with(|looks| looks.set(looks.get() + count));
    #[cfg(not(test))]
    let _ = count;
}

pub(super) fn intersect(a: MergedRange, b: MergedRange) -> bool {
    a.start_row <= b.end_row
        && a.end_row >= b.start_row
        && a.start_col <= b.end_col
        && a.end_col >= b.start_col
}

/// The fewest parts of the rows that have all rows of a range, and no others.
fn parts(range: MergedRange) -> Vec<u32> {
    let mut parts = Vec::new();
    let (mut from, mut to) = (range.start_row + SINGLE, range.end_row + SINGLE + 1);
    while from < to {
        if from % 2 == 1 {
            parts.push(from);
            from += 1;
        }
        if to % 2 == 1 {
            to -= 1;
            parts.push(to);
        }
        from /= 2;
        to /= 2;
    }
    parts
}

fn join<T: Copy>(spans: &mut Spans<T>, key: u32, range: MergedRange, what: T) {
    let (mut from, mut to) = (range.start_col, range.end_col);
    loop {
        let last = spans.range((key, 0)..=(key, to)).next_back();
        let last = last.map(|(&(_, start), &(end, _))| (start, end));
        let Some((start, end)) = last.filter(|&(_, end)| end >= from) else {
            break;
        };
        spans.remove(&(key, start));
        from = from.min(start);
        to = to.max(end);
    }
    spans.insert((key, from), (to, what));
}

fn in_columns<T: Copy + 'static>(
    spans: &Spans<T>,
    key: u32,
    range: MergedRange,
) -> impl Iterator<Item = T> + '_ {
    looks(1);
    let spans = spans.range((key, 0)..=(key, range.end_col)).rev();
    let spans = spans.take_while(move |(_, &(end, _))| end >= range.start_col);
    spans.map(|(_, &(_, what))| what)
}

/// Rectangles with something to tell about each. Those with a cell in common become one, so it
/// only says what each of them is if there are none.
#[derive(Default)]
pub(super) struct Places<T> {
    /// By the parts of the rows that they have.
    over: Spans<T>,
    /// By their first row.
    starts: Spans<T>,
}

impl<T: Copy + 'static> Places<T> {
    pub(super) fn add(&mut self, range: MergedRange, what: T) {
        for part in parts(range) {
            join(&mut self.over, part, range, what);
        }
        join(&mut self.starts, range.start_row, range, what);
    }

    /// Take one away again that has no cell in common with others.
    pub(super) fn remove(&mut self, range: MergedRange) {
        for part in parts(range) {
            self.over.remove(&(part, range.start_col));
        }
        self.starts.remove(&(range.start_row, range.start_col));
    }

    /// All with a cell in this range. They have its first row, or start below it.
    pub(super) fn touching(&self, range: MergedRange) -> impl Iterator<Item = T> + '_ {
        let first = successors(Some(range.start_row + SINGLE), |part| {
            (*part > 1).then_some(part / 2)
        });
        let after = move |row: u32| {
            let (&(row, _), _) = self.starts.range((row + 1, 0)..).next()?;
            (row <= range.end_row).then_some(row)
        };
        let below = successors(after(range.start_row), move |&row| after(row));
        let first = first.flat_map(move |part| in_columns(&self.over, part, range));
        first.chain(below.flat_map(move |row| in_columns(&self.starts, row, range)))
    }
}

/// Rectangles that stay where they are, and may have cells in common.
pub(super) struct Walls {
    all: Vec<MergedRange>,
    asked: usize,
    places: Option<Places<()>>,
}

impl Walls {
    /// A damaged file can have some without cells, or past the last row.
    pub(super) fn new(mut all: Vec<MergedRange>) -> Self {
        all.retain_mut(|range| {
            range.end_row = range.end_row.min(MAX_EXCEL_ROWS - 1);
            range.start_row <= range.end_row && range.start_col <= range.end_col
        });
        Self {
            all,
            asked: 0,
            places: None,
        }
    }

    /// Whether one of them has a cell of this range.
    pub(super) fn touch(&mut self, range: MergedRange) -> bool {
        if self.places.is_none() {
            if self.all.len() <= FEW || self.asked < FEW {
                self.asked += 1;
                looks(self.all.len());
                return self.all.iter().any(|&wall| intersect(wall, range));
            }
            let mut places = Places::default();
            for &wall in &self.all {
                places.add(wall, ());
            }
            self.places = Some(places);
        }
        let places = self.places.as_ref();
        places.is_some_and(|places| places.touching(range).next().is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same rectangles each time, in no order that shows. Some of them are long.
    fn mixed(seed: &mut u32) -> MergedRange {
        let mut next = |most: u32| {
            *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (*seed >> 8) % most
        };
        let base = [0, 500, MAX_EXCEL_ROWS - 80][next(3) as usize];
        let (row, col) = (base + next(60), next(40));
        let rows = if next(9) == 0 { 2_000 } else { next(6) };
        MergedRange {
            start_row: row,
            start_col: col,
            end_row: (row + rows).min(MAX_EXCEL_ROWS - 1),
            end_col: col + next(5),
        }
    }

    #[test]
    fn they_are_found_as_if_each_was_looked_at() {
        let mut seed = 7;
        for count in [0, 1, 33, 60, 200] {
            let all: Vec<MergedRange> = (0..count).map(|_| mixed(&mut seed)).collect();
            let mut walls = Walls::new(all.clone());
            let mut found = 0;
            for _ in 0..600 {
                let range = mixed(&mut seed);
                let is_hit = all.iter().any(|&wall| intersect(wall, range));
                assert_eq!(walls.touch(range), is_hit, "{count}: {range:?}");
                found += usize::from(is_hit);
            }
            assert_eq!(walls.places.is_some(), count > FEW);
            assert_eq!(found > 0, count > 0);
        }
    }

    #[test]
    fn each_one_is_told_from_the_others_and_can_go_again() {
        let (mut seed, mut places) = (5, Places::default());
        let mut all: Vec<(MergedRange, usize)> = Vec::new();
        for round in 0..3_000_usize {
            let range = mixed(&mut seed);
            let hits = all.iter().filter(|&&(one, _)| intersect(one, range));
            let mut hits: Vec<usize> = hits.map(|&(_, what)| what).collect();
            let mut found: Vec<usize> = places.touching(range).collect();
            hits.sort_unstable();
            found.sort_unstable();
            assert_eq!(found, hits, "{range:?}");
            if hits.is_empty() {
                places.add(range, round);
                all.push((range, round));
            } else if round % 2 == 0 {
                let (gone, _) = all.swap_remove(round % all.len());
                places.remove(gone);
            }
        }
        assert!(all.len() > 10);
        for (range, _) in all {
            places.remove(range);
        }
        assert!(places.over.is_empty() && places.starts.is_empty());
    }

    #[test]
    fn damaged_ones_are_in_nobodys_way() {
        let range = |start_row, start_col, end_row, end_col| MergedRange {
            start_row,
            start_col,
            end_row,
            end_col,
        };
        let damaged = [
            range(5, 0, 2, 9),
            range(0, 9, 9, 2),
            range(MAX_EXCEL_ROWS, 0, u32::MAX, 9),
        ];
        let mut walls = Walls::new(damaged.repeat(FEW));
        assert!(walls.all.is_empty());
        assert!(!walls.touch(range(0, 0, MAX_EXCEL_ROWS - 1, 9)));
        let mut walls = Walls::new(vec![range(7, 3, u32::MAX, 3); FEW + 1]);
        for _ in 0..2 * FEW {
            assert!(walls.touch(range(MAX_EXCEL_ROWS - 1, 0, MAX_EXCEL_ROWS - 1, 3)));
            assert!(!walls.touch(range(0, 0, 6, 9)) && !walls.touch(range(7, 4, 9, 9)));
        }
    }
}
