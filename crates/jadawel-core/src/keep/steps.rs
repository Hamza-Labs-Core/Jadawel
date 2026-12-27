// SPDX-License-Identifier: MPL-2.0
//! Where cells went since the file was opened, and what that means for references which
//! the model does not hold.
//!
//! A rule applies to many cells, and its formula is written for the first of them. After a
//! change the same formula may not be right for all of them any more. So a new rule is
//! tried for the cells at every edge where something changes. If it is wrong for one of
//! them, there is no answer, and the caller leaves the rule out and names it.
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Arc;

use super::carry::Carried;
use crate::edit::{
    holds, map_references, ranges_intersect, replace_sheet_refs_in_formula, same_name,
    shift_formula_relative, Move, Moved,
};
use crate::model::{MergedRange, Sheet, Workbook, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};

/// The most cells that a rule is tried for.
const MOST_SAMPLES: usize = 4096;
/// The most rules that one is split into.
const MOST_PARTS: usize = 64;

/// One change of the places of cells or the names of sheets.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    /// Rows or columns were inserted, or deleted if `delta` is negative.
    Shift {
        sheet: String,
        at: u32,
        delta: i64,
        rows: bool,
    },
    Cells {
        sheet: String,
        area: MergedRange,
        rows: bool,
        delete: bool,
    },
    ClearNotes {
        sheet: String,
        areas: Vec<MergedRange>,
    },
    Move {
        from: String,
        to: String,
        source: MergedRange,
        target: MergedRange,
        /// See [`Move::makes_room`].
        makes_room: bool,
    },
    /// The new places of the rows from `first` on.
    Sort {
        sheet: String,
        first: u32,
        order: Vec<u32>,
        bounds: Option<(MergedRange, bool)>,
    },
    Rename {
        old: String,
        new: String,
    },
    Defined {
        owners: BTreeSet<String>,
        old: String,
        new: String,
        callable: bool,
    },
    Delete(String),
}

/// Where a cell went.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Place {
    Here(u32, u32),
    /// The cell is gone, or another one took its place.
    Gone,
    OtherSheet,
}

/// Cells and formulas that belong together, as in a rule.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Rule {
    pub areas: Vec<MergedRange>,
    pub formulas: Vec<String>,
}

/// What becomes of something that belongs to cells.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Fate<T> {
    Stays(T),
    /// All its cells are gone, and it goes with them.
    Gone,
    /// There is no right answer.
    Lost,
}

fn cell(row: u32, col: u32) -> MergedRange {
    MergedRange {
        start_row: row,
        start_col: col,
        end_row: row,
        end_col: col,
    }
}

/// The part of `lo..=hi` that is left, and where.
fn shift_span(lo: u32, hi: u32, at: u32, delta: i64, limit: u32) -> Option<(u32, u32)> {
    let count = u32::try_from(delta.unsigned_abs()).ok()?;
    if delta >= 0 {
        let to = |i: u32| if i >= at { i.saturating_add(count) } else { i };
        return (to(lo) < limit).then(|| (to(lo), to(hi).min(limit - 1)));
    }
    let end = at.saturating_add(count);
    let lo = match lo {
        lo if lo < at => lo,
        lo if lo >= end => lo - count,
        _ => at,
    };
    let hi = match hi {
        hi if hi >= end => hi - count,
        hi if hi >= at => at.checked_sub(1)?,
        hi => hi,
    };
    (lo <= hi).then_some((lo, hi))
}

/// A break belongs to the row or column that starts the next page.
pub(crate) fn shift_break(index: u32, at: u32, delta: i64, rows: bool) -> Option<u32> {
    let limit = if rows { MAX_EXCEL_ROWS } else { MAX_EXCEL_COLS };
    let (new, _) = shift_span(index, index, at, delta, limit)?;
    (new > 0).then_some(new)
}

pub(crate) fn shift_range(r: MergedRange, at: u32, delta: i64, rows: bool) -> Option<MergedRange> {
    let mut new = r;
    if rows {
        if r.start_row > 0 || r.end_row < MAX_EXCEL_ROWS - 1 {
            (new.start_row, new.end_row) =
                shift_span(r.start_row, r.end_row, at, delta, MAX_EXCEL_ROWS)?;
        }
    } else if r.start_col > 0 || r.end_col < MAX_EXCEL_COLS - 1 {
        (new.start_col, new.end_col) =
            shift_span(r.start_col, r.end_col, at, delta, MAX_EXCEL_COLS)?;
    }
    Some(new)
}

/// What is left of `r` without `hole`.
pub(super) fn without(r: MergedRange, hole: MergedRange) -> Vec<MergedRange> {
    if !ranges_intersect(r, hole) {
        return vec![r];
    }
    let mut left = Vec::new();
    if r.start_row < hole.start_row {
        left.push(MergedRange {
            end_row: hole.start_row - 1,
            ..r
        });
    }
    let middle = MergedRange {
        start_row: r.start_row.max(hole.start_row),
        end_row: r.end_row.min(hole.end_row),
        ..r
    };
    if r.start_col < hole.start_col {
        left.push(MergedRange {
            end_col: hole.start_col - 1,
            ..middle
        });
    }
    if r.end_col > hole.end_col {
        left.push(MergedRange {
            start_col: hole.end_col + 1,
            ..middle
        });
    }
    if r.end_row > hole.end_row {
        left.push(MergedRange {
            start_row: hole.end_row + 1,
            ..r
        });
    }
    left
}

fn common(a: MergedRange, b: MergedRange) -> Option<MergedRange> {
    ranges_intersect(a, b).then(|| MergedRange {
        start_row: a.start_row.max(b.start_row),
        start_col: a.start_col.max(b.start_col),
        end_row: a.end_row.min(b.end_row),
        end_col: a.end_col.min(b.end_col),
    })
}

/// Whether a reference such as `Jan:Mar!A1` is in the formula. Nothing here follows those.
pub(super) fn spans_sheets(formula: &str) -> bool {
    formula.match_indices('!').any(|(at, _)| {
        let before = &formula[..at];
        if let Some(name) = before.strip_suffix('\'') {
            let start = name.rfind('\'').unwrap_or(0);
            return name[start..].contains(':') || name[..start].ends_with(':');
        }
        let name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
        before.trim_end_matches(name).ends_with(':')
    })
}

fn broken(formula: &str) -> usize {
    formula.matches("#REF!").count()
}

pub(super) fn is_relative(formula: &str) -> bool {
    !shift_formula_relative(formula, 1, 1).eq_ignore_ascii_case(formula)
}

/// The first cell of the smallest range around all areas, if an area starts there. The
/// formulas of a rule are written for it. Otherwise programs do not agree on the cell.
pub(crate) fn anchor(areas: &[MergedRange]) -> Option<(u32, u32)> {
    let row = areas.iter().map(|a| a.start_row).min()?;
    let col = areas.iter().map(|a| a.start_col).min()?;
    let first = areas.first()?;
    (first.start_row == row && first.start_col == col).then_some((row, col))
}

pub(crate) fn relative(formula: &str, from: (u32, u32), to: (u32, u32)) -> String {
    let distance = |a: u32, b: u32| i64::from(b) - i64::from(a);
    shift_formula_relative(formula, distance(from.0, to.0), distance(from.1, to.1))
}

// A formula follows only when its full width (or height) belongs to the band.
fn cell_band(area: MergedRange, rows: bool, delete: bool) -> (MergedRange, u32, i64) {
    let (band, at, last) = if rows {
        (
            MergedRange {
                start_row: 0,
                end_row: MAX_EXCEL_ROWS - 1,
                ..area
            },
            area.start_row,
            area.end_row,
        )
    } else {
        (
            MergedRange {
                start_col: 0,
                end_col: MAX_EXCEL_COLS - 1,
                ..area
            },
            area.start_col,
            area.end_col,
        )
    };
    let count = i64::from(last - at + 1);
    (band, at, if delete { -count } else { count })
}

impl Step {
    /// Whether cells of this sheet change their places.
    fn moves(&self, sheet: &str) -> bool {
        match self {
            Self::Cells { sheet: name, .. }
            | Self::Shift { sheet: name, .. }
            | Self::Sort { sheet: name, .. } => same_name(name, sheet),
            Self::Move { from, to, .. } => same_name(from, sheet) || same_name(to, sheet),
            Self::ClearNotes { .. }
            | Self::Defined { .. }
            | Self::Rename { .. }
            | Self::Delete(_) => false,
        }
    }

    /// The name of a sheet after this. `None` if the sheet is gone.
    fn name(&self, sheet: &str) -> Option<String> {
        match self {
            Self::Rename { old, new } if same_name(old, sheet) => Some(new.clone()),
            Self::Delete(name) if same_name(name, sheet) => None,
            _ => Some(sheet.to_owned()),
        }
    }

    /// Where a reference to cells of a sheet points now.
    pub(crate) fn reference(&self, sheet: &str, range: MergedRange) -> Moved {
        match self {
            Self::Cells {
                sheet: name,
                area,
                rows,
                delete,
            } if same_name(name, sheet) => {
                let (band, at, delta) = cell_band(*area, *rows, *delete);
                if holds(band, range) {
                    shift_range(range, at, delta, *rows).map_or(Moved::Lost, Moved::Stays)
                } else {
                    Moved::Stays(range)
                }
            }
            Self::Shift {
                sheet: name,
                at,
                delta,
                rows,
            } if same_name(name, sheet) => {
                shift_range(range, *at, *delta, *rows).map_or(Moved::Lost, Moved::Stays)
            }
            Self::Move {
                from,
                to,
                source,
                target,
                makes_room,
            } => Move {
                from,
                to,
                source: *source,
                target: *target,
                makes_room: *makes_room,
            }
            .range(sheet, range),
            _ => Moved::Stays(range),
        }
    }

    /// The formula after this, or `None` if it needs cells that are gone.
    fn formula(&self, formula: &str, home: &str) -> Option<String> {
        if formula.contains('!')
            && spans_sheets(formula)
            && !matches!(
                self,
                Self::Sort { .. } | Self::ClearNotes { .. } | Self::Defined { .. }
            )
        {
            return None;
        }
        let new = match self {
            Self::Defined {
                owners,
                old,
                new,
                callable,
            } => crate::edit::names::rename(formula, home, owners, old, new, *callable),
            Self::Rename { old, new } => replace_sheet_refs_in_formula(formula, old, Some(new)),
            Self::Delete(name) => {
                // Also `Sheet!Name`, which has no cells in it.
                if replace_sheet_refs_in_formula(formula, name, Some("\u{1}")) != formula {
                    return None;
                }
                formula.to_owned()
            }
            Self::ClearNotes { .. } | Self::Sort { .. } => formula.to_owned(),
            Self::Cells { sheet: to, .. }
            | Self::Shift { sheet: to, .. }
            | Self::Move { to, .. } => {
                map_references(formula, [home, home], to, &|sheet, range| {
                    self.reference(sheet, range)
                })
            }
        };
        (broken(&new) <= broken(formula)).then_some(new)
    }

    fn cell(&self, home: &str, row: u32, col: u32) -> Place {
        match self {
            Self::Cells { .. } => match self.reference(home, cell(row, col)) {
                Moved::Stays(r) => Place::Here(r.start_row, r.start_col),
                _ => Place::Gone,
            },
            Self::Shift {
                sheet,
                at,
                delta,
                rows,
            } if same_name(sheet, home) => match shift_range(cell(row, col), *at, *delta, *rows) {
                Some(r) => Place::Here(r.start_row, r.start_col),
                None => Place::Gone,
            },
            Self::Move {
                from,
                to,
                source,
                target,
                ..
            } => {
                if same_name(from, home) && source.contains(row, col) {
                    if !same_name(to, home) {
                        return Place::OtherSheet;
                    }
                    let row = row - source.start_row + target.start_row;
                    let col = col - source.start_col + target.start_col;
                    return Place::Here(row, col);
                }
                match same_name(to, home) && target.contains(row, col) {
                    true => Place::Gone,
                    false => Place::Here(row, col),
                }
            }
            Self::Sort {
                sheet,
                first,
                order,
                bounds,
            } if same_name(sheet, home) => {
                if bounds.is_some_and(|(b, _)| !b.contains(row, col)) {
                    return Place::Here(row, col);
                }
                let horizontal = matches!(bounds, Some((_, true)));
                let to = (if horizontal { col } else { row })
                    .checked_sub(*first)
                    .and_then(|i| order.get(i as usize).copied());
                if horizontal {
                    Place::Here(row, to.unwrap_or(col))
                } else {
                    Place::Here(to.unwrap_or(row), col)
                }
            }
            _ => Place::Here(row, col),
        }
    }

    /// Where the areas of a rule are after this.
    fn areas(&self, home: &str, areas: &[MergedRange]) -> Fate<Vec<MergedRange>> {
        if !self.moves(home) {
            return Fate::Stays(areas.to_vec());
        }
        let mut new: Vec<MergedRange> = match self {
            Self::Cells {
                area, rows, delete, ..
            } => {
                let (band, at, delta) = cell_band(*area, *rows, *delete);
                areas
                    .iter()
                    .flat_map(|&r| {
                        let mut left = without(r, band);
                        left.extend(
                            common(r, band).and_then(|part| shift_range(part, at, delta, *rows)),
                        );
                        left
                    })
                    .collect()
            }
            Self::Shift {
                at, delta, rows, ..
            } => areas
                .iter()
                .filter_map(|r| shift_range(*r, *at, *delta, *rows))
                .collect(),
            Self::Move {
                from,
                to,
                source,
                target,
                makes_room,
            } => {
                let leaves = same_name(from, home);
                let arrives = same_name(to, home);
                if leaves && !arrives && areas.iter().any(|r| ranges_intersect(*r, *source)) {
                    return Fate::Lost;
                }
                let step = Move {
                    from,
                    to,
                    source: *source,
                    target: *target,
                    makes_room: *makes_room,
                };
                // Those that lie in its columns grow with the new row, others are split.
                let (whole, areas): (Vec<_>, Vec<_>) = areas.iter().partition(|r| {
                    *makes_room && r.start_col >= source.start_col && r.end_col <= source.end_col
                });
                let mut left = areas.clone();
                if leaves {
                    left = left.iter().flat_map(|r| without(*r, *source)).collect();
                }
                if arrives {
                    left = left.iter().flat_map(|r| without(*r, *target)).collect();
                }
                if leaves && arrives {
                    let along = areas.iter().filter_map(|r| common(*r, *source));
                    left.extend(along.map(|r| step.shifted(r)));
                }
                left.extend(whole.into_iter().filter_map(|r| step.room_in(r)));
                left
            }
            Self::Sort {
                bounds: Some((b, h)),
                first,
                order,
                ..
            } => {
                let mut result = Vec::new();
                for &area in areas {
                    let (lo, hi) = if *h {
                        (area.start_col, area.end_col)
                    } else {
                        (area.start_row, area.end_row)
                    };
                    let last = *first + order.len() as u32 - 1;
                    if !ranges_intersect(area, *b) || (lo <= *first && hi >= last) {
                        result.push(area);
                        continue;
                    }
                    if lo == hi
                        && b.contains(area.start_row, area.start_col)
                        && b.contains(area.end_row, area.end_col)
                    {
                        let mut a = area;
                        let to = order[(lo - *first) as usize];
                        if *h {
                            a.start_col = to;
                            a.end_col = to;
                        } else {
                            a.start_row = to;
                            a.end_row = to;
                        }
                        result.push(a);
                    } else {
                        result.extend(super::rules::all_without(&[area], &[*b]));
                        let mut lines = order
                            [(lo.max(*first) - *first) as usize..=(hi.min(last) - *first) as usize]
                            .to_vec();
                        lines.sort_unstable();
                        let mut start = 0;
                        while start < lines.len() {
                            let mut end = start;
                            while end + 1 < lines.len() && lines[end + 1] == lines[end] + 1 {
                                end += 1;
                            }
                            let mut a = MergedRange::clamped(
                                area.start_row.max(b.start_row),
                                area.start_col.max(b.start_col),
                                area.end_row.min(b.end_row),
                                area.end_col.min(b.end_col),
                            );
                            if *h {
                                a.start_col = lines[start];
                                a.end_col = lines[end];
                            } else {
                                a.start_row = lines[start];
                                a.end_row = lines[end];
                            }
                            result.push(a);
                            start = end + 1;
                        }
                    }
                }
                result
            }
            Self::Sort { first, order, .. } => {
                let sorted = MergedRange {
                    start_row: *first,
                    start_col: 0,
                    end_row: *first + (order.len() as u32).saturating_sub(1),
                    end_col: MAX_EXCEL_COLS - 1,
                };
                // A rule for all of the rows is still one for all of them.
                let partly = |r: &MergedRange| {
                    ranges_intersect(*r, sorted)
                        && !(r.start_row <= sorted.start_row && r.end_row >= sorted.end_row)
                };
                if areas.iter().any(partly) {
                    return Fate::Lost;
                }
                areas.to_vec()
            }
            Self::ClearNotes { .. }
            | Self::Defined { .. }
            | Self::Rename { .. }
            | Self::Delete(_) => areas.to_vec(),
        };
        if new.is_empty() {
            return Fate::Gone;
        }
        if new != areas && anchor(&new).is_none() {
            new.sort_by_key(|r| (r.start_row, r.start_col));
        }
        Fate::Stays(new)
    }

    /// The first rows and columns behind each edge where something changes.
    fn edges(&self) -> (Vec<u32>, Vec<u32>) {
        match self {
            Self::Shift {
                at, delta, rows, ..
            } => {
                let count = u32::try_from(delta.unsigned_abs()).unwrap_or(u32::MAX);
                let edges = vec![*at, at.saturating_add(count)];
                match rows {
                    true => (edges, Vec::new()),
                    false => (Vec::new(), edges),
                }
            }
            Self::Cells { area, .. } => (
                vec![area.start_row, area.end_row + 1],
                vec![area.start_col, area.end_col + 1],
            ),
            Self::Move { source, target, .. } => (
                [source, target]
                    .iter()
                    .flat_map(|r| [r.start_row, r.end_row + 1])
                    .collect(),
                [source, target]
                    .iter()
                    .flat_map(|r| [r.start_col, r.end_col + 1])
                    .collect(),
            ),
            _ => (Vec::new(), Vec::new()),
        }
    }

    /// This step and the next one in one, if they insert or delete at the same place.
    pub(crate) fn merged(&self, next: &Self) -> Option<Self> {
        let (
            Self::Shift {
                sheet,
                at,
                delta,
                rows,
            },
            Self::Shift {
                sheet: next_sheet,
                at: next_at,
                delta: next_delta,
                rows: next_rows,
            },
        ) = (self, next)
        else {
            return None;
        };
        let (a, b) = (i64::from(*at), i64::from(*next_at));
        let together = match (*delta > 0, *next_delta > 0) {
            // In what was just inserted, or right before or behind it.
            (true, true) => (a..=a + delta).contains(&b),
            // Up to what was just deleted, from both sides.
            (false, false) => b <= a && a <= b - next_delta,
            _ => false,
        };
        (together && sheet == next_sheet && rows == next_rows).then(|| Self::Shift {
            sheet: sheet.clone(),
            at: *at.min(next_at),
            delta: delta + next_delta,
            rows: *rows,
        })
    }

    fn rule(&self, home: &str, rule: Rule) -> Fate<Rule> {
        let areas = match self.areas(home, &rule.areas) {
            Fate::Stays(areas) => areas,
            Fate::Gone => return Fate::Gone,
            Fate::Lost => return Fate::Lost,
        };
        if matches!(self, Self::Sort { .. }) {
            let mut rule = rule;
            if let (Some((r, c)), Some((nr, nc))) = (anchor(&rule.areas), anchor(&areas)) {
                for f in &mut rule.formulas {
                    *f = relative(f, (r, c), (nr, nc));
                }
            }
            rule.areas = areas;
            return Fate::Stays(rule);
        }
        let mut formulas = Vec::new();
        for formula in &rule.formulas {
            let new = match is_relative(formula) {
                false => self.formula(formula, home),
                true => self.relative_formula(home, formula, &rule.areas, &areas),
            };
            match new {
                Some(new) => formulas.push(new),
                None => return Fate::Lost,
            }
        }
        Fate::Stays(Rule { areas, formulas })
    }

    /// The formula for the first cell of `areas` that means the same for every cell as
    /// `formula` did for those of `old`.
    fn relative_formula(
        &self,
        home: &str,
        formula: &str,
        old: &[MergedRange],
        areas: &[MergedRange],
    ) -> Option<String> {
        let used = sheets_in(formula, home);
        if !self.moves(home) && !used.iter().any(|sheet| self.moves(sheet)) {
            // At most the name of a sheet changes.
            return self.formula(formula, home);
        }
        let from = anchor(old)?;
        let to = anchor(areas)?;
        let offsets = offsets_in(formula, home, from);
        let (rows, cols) = self.edges();
        let samples = |lo: u32, hi: u32, edges: &[u32], offsets: &mut dyn Iterator<Item = i64>| {
            let mut list = BTreeSet::from([lo, hi]);
            for offset in offsets {
                for edge in edges {
                    let edge = i64::from(*edge) - offset;
                    let near = [edge - 1, edge].into_iter();
                    let near = near.filter(|i| (i64::from(lo)..=i64::from(hi)).contains(i));
                    list.extend(near.map(|i| i as u32));
                }
            }
            list
        };
        let mut new: Option<String> = None;
        let mut tried = 0;
        for area in old {
            let rows = samples(
                area.start_row,
                area.end_row,
                &rows,
                &mut offsets.iter().map(|o| o.0),
            );
            let cols = samples(
                area.start_col,
                area.end_col,
                &cols,
                &mut offsets.iter().map(|o| o.1),
            );
            tried += rows.len() * cols.len();
            if tried > MOST_SAMPLES {
                return None;
            }
            for &row in &rows {
                for &col in &cols {
                    let place = match self.cell(home, row, col) {
                        Place::Here(row, col) => (row, col),
                        _ => continue,
                    };
                    let here = self.formula(&relative(formula, from, (row, col)), home)?;
                    let new = new.get_or_insert_with(|| relative(&here, place, to));
                    if !relative(new, to, place).eq_ignore_ascii_case(&here) {
                        return None;
                    }
                }
            }
        }
        new.filter(|new| broken(new) <= broken(formula))
    }

    /// The rules that together mean what `rule` did, if one is not enough because a row of
    /// new cells pushed only some of the cells down that it compares. The new cells get the
    /// rule as it was written.
    fn split(&self, home: &str, rule: &Rule) -> Option<Vec<Rule>> {
        let (from, source, extend) = match self {
            Self::Move {
                from,
                source,
                makes_room: true,
                ..
            } => (from, source, true),
            Self::Cells { sheet, area, .. } => (sheet, area, false),
            _ => return None,
        };
        let first = anchor(&rule.areas)?;
        let mut offsets = vec![(0, 0)];
        for formula in rule.formulas.iter().filter(|f| is_relative(f)) {
            offsets.extend(offsets_in(formula, home, first));
        }
        let (rows, cols) = self.edges();
        let rows = |r: &MergedRange| {
            let offsets = offsets.iter().map(|o| o.0);
            spans(r.start_row, r.end_row, &rows, offsets)
        };
        let cols = |r: &MergedRange| {
            let offsets = offsets.iter().map(|o| o.1);
            spans(r.start_col, r.end_col, &cols, offsets)
        };
        let written = |area: MergedRange| {
            let to = (area.start_row, area.start_col);
            let formulas = rule.formulas.iter().map(|f| relative(f, first, to));
            Rule {
                areas: vec![area],
                formulas: formulas.collect(),
            }
        };
        let at = |area| self.rule(home, written(area));
        let mut parts = Vec::new();
        for area in &rule.areas {
            for (start_col, end_col) in cols(area) {
                let grows = extend
                    && same_name(from, home)
                    && start_col >= source.start_col
                    && end_col <= source.end_col
                    && area.end_row >= source.start_row;
                // As many rows in one rule as possible.
                let mut open: Option<(u32, Fate<Rule>)> = None;
                let start = parts.len();
                let mut above = None;
                for (start_row, end_row) in rows(area) {
                    let part = |start_row| MergedRange {
                        start_row,
                        start_col,
                        end_row,
                        end_col,
                    };
                    let joined = open
                        .as_ref()
                        .map(|(start, _)| (*start, at(part(*start))))
                        .filter(|(_, fate)| matches!(fate, Fate::Stays(_)));
                    if let Some(joined) = joined {
                        open = Some(joined);
                        continue;
                    }
                    parts.extend(open.take().map(|(_, fate)| fate));
                    if grows && start_row == source.start_row {
                        above = parts.len().checked_sub(1).filter(|i| *i >= start);
                    }
                    open = Some((start_row, at(part(start_row))));
                }
                parts.extend(open.map(|(_, fate)| fate));
                if let Some(above) = above {
                    let as_written = |part: &Fate<Rule>| {
                        matches!(part, Fate::Stays(rule)
                            if rule.areas.first().is_some_and(|a| written(*a).formulas == rule.formulas))
                    };
                    if !as_written(&parts[above]) && parts[start..].iter().any(as_written) {
                        let new = MergedRange {
                            start_row: source.start_row,
                            start_col,
                            end_row: source.start_row,
                            end_col,
                        };
                        parts.insert(above + 1, Fate::Stays(written(new)));
                    } else if let Fate::Stays(rule) = &mut parts[above] {
                        rule.areas.iter_mut().for_each(|area| area.end_row += 1);
                    }
                }
                if parts.len() > MOST_PARTS {
                    return None;
                }
            }
        }
        let mut left = Vec::new();
        for part in parts {
            match part {
                Fate::Stays(rule) => left.push(rule),
                Fate::Gone => {}
                Fate::Lost => return None,
            }
        }
        Some(left)
    }

    /// The row or column in front of which a page starts.
    fn page_break(&self, home: &str, index: u32, is_row: bool) -> Option<u32> {
        match self {
            Self::Shift {
                sheet,
                at,
                delta,
                rows,
            } if same_name(sheet, home) && *rows == is_row => {
                shift_break(index, *at, *delta, is_row)
            }
            _ => Some(index),
        }
    }
}

/// Where the references of a cell are, seen from there.
fn offsets_in(formula: &str, home: &str, from: (u32, u32)) -> Vec<(i64, i64)> {
    let offsets = RefCell::new(vec![(0i64, 0i64)]);
    map_references(formula, [home, home], home, &|_, r| {
        let row = |row: u32| i64::from(row) - i64::from(from.0);
        let col = |col: u32| i64::from(col) - i64::from(from.1);
        let mut offsets = offsets.borrow_mut();
        offsets.push((row(r.start_row), col(r.start_col)));
        offsets.push((row(r.end_row), col(r.end_col)));
        Moved::Stays(r)
    });
    offsets.into_inner()
}

/// The parts of `lo..=hi` between the places from which an edge can be seen.
fn spans(lo: u32, hi: u32, edges: &[u32], offsets: impl Iterator<Item = i64>) -> Vec<(u32, u32)> {
    let mut starts = BTreeSet::from([lo]);
    for offset in offsets {
        let near = edges.iter().map(|edge| i64::from(*edge) - offset);
        let near = near.filter(|i| (i64::from(lo)..=i64::from(hi)).contains(i));
        starts.extend(near.map(|i| i as u32));
    }
    let ends = starts.iter().skip(1).map(|start| start - 1).chain([hi]);
    starts.iter().copied().zip(ends).collect()
}

/// The sheets that the references of a formula are on.
fn sheets_in(formula: &str, home: &str) -> Vec<String> {
    let found = RefCell::new(Vec::new());
    map_references(formula, [home, home], home, &|sheet, range| {
        found.borrow_mut().push(sheet.to_owned());
        Moved::Stays(range)
    });
    found.into_inner()
}

/// A rule between two steps.
enum Way {
    Carried(Carried),
    Closely(Rule),
}

/// What happened to a copy of a sheet until it was one, with its new name as the last step.
/// After that it goes its own way.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Copied {
    steps: Vec<Arc<Step>>,
    /// How many steps of the workbook were before the copy.
    since: usize,
}

impl Copied {
    /// For a copy of this sheet, which is made now and gets the name `new`.
    pub fn of(wb: &Workbook, sheet: &Sheet, new: &str) -> Self {
        let (before, since) = match sheet.copied.as_deref() {
            Some(copied) => (&*copied.steps, copied.since),
            None => (Default::default(), 0),
        };
        let after = wb.steps.get(since..).unwrap_or_default();
        let name = Step::Rename {
            old: sheet.name.clone(),
            new: new.to_owned(),
        };
        let steps = before.iter().chain(after).cloned();
        Self {
            steps: steps.chain([Arc::new(name)]).collect(),
            since: wb.steps.len(),
        }
    }

    /// Whether the next step has to stay apart from the last one before this.
    pub fn starts_at(&self, steps: usize) -> bool {
        self.since == steps
    }
}

/// How to follow what the opened file has on a sheet, or on the one that it is a copy of.
pub(super) fn track_of<'a>(wb: &'a Workbook, sheet: &'a Sheet) -> Option<Track<'a>> {
    let position = sheet.kept.as_deref()?.position;
    let home = wb.source.as_ref()?.names.get(&position)?;
    Some(match sheet.copied.as_deref() {
        Some(copied) => Track {
            before: &copied.steps,
            steps: wb.steps.get(copied.since..)?,
            home,
        },
        None => Track {
            before: &[],
            steps: &wb.steps,
            home,
        },
    })
}

/// The steps from the opened file to now, for something on one of its sheets.
#[derive(Clone, Copy)]
pub(super) struct Track<'a> {
    /// Those that only a copy has, which come first.
    pub before: &'a [Arc<Step>],
    pub steps: &'a [Arc<Step>],
    /// The name of the sheet in the file.
    pub home: &'a str,
}

impl Track<'_> {
    fn all(&self) -> impl Iterator<Item = &Arc<Step>> {
        self.before.iter().chain(self.steps)
    }

    pub fn is_empty(&self) -> bool {
        self.before.is_empty() && self.steps.is_empty()
    }

    pub fn renamed_definition(&self) -> bool {
        self.all()
            .any(|step| matches!(**step, Step::Defined { .. }))
    }

    /// Go through all steps, with the name that the sheet has at each of them.
    fn follow<T>(&self, start: T, mut next: impl FnMut(&Step, &str, T) -> Fate<T>) -> Fate<T> {
        let mut home = self.home.to_owned();
        let mut state = start;
        for step in self.all() {
            state = match next(step, &home, state) {
                Fate::Stays(state) => state,
                other => return other,
            };
            if let Step::Rename { .. } | Step::Delete(_) = &**step {
                match step.name(&home) {
                    Some(name) => home = name,
                    None => return Fate::Gone,
                }
            }
        }
        Fate::Stays(state)
    }

    /// The name of the sheet now.
    pub fn name(&self) -> Option<String> {
        let mut home = self.home.to_owned();
        for step in self.all() {
            home = step.name(&home)?;
        }
        Some(home)
    }

    /// The rules that a rule has become. There are several if one no longer means the same
    /// for all cells. Only a rule that looks at each cell alone can be split.
    pub fn parts(&self, rule: Rule) -> Fate<Vec<Rule>> {
        let one = self.rule(rule.clone());
        let splits = |step: &Arc<Step>| {
            matches!(
                **step,
                Step::Cells { .. }
                    | Step::Move {
                        makes_room: true,
                        ..
                    }
            )
        };
        match one {
            Fate::Stays(rule) => return Fate::Stays(vec![rule]),
            Fate::Gone => return Fate::Gone,
            Fate::Lost if !self.all().any(splits) => return Fate::Lost,
            Fate::Lost => {}
        }
        self.follow(vec![rule], |step, home, rules| {
            let mut next = Vec::new();
            for rule in rules {
                match step.rule(home, rule.clone()) {
                    Fate::Stays(rule) => next.push(rule),
                    Fate::Gone => {}
                    Fate::Lost => match step.split(home, &rule) {
                        Some(parts) => next.extend(parts),
                        None => return Fate::Lost,
                    },
                }
                if next.len() > MOST_PARTS {
                    return Fate::Lost;
                }
            }
            match next.is_empty() {
                true => Fate::Gone,
                false => Fate::Stays(next),
            }
        })
    }

    pub fn rule(&self, rule: Rule) -> Fate<Rule> {
        let end = self.follow(Way::Closely(rule), |step, home, way| {
            let start = match way {
                Way::Closely(rule) if matches!(step, Step::Shift { .. }) => {
                    Carried::new(home, rule).map_or_else(Way::Closely, Way::Carried)
                }
                way => way,
            };
            let rule = match start {
                Way::Carried(mut carried) => match carried.follow(step) {
                    true => return Fate::Stays(Way::Carried(carried)),
                    false => carried.finish(),
                },
                Way::Closely(rule) => rule,
            };
            match step.rule(home, rule) {
                Fate::Stays(rule) => Fate::Stays(Way::Closely(rule)),
                Fate::Gone => Fate::Gone,
                Fate::Lost => Fate::Lost,
            }
        });
        match end {
            Fate::Stays(Way::Carried(carried)) => Fate::Stays(carried.finish()),
            Fate::Stays(Way::Closely(rule)) => Fate::Stays(rule),
            Fate::Gone => Fate::Gone,
            Fate::Lost => Fate::Lost,
        }
    }

    pub fn formula(&self, formula: &str) -> Option<String> {
        let new = self.follow(formula.to_owned(), |step, home, formula| {
            step.formula(&formula, home).map_or(Fate::Lost, Fate::Stays)
        });
        match new {
            Fate::Stays(new) => Some(new),
            _ => None,
        }
    }

    pub fn cleared_notes(&self) -> bool {
        matches!(
            self.follow((), |step, home, ()| {
                if matches!(step,Step::ClearNotes{sheet,..} if same_name(sheet,home)) {
                    Fate::Gone
                } else {
                    Fate::Stays(())
                }
            }),
            Fate::Gone
        )
    }
    pub fn note(&self, row: u32, col: u32) -> Fate<(u32, u32)> {
        self.follow((row, col), |step, home, (row, col)| {
            if let Step::ClearNotes { sheet, areas } = step {
                if same_name(sheet, home) && areas.iter().any(|a| a.contains(row, col)) {
                    return Fate::Gone;
                }
            }
            match step.cell(home, row, col) {
                Place::Here(r, c) => Fate::Stays((r, c)),
                Place::Gone => Fate::Gone,
                Place::OtherSheet => Fate::Lost,
            }
        })
    }
    pub fn cell(&self, row: u32, col: u32) -> Fate<(u32, u32)> {
        self.follow((row, col), |step, home, (row, col)| {
            match step.cell(home, row, col) {
                Place::Here(row, col) => Fate::Stays((row, col)),
                Place::Gone => Fate::Gone,
                Place::OtherSheet => Fate::Lost,
            }
        })
    }

    pub fn page_break(&self, index: u32, is_row: bool) -> Fate<u32> {
        self.follow(index, |step, home, index| {
            step.page_break(home, index, is_row)
                .map_or(Fate::Gone, Fate::Stays)
        })
    }

    /// Where a range on this sheet is, and the name of its sheet. `None` if it is gone.
    pub fn range(&self, range: MergedRange) -> Option<(String, MergedRange)> {
        let mut home = self.home.to_owned();
        let mut range = range;
        for step in self.all() {
            range = match step.reference(&home, range) {
                Moved::Stays(range) => range,
                Moved::Follows(range) => {
                    if let Step::Move { to, .. } = &**step {
                        home = to.clone();
                    }
                    range
                }
                Moved::Lost => return None,
            };
            home = step.name(&home)?;
        }
        Some((home, range))
    }

    /// A range of whole rows or columns after rows or columns were inserted or deleted.
    pub fn across(&self, range: MergedRange) -> Option<MergedRange> {
        let state = self.follow(range, |step, home, range| match step {
            Step::Shift {
                sheet,
                at,
                delta,
                rows,
            } if same_name(sheet, home) => {
                shift_range(range, *at, *delta, *rows).map_or(Fate::Gone, Fate::Stays)
            }
            _ => Fate::Stays(range),
        });
        match state {
            Fate::Stays(range) => Some(range),
            _ => None,
        }
    }

    /// Whether the range is still in one piece, and all its cells came along.
    pub fn block(&self, range: MergedRange) -> Option<MergedRange> {
        let state = self.follow(range, |step, home, range| {
            let Fate::Stays(areas) = step.areas(home, &[range]) else {
                return Fate::Lost;
            };
            let size = |r: &MergedRange| (r.end_row - r.start_row, r.end_col - r.start_col);
            match areas.as_slice() {
                [one] if size(one) == size(&range) => Fate::Stays(*one),
                _ => Fate::Lost,
            }
        });
        match state {
            Fate::Stays(range) => Some(range),
            _ => None,
        }
    }
}

/// Read a list of ranges, as in `A1:B3 D4`.
pub(crate) fn read_areas(text: &str) -> Option<Vec<MergedRange>> {
    let areas: Option<Vec<_>> = text
        .split_ascii_whitespace()
        .map(crate::model::parse_range_ref)
        .collect();
    areas.filter(|areas| !areas.is_empty())
}

pub(super) fn area_name(r: MergedRange) -> String {
    let first = crate::write::cell_ref_a1(r.start_row, r.start_col);
    if holds(cell(r.start_row, r.start_col), r) {
        return first;
    }
    format!(
        "{first}:{}",
        crate::write::cell_ref_a1(r.end_row, r.end_col)
    )
}

pub(crate) fn write_areas(areas: &[MergedRange]) -> String {
    let names: Vec<String> = areas.iter().map(|r| area_name(*r)).collect();
    names.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(at: u32, delta: i64) -> Step {
        Step::Shift {
            sheet: "S".into(),
            at,
            delta,
            rows: true,
        }
    }

    fn cut(source: &str, target: &str) -> Step {
        let area = |text| read_areas(text).unwrap()[0];
        Step::Move {
            from: "S".into(),
            to: "S".into(),
            source: area(source),
            target: area(target),
            makes_room: false,
        }
    }

    #[test]
    fn rules_grow_with_a_row_of_new_cells() {
        let room = || {
            vec![Step::Move {
                from: "S".into(),
                to: "S".into(),
                source: read_areas("A5:C1048575").unwrap()[0],
                target: read_areas("A6:C1048576").unwrap()[0],
                makes_room: true,
            }]
        };
        for (areas, formula, wanted) in [
            ("C5:C20", "SUM($C$5:$C$20)>1", "C6:C21 SUM($C$6:$C$21)>1"),
            ("C2:C20", "SUM($C$2:$C$9)>1", "C2:C21 SUM($C$2:$C$10)>1"),
            ("C2:C4", "$E$9>1", "C2:C4 $E$9>1"),
            ("E2:E20", "SUM($C$5:$E$20)>1", "E2:E20 SUM($C$5:$E$20)>1"),
            ("C:C", "$C$1048575>1", "C:C $C$1048576>1"),
        ] {
            let areas = areas.replace("C:C", "C1:C1048576");
            let wanted = wanted.replace("C:C", "C1:C1048576");
            assert_eq!(rule(room(), &areas, formula), wanted);
        }
    }

    #[test]
    fn rules_are_split_at_a_row_of_new_cells() {
        // One more row of cells in A to C above row `at`.
        let room = |at: u32| {
            Arc::new(Step::Move {
                from: "S".into(),
                to: "S".into(),
                source: read_areas(&format!("A{at}:C1048575")).unwrap()[0],
                target: read_areas(&format!("A{}:C1048576", at + 1)).unwrap()[0],
                makes_room: true,
            })
        };
        let parts = |steps: &[Arc<Step>], home: &str, areas: &str, formula: &str| {
            let rule = Rule {
                areas: read_areas(areas).unwrap(),
                formulas: vec![formula.into()],
            };
            match (Track {
                before: &[],
                steps,
                home,
            })
            .parts(rule)
            {
                Fate::Stays(rules) => rules
                    .iter()
                    .map(|rule| format!("{} {}", write_areas(&rule.areas), rule.formulas[0]))
                    .collect(),
                Fate::Gone => vec!["gone".to_owned()],
                Fate::Lost => vec!["lost".to_owned()],
            }
        };
        let one = [room(5)];
        assert_eq!(
            parts(&one, "S", "C2:C20", "$C2>$E2"),
            ["C2:C5 $C2>$E2", "C6:C21 $C6>$E5"]
        );
        // What it looks at goes down, and its own cells do not.
        assert_eq!(
            parts(&one, "S", "E2:E20", "$C2>$E2"),
            ["E2:E4 $C2>$E2", "E5:E20 $C6>$E5"]
        );
        assert_eq!(
            parts(&one, "T", "A2:A20", "A2>S!C2"),
            ["A2:A4 A2>S!C2", "A5:A20 A5>S!C6"]
        );
        // The cell above the new one is compared with the one below it.
        assert_eq!(
            parts(&one, "S", "C2:C20", "C2>C3"),
            ["C2:C3 C2>C3", "C4 C4>C6", "C5 C5>C6", "C6:C21 C6>C7"]
        );
        assert_eq!(
            parts(&one, "S", "C2:C20", "C2>C1"),
            ["C2:C5 C2>C1", "C6 C6>C4", "C7:C21 C7>C6"]
        );
        assert_eq!(parts(&one, "S", "C2:C20", "C2>5"), ["C2:C21 C2>5"]);
        assert_eq!(
            parts(&[room(5), room(9)], "S", "C2:C20", "$C2>$E2"),
            ["C2:C5 $C2>$E2", "C6:C9 $C6>$E5", "C10:C22 $C10>$E8"]
        );
        // A cell that is gone cannot be compared with.
        let gone = [room(5), Arc::new(rows(8, -1))];
        assert_eq!(parts(&gone, "S", "C2:C20", "$C2>$E$9"), ["lost"]);
    }

    /// The areas and formula of a rule after some steps.
    fn rule(steps: Vec<Step>, areas: &str, formula: &str) -> String {
        let steps: Vec<_> = steps.into_iter().map(Arc::new).collect();
        let track = Track {
            before: &[],
            steps: &steps,
            home: "S",
        };
        let rule = Rule {
            areas: read_areas(areas).unwrap(),
            formulas: vec![formula.into()],
        };
        match track.rule(rule) {
            Fate::Stays(rule) => format!("{} {}", write_areas(&rule.areas), rule.formulas[0]),
            Fate::Gone => "gone".into(),
            Fate::Lost => "lost".into(),
        }
    }

    #[test]
    fn rules_follow_their_cells() {
        // Inserted in front, inside and behind.
        assert_eq!(
            rule(vec![rows(0, 2)], "A1:A10", "B1>$D$1"),
            "A3:A12 B3>$D$3"
        );
        assert_eq!(
            rule(vec![rows(4, 1)], "A1:A10", "B1>$D$9"),
            "A1:A11 B1>$D$10"
        );
        assert_eq!(rule(vec![rows(10, 1)], "A1:A10", "B1>5"), "A1:A10 B1>5");
        // The first cell is gone, and the next one takes its place.
        assert_eq!(rule(vec![rows(0, -1)], "A1:A10", "B1>5"), "A1:A9 B1>5");
        assert_eq!(
            rule(vec![rows(0, -1)], "A1:A10", "$B1>$D$5"),
            "A1:A9 $B1>$D$4"
        );
        assert_eq!(rule(vec![rows(0, -10)], "A1:A10", "B1>5"), "gone");
        assert_eq!(rule(vec![rows(4, -1)], "A1:A3", "$D$5>1"), "lost");
        // Each cell is compared with the one below it, which is no longer so.
        assert_eq!(rule(vec![rows(4, 1)], "A1:A10", "A1>A2"), "lost");
        assert_eq!(rule(vec![rows(0, 1)], "A1:A10", "A1>A2"), "A2:A11 A2>A3");
        // All rules are above the new row, and all they look at is below it.
        assert_eq!(rule(vec![rows(4, 1)], "A1:A3", "A1>A9"), "A1:A3 A1>A10");
    }

    #[test]
    fn the_short_way_gives_the_same_answer() {
        let formulas = [
            "B1>$D$1",
            "A1>A2",
            "$B1>$D$5",
            "SUM(A$1:A1)>5",
            "T!A1>B9",
            "SUM($A:$A)>T!$B$3",
            "SUM(B:B)>SUM($2:$4)",
            "5",
        ];
        let shift = |sheet: &str, at, delta, rows| {
            Arc::new(Step::Shift {
                sheet: sheet.into(),
                at,
                delta,
                rows,
            })
        };
        let next = [
            shift("s", 2, 1, true),
            shift("S", 9, -2, true),
            shift("T", 1, 3, true),
            shift("S", 1, 1, false),
        ];
        for areas in ["A1:A10", "B4:C6", "B4:B5 D8:D9", "A7", "A1:A1048576"] {
            for formula in formulas {
                let rule = Rule {
                    areas: read_areas(areas).unwrap(),
                    formulas: vec![formula.into()],
                };
                for at in 0..14 {
                    for (sheet, delta, rows) in [
                        ("S", 1, true),
                        ("S", -1, true),
                        ("S", -3, true),
                        ("S", 2, false),
                        ("S", -1, false),
                        ("T", 1, true),
                        ("T", -1, true),
                    ] {
                        let first = shift(sheet, at, delta, rows);
                        for next in &next {
                            let steps = [first.clone(), next.clone()];
                            let track = Track {
                                before: &[],
                                steps: &steps,
                                home: "S",
                            };
                            let long =
                                track.follow(rule.clone(), |step, _, rule| step.rule("S", rule));
                            let short = track.rule(rule.clone());
                            assert_eq!(short, long, "{areas} {formula} {steps:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn steps_at_one_place_become_one() {
        let merged = |a: (u32, i64), b: (u32, i64)| {
            let step = rows(a.0, a.1).merged(&rows(b.0, b.1))?;
            for cell in 0..30 {
                let one = match rows(a.0, a.1).cell("S", cell, 0) {
                    Place::Here(row, col) => rows(b.0, b.1).cell("S", row, col),
                    gone => gone,
                };
                assert_eq!(step.cell("S", cell, 0), one, "{a:?} {b:?} {cell}");
            }
            match step {
                Step::Shift { at, delta, .. } => Some((at, delta)),
                _ => None,
            }
        };
        assert_eq!(merged((4, 1), (4, 1)), Some((4, 2)));
        assert_eq!(merged((4, 2), (6, 3)), Some((4, 5)));
        assert_eq!(merged((4, 2), (7, 1)), None);
        assert_eq!(merged((4, 2), (3, 1)), None);
        assert_eq!(merged((4, -1), (4, -2)), Some((4, -3)));
        assert_eq!(merged((4, -2), (3, -1)), Some((3, -3)));
        assert_eq!(merged((4, -2), (2, -4)), Some((2, -6)));
        assert_eq!(merged((4, -2), (5, -1)), None);
        assert_eq!(merged((4, 1), (4, -1)), None);
    }

    #[test]
    fn rules_are_split_when_cells_are_cut() {
        assert_eq!(
            rule(vec![cut("A1:A2", "D1:D2")], "A1:A5", "5"),
            "D1:D2 A3:A5 5"
        );
        assert_eq!(
            rule(vec![cut("A2", "A9")], "A1:A3", "A1>5"),
            "A1 A3 A9 A1>5"
        );
        // Column B stays, so the formula cannot be the same for both parts.
        assert_eq!(rule(vec![cut("A2", "D2")], "A1:A3", "B1>5"), "lost");
        assert_eq!(rule(vec![cut("C1", "A1:A1")], "A1", "5"), "gone");
    }

    #[test]
    fn names_of_sheets_are_followed() {
        let steps = || {
            vec![
                Step::Rename {
                    old: "Other".into(),
                    new: "My 'data'".into(),
                },
                Step::Shift {
                    sheet: "My 'data'".into(),
                    at: 0,
                    delta: 1,
                    rows: false,
                },
            ]
        };
        assert_eq!(
            rule(steps(), "A1:A2", "Other!$A$1:$A$3"),
            "A1:A2 'My ''data'''!$B$1:$B$3"
        );
        assert_eq!(rule(steps(), "A1:A2", "Jan:Mar!$A$1"), "lost");
        assert_eq!(
            rule(steps(), "A1:A2", r#""Other!A1""#),
            r#"A1:A2 "Other!A1""#
        );
        let gone = vec![Step::Delete("Other".into())];
        assert_eq!(rule(gone.clone(), "A1", "Other!$A$1"), "lost");
        assert_eq!(rule(gone, "A1", "Third!$A$1"), "A1 Third!$A$1");
    }

    #[test]
    fn sorting_keeps_rules_for_all_sorted_rows() {
        let sort = || {
            vec![Step::Sort {
                sheet: "S".into(),
                first: 1,
                order: vec![3, 2, 1],
                bounds: None,
            }]
        };
        assert_eq!(rule(sort(), "A2:A4", "A2>5"), "A2:A4 A2>5");
        assert_eq!(rule(sort(), "A3", "5"), "lost");
        assert_eq!(rule(sort(), "A9", "5"), "A9 5");
    }

    #[test]
    fn whole_columns_stay_whole() {
        assert_eq!(
            rule(vec![rows(3, 2)], "A1:A1048576", "COUNTIF($A:$A,A1)>1"),
            "A1:A1048576 COUNTIF($A:$A,A1)>1"
        );
    }
}
