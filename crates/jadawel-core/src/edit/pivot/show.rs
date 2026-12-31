// SPDX-License-Identifier: MPL-2.0
//! The values of a report as shares, differences, running totals and ranks.
use super::summary::{Axis, Groups};
use crate::{
    pivot_show::{BaseItem, Key, PivotMeasure, PivotShow, ShowAs},
    CellError, CellValue as V,
};
use std::collections::HashMap;

/// How much a value counts beside the totals of its row and its column.
fn weight(own: &V, all: Option<&V>, (row, col): (Option<&V>, Option<&V>)) -> Found {
    divided(
        number(Some(own))? * number(all)?,
        number(row)? * number(col)?,
    )
}

/// The rows or the columns of a report, in their order. A total is before nothing: it comes
/// after its items and has a shorter key.
struct Lines<'a> {
    keys: &'a [Axis],
    places: HashMap<&'a [Key], usize>,
}

/// Which value another one is compared with.
enum Compared {
    /// The line is a total of the items that are compared.
    Nothing,
    /// It is the one that others are compared with.
    Itself,
    /// Nothing is before the first item, or after the last one.
    NoNeighbor,
    /// No line has that item.
    Unknown,
    /// There, if that line is in the report.
    With(Option<usize>),
}

type Found = Result<f64, CellError>;

fn number(value: Option<&V>) -> Found {
    match value {
        Some(V::Number(n)) => Ok(*n),
        Some(V::Error(error)) => Err(*error),
        _ => Ok(0.),
    }
}

fn result(found: Found) -> V {
    match found {
        Ok(n) if n.is_finite() => V::Number(n),
        Ok(_) => V::Error(CellError::Num),
        Err(error) => V::Error(error),
    }
}

fn divided(a: f64, b: f64) -> Found {
    if b == 0. {
        Err(CellError::Div0)
    } else {
        Ok(a / b)
    }
}

/// A part of a whole. One that is not there is nothing of it.
fn share(part: Option<&V>, whole: Option<&V>) -> Option<V> {
    whole?;
    let (part, whole) = (number(part), number(whole));
    Some(result(part.and_then(|part| divided(part, whole?))))
}

impl<'a> Lines<'a> {
    fn of(keys: &'a [Axis]) -> Self {
        let places = keys.iter().enumerate();
        Self {
            keys,
            places: places.map(|(at, key)| (key.as_slice(), at)).collect(),
        }
    }

    fn place(&self, key: &[Key]) -> Option<usize> {
        self.places.get(key).copied()
    }

    /// The line that a line is a part of. All of them together are their own.
    fn parent(&self, at: usize) -> Option<usize> {
        let key = &self.keys[at];
        self.place(&key[..key.len().saturating_sub(1)])
    }

    /// The items of the field at this level, for each line above it.
    fn items(&self, level: usize) -> HashMap<&'a [Key], Vec<&'a Key>> {
        let mut items: HashMap<&'a [Key], Vec<&'a Key>> = HashMap::new();
        for key in self.keys.iter().filter(|key| key.len() == level + 1) {
            items.entry(&key[..level]).or_default().push(&key[level]);
        }
        items
    }

    fn compared(&self, level: usize, item: &BaseItem) -> Vec<Compared> {
        let items = self.items(level);
        // The items can have any order, so this has the place of each.
        let mut places: HashMap<&[Key], usize> = HashMap::new();
        let mut counts: HashMap<&[Key], usize> = HashMap::new();
        for key in self.keys.iter().filter(|key| key.len() == level + 1) {
            let count = counts.entry(&key[..level]).or_default();
            places.insert(key, *count);
            *count += 1;
        }
        let named = match item {
            BaseItem::Named(name) => {
                let all = items.values().flatten();
                all.filter(|key| key.2 == *name).min().copied()
            }
            _ => None,
        };
        let one = |key: &'a Axis| {
            let Some(own) = key.get(level) else {
                return Compared::Nothing;
            };
            let base = match item {
                BaseItem::Named(_) => match named {
                    Some(named) => Some(named),
                    None => return Compared::Unknown,
                },
                BaseItem::Previous | BaseItem::Next => {
                    let near = items.get(&key[..level]).map_or(&[][..], Vec::as_slice);
                    let at = places.get(&key[..=level]).copied();
                    let at = at.and_then(|at| match item {
                        BaseItem::Previous => at.checked_sub(1),
                        _ => Some(at + 1),
                    });
                    at.and_then(|at| near.get(at)).copied()
                }
            };
            match base {
                None => Compared::NoNeighbor,
                Some(base) if base == own => Compared::Itself,
                Some(base) => {
                    let mut other = key.clone();
                    other[level] = base.clone();
                    Compared::With(self.place(&other))
                }
            }
        };
        self.keys.iter().map(one).collect()
    }

    /// Give lines one number that are the same without this level. Returns how many there are.
    fn without(&self, level: usize) -> (Vec<usize>, usize) {
        let mut known: HashMap<Vec<&Key>, usize> = HashMap::new();
        let mut numbers = Vec::with_capacity(self.keys.len());
        for key in self.keys {
            let rest = key.iter().enumerate().filter(|(at, _)| *at != level);
            // A total of the items is not one of them.
            let mut rest: Vec<&Key> = rest.map(|(_, key)| key).collect();
            if key.len() <= level {
                rest.clear();
            }
            let next = known.len();
            numbers.push(*known.entry(rest).or_insert(next));
        }
        (numbers, known.len())
    }
}

/// One of the values of a report, row by row. `None` stays blank.
pub(super) struct Values<'a> {
    rows: Lines<'a>,
    cols: Lines<'a>,
    row_fields: &'a [u32],
    col_fields: &'a [u32],
    plain: Vec<Option<V>>,
}

impl<'a> Values<'a> {
    /// `index` is that of the measure in the groups.
    pub fn of(
        groups: &Groups,
        (rows, row_fields): (&'a [Axis], &'a [u32]),
        (cols, col_fields): (&'a [Axis], &'a [u32]),
        index: usize,
        op: &str,
    ) -> Self {
        let (rows, cols) = (Lines::of(rows), Lines::of(cols));
        let mut plain = vec![None; rows.keys.len() * cols.keys.len()];
        for ((y, x), stats) in groups {
            if let (Some(y), Some(x)) = (rows.place(y), cols.place(x)) {
                plain[y * cols.keys.len() + x] = Some(stats[index].result(op));
            }
        }
        Self {
            rows,
            cols,
            row_fields,
            col_fields,
            plain,
        }
    }

    pub fn shown(self, measure: &PivotMeasure) -> Vec<Option<V>> {
        match &measure.show {
            None => self.plain,
            Some(show) if show.mode.needs_field() => self.beside(show),
            Some(show) => self.of_totals(show.mode),
        }
    }

    fn at(&self, row: Option<usize>, col: Option<usize>) -> Option<&V> {
        self.plain[row? * self.cols.keys.len() + col?].as_ref()
    }

    /// The ways that only need totals.
    fn of_totals(&self, mode: ShowAs) -> Vec<Option<V>> {
        let (last_row, last_col) = (self.rows.place(&[]), self.cols.place(&[]));
        let mut out = Vec::with_capacity(self.plain.len());
        for y in 0..self.rows.keys.len() {
            for x in 0..self.cols.keys.len() {
                let (row, col) = (Some(y), Some(x));
                let own = self.at(row, col);
                out.push(match mode {
                    ShowAs::PercentOfRow => share(own, self.at(row, last_col)),
                    ShowAs::PercentOfCol => share(own, self.at(last_row, col)),
                    ShowAs::PercentOfParentRow => share(own, self.at(self.rows.parent(y), col)),
                    ShowAs::PercentOfParentCol => share(own, self.at(row, self.cols.parent(x))),
                    ShowAs::Index => own.map(|own| {
                        let all = self.at(last_row, last_col);
                        let totals = (self.at(row, last_col), self.at(last_row, col));
                        result(weight(own, all, totals))
                    }),
                    _ => share(own, self.at(last_row, last_col)),
                });
            }
        }
        out
    }

    /// The ways that go along the items of one field.
    fn beside(&self, show: &PivotShow) -> Vec<Option<V>> {
        let level = |fields: &[u32]| fields.iter().position(|c| Some(*c) == show.field);
        let (is_row, level) = match (level(self.row_fields), level(self.col_fields)) {
            (Some(level), _) => (true, level),
            (None, Some(level)) => (false, level),
            // The field is not in the report.
            (None, None) => {
                let unknown = |own: &Option<V>| own.as_ref().map(|_| V::Error(CellError::Na));
                return self.plain.iter().map(unknown).collect();
            }
        };
        let width = self.cols.keys.len();
        let (lines, others) = match is_row {
            true => (&self.rows, width),
            false => (&self.cols, self.rows.keys.len()),
        };
        let place = |at: usize, other: usize| match is_row {
            true => at * width + other,
            false => other * width + at,
        };
        let mut out = vec![None; self.plain.len()];
        match show.mode {
            ShowAs::PercentOfParent => {
                for (at, key) in lines.keys.iter().enumerate() {
                    let Some(whole) = key.get(..=level).and_then(|key| lines.place(key)) else {
                        continue;
                    };
                    for other in 0..others {
                        let own = self.plain[place(at, other)].as_ref();
                        let whole = self.plain[place(whole, other)].as_ref();
                        out[place(at, other)] = share(own, whole);
                    }
                }
            }
            ShowAs::RunTotal | ShowAs::PercentOfRunningTotal => {
                let (groups, count) = lines.without(level);
                let mut totals: Vec<Found> = vec![Ok(0.); count * others];
                let mut running: Vec<Found> = vec![Ok(0.); self.plain.len()];
                let is_item = |at: &usize| lines.keys[*at].len() > level;
                for at in (0..lines.keys.len()).filter(is_item) {
                    for other in 0..others {
                        let total = &mut totals[groups[at] * others + other];
                        let own = number(self.plain[place(at, other)].as_ref());
                        *total = total.and_then(|total| own.map(|own| total + own));
                        running[place(at, other)] = *total;
                    }
                }
                for at in (0..lines.keys.len()).filter(is_item) {
                    for other in 0..others {
                        let own = running[place(at, other)];
                        out[place(at, other)] = Some(result(match show.mode {
                            ShowAs::RunTotal => own,
                            _ => totals[groups[at] * others + other]
                                .and_then(|all| own.and_then(|own| divided(own, all))),
                        }));
                    }
                }
            }
            ShowAs::RankAscending | ShowAs::RankDescending => {
                let (groups, count) = lines.without(level);
                let mut ranks: Vec<Vec<f64>> = vec![Vec::new(); count * others];
                let is_item = |at: &usize| lines.keys[*at].len() > level;
                for at in (0..lines.keys.len()).filter(is_item) {
                    for other in 0..others {
                        if let Some(V::Number(n)) = self.plain[place(at, other)] {
                            ranks[groups[at] * others + other].push(n);
                        }
                    }
                }
                for rank in &mut ranks {
                    rank.sort_by(f64::total_cmp);
                    // The same values have one rank, and the next one has the next number.
                    rank.dedup();
                }
                for at in (0..lines.keys.len()).filter(is_item) {
                    for other in 0..others {
                        let rank = &ranks[groups[at] * others + other];
                        let own = &self.plain[place(at, other)];
                        out[place(at, other)] = match own {
                            Some(V::Number(n)) => {
                                let before = rank.partition_point(|other| other < n);
                                let before = match show.mode {
                                    ShowAs::RankAscending => before,
                                    _ => rank.len().saturating_sub(before + 1),
                                };
                                Some(V::Number(before as f64 + 1.))
                            }
                            other => other.clone(),
                        };
                    }
                }
            }
            _ => {
                let item = show.item.as_ref().unwrap_or(&BaseItem::Previous);
                for (at, base) in lines.compared(level, item).into_iter().enumerate() {
                    for other in 0..others {
                        let own = self.plain[place(at, other)].as_ref();
                        out[place(at, other)] = match base {
                            Compared::Itself if show.mode == ShowAs::Percent => {
                                against(show.mode, own, own)
                            }
                            Compared::Nothing | Compared::NoNeighbor | Compared::Itself => None,
                            Compared::Unknown => own.map(|_| V::Error(CellError::Na)),
                            Compared::With(base) => {
                                let base =
                                    base.and_then(|at| self.plain[place(at, other)].as_ref());
                                against(show.mode, own, base)
                            }
                        };
                    }
                }
            }
        }
        out
    }
}

/// A value compared with that of another item.
fn against(mode: ShowAs, own: Option<&V>, base: Option<&V>) -> Option<V> {
    if own.is_none() && base.is_none() {
        return None;
    }
    if base.is_none() && mode != ShowAs::Difference {
        return Some(V::Error(CellError::Null));
    }
    let compare = |own: f64, base: f64| match mode {
        ShowAs::Difference => Ok(own - base),
        ShowAs::PercentDiff => divided(own - base, base),
        _ => divided(own, base),
    };
    let base = number(base);
    Some(result(number(own).and_then(|own| compare(own, base?))))
}
