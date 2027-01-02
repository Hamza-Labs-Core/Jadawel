// SPDX-License-Identifier: MPL-2.0
//! A trial uses the same clock, random seed, spill logic and remaining budget
//! as the parent calculation. Never recurse into another table from a trial.
use super::inputs::Past;
use super::old_results::{all_late, has_result, OldResult, OldResults};
use super::{
    recalculate_once, spill, CellCoord, CellError, CellValue, EvalLimits, MonotonicDeadline,
    NaiveDateTime, RecalcReport, Result, Workbook,
};
use crate::model::Cell;
use crate::what_if::{set_value, DataTable};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Whether the value of a cell says itself that there is no result. `#NAME?` does not: it can be
/// the result of a formula with that error in it.
fn says_so(value: &CellValue) -> bool {
    matches!(value, CellValue::Error(error) if error.is_ours())
}

/// The tables of a workbook, each with the number of its sheet.
pub(super) fn tables(wb: &Workbook) -> Vec<(usize, DataTable)> {
    let sheets = wb.sheets.iter().enumerate();
    let found = sheets.flat_map(|(index, sheet)| {
        let cells = sheet.cells.busy();
        let tables = cells.filter_map(|(_, cell)| DataTable::of(cell));
        tables.map(move |table| (index, table))
    });
    found.collect()
}

/// Whether the cell of a table shows an older result of a file, or an error that could be one, and
/// has no new one. Then what the table reads now does not belong to it.
pub(crate) fn shows_unresolved(cell: &Cell) -> bool {
    let has_mark = cell.worked_out.1 && !cell.worked_out.0;
    has_mark && !cell.value.is_empty() && !says_so(&cell.value)
}

/// The cells of tables without a result. While the tables are not worked out, nothing else tells
/// what reads them that there is none. A result is never empty, so a cell that is not there has
/// none. Also how many are not there, since a small file can leave out any number of them. `None` if
/// all tables together have more than `most` cells.
pub(super) fn without_result(wb: &Workbook, most: usize) -> Option<(BTreeSet<CellCoord>, usize)> {
    let mut found = BTreeSet::new();
    let (mut looked, mut missing) = (0, 0);
    for (index, table) in tables(wb) {
        for at in table.positions() {
            looked += 1;
            if looked > most {
                return None;
            }
            let cell = wb.sheets[index].cells.get(&at);
            missing += usize::from(cell.is_none());
            if has_none(cell) {
                found.insert((index, at.0, at.1));
            }
        }
    }
    Some((found, missing))
}

/// Whether the cell of a table has no result.
fn has_none(cell: Option<&Cell>) -> bool {
    cell.is_none_or(|cell| cell.worked_out.1 || cell.value.is_empty() || says_so(&cell.value))
}

/// Whether one of these cells of a sheet belongs to a table and has no result there.
pub(crate) fn lacks_result(wb: &Workbook, sheet: usize, cells: &[(u32, u32)]) -> bool {
    let has_it = |table: &DataTable, at: &(u32, u32)| {
        table.body.contains(at.0, at.1) && has_none(wb.sheets[sheet].cells.get(at))
    };
    let tables = tables(wb);
    let mut tables = tables.iter().filter(|(index, _)| *index == sheet);
    tables.any(|(_, table)| cells.iter().any(|at| has_it(table, at)))
}

/// A calculation that had no room for the cells of the tables. Everything stays as it is, and what
/// was out of date before still is.
pub(super) fn not_begun(wb: &mut Workbook, limits: &EvalLimits) -> RecalcReport {
    let blocked_coords = spill::keep_all(wb);
    let sheets = wb.sheets.iter().enumerate();
    let formulas = sheets.flat_map(|(index, sheet)| {
        let cells = sheet.cells.busy();
        cells
            .filter(|(_, cell)| cell.formula.is_some() && DataTable::of(cell).is_none())
            .map(move |(&(row, col), _)| (index, row, col))
    });
    let late: BTreeSet<CellCoord> = formulas.collect();
    let mut old_results = all_late(wb, &late);
    let before = wb.old_results.iter().filter(|(&at, _)| has_result(wb, at));
    Arc::make_mut(&mut old_results).extend(before.map(|(&at, why)| (at, why.clone())));
    RecalcReport {
        timed_out: true,
        steps_used: limits.max_steps,
        old_results,
        timed_out_coords: late,
        blocked_coords,
        ..Default::default()
    }
}

/// Mark the cells of tables that show an older result and have no new one. `told` has all cells
/// of tables without a result, and `reasons` what was missing for those without a new value.
pub(super) fn mark_kept(
    wb: &Workbook,
    told: &BTreeSet<CellCoord>,
    reasons: &BTreeMap<CellCoord, OldResult>,
    report: &mut RecalcReport,
) {
    if told.is_empty() {
        return;
    }
    let mut kept = BTreeMap::new();
    for (index, table) in tables(wb) {
        for at in table.positions() {
            let cell = (index, at.0, at.1);
            if !told.contains(&cell) || !has_result(wb, cell) {
                continue;
            }
            let value = wb.sheets[index].get_cell(at.0, at.1).map(|c| &c.value);
            let why = reasons.get(&cell).cloned();
            // A new one comes from a name that is not known. An older one can be a result.
            if why.is_none() && value == Some(&CellValue::Error(CellError::Name)) {
                continue;
            }
            let (row, col) = table.source(at);
            kept.insert(cell, why.unwrap_or(OldResult::Reads((index, row, col))));
        }
    }
    if !kept.is_empty() {
        let old: &mut OldResults = &mut report.old_results;
        Arc::make_mut(old).extend(kept);
    }
}

/// Keep with each cell of a table whether it has a result, for a calculation without tables. One
/// that is not there says so by that.
fn note_unresolved(wb: &mut Workbook, told: &BTreeSet<CellCoord>) {
    for (index, table) in tables(wb) {
        let cells = &mut wb.sheets[index].cells;
        for at in table.positions() {
            let unresolved = told.contains(&(index, at.0, at.1));
            // Most cells stay as they are, in pages that copies share.
            let is_same = |cell: &Cell| cell.worked_out.1 == unresolved;
            if cells.get(&at).is_none_or(is_same) {
                continue;
            }
            if let Some(cell) = cells.get_mut(&at) {
                cell.worked_out.1 = unresolved;
            }
        }
    }
}

/// Whether the cell of a table that gets no new result still has the one of its file, and that of
/// the same numbers and formulas. Then it counts like that of any formula that is not known here.
fn is_still_true(past: &mut Past<'_>, wb: &Workbook, table: CellCoord, at: CellCoord) -> bool {
    let cell = wb.sheets[at.0].cells.get(&(at.1, at.2));
    cell.is_some_and(|cell| !cell.value.is_empty() && !cell.worked_out.0 && !says_so(&cell.value))
        && past.has_same_headers(table)
}

pub(super) fn calculate(
    wb: &mut Workbook,
    limits: &EvalLimits,
    now: Option<NaiveDateTime>,
    seed: u64,
    deadline: &mut MonotonicDeadline<'_>,
) -> Result<RecalcReport> {
    let tables = tables(wb);
    let mut budget = limits.clone();
    // `told` has the cells that have no result before the pass. It also gives the formulas that
    // have none after it.
    let mut pass = |book: &mut Workbook,
                    charge: usize,
                    told: &BTreeSet<CellCoord>|
     -> Result<(RecalcReport, BTreeSet<CellCoord>)> {
        budget.max_steps = budget.max_steps.saturating_sub(charge);
        if budget.max_steps == 0 || deadline.check_expired()? {
            let report = RecalcReport {
                timed_out: true,
                steps_used: limits.max_steps,
                ..Default::default()
            };
            return Ok((report, BTreeSet::new()));
        }
        let mut unknown = BTreeSet::new();
        let mut report = spill::settle(book, &budget, deadline, |wb, limits, deadline, spills| {
            unknown.clone_from(told);
            recalculate_once(wb, limits, now, seed, deadline, spills, &mut unknown)
        })?;
        unknown.retain(|at| !told.contains(at));
        budget.max_steps = budget.max_steps.saturating_sub(report.steps_used);
        report.steps_used = limits.max_steps - budget.max_steps;
        Ok((report, unknown))
    };
    // Work on a copy so a failed clock or a budget limit cannot publish a
    // mixture of old and new results, even in a chain of tables.
    let mut staged = wb.clone();
    // Cells of tables that no formula may take for a result.
    let mut told = BTreeSet::new();
    let (mut report, mut unknown) = pass(&mut staged, 0, &told)?;
    let mut done = BTreeSet::new();
    // Cells of tables for which the last trial had no result.
    let mut unresolved = BTreeSet::new();
    // What was missing for a cell of a table.
    let mut reasons = BTreeMap::new();
    let cells: usize = wb.sheets.iter().map(|s| s.cells.len()).sum();
    let mut room = wb.max_cells().saturating_sub(cells);
    for _ in 0..tables.len() {
        if report.timed_out {
            break;
        }
        let mut changed = false;
        let told_before = told.clone();
        unresolved.clear();
        for &(index, t) in &tables {
            let mut trial = staged.clone();
            let mut values = Vec::new();
            // What counts if there is no new value, and whether that is so for each formula.
            // A trial can read what the formula does not read otherwise, so each cell without a
            // result counts for it.
            let mut past = None;
            let mut same_sources = BTreeMap::new();
            let table = (index, t.body.start_row, t.body.start_col);
            for at in t.positions() {
                let sheet = &staged.sheets[index];
                let mut told_here = told.clone();
                let mut has_headers = true;
                for (input, header) in t.substitutions(at) {
                    // The input has the value of the header, and is known if that one is.
                    let from = (index, header.0, header.1);
                    let to = (index, input.0, input.1);
                    if told.contains(&from)
                        || unknown.contains(&from)
                        || report.old_results.contains_key(&from)
                    {
                        told_here.insert(to);
                        has_headers = false;
                    } else {
                        told_here.remove(&to);
                    }
                    let value = sheet
                        .cells
                        .get(&header)
                        .map_or(CellValue::Empty, |c| c.value.clone());
                    // Even an imported input with a formula is temporarily
                    // replaced by the header value in this private copy.
                    let page = &mut trial.sheets[index];
                    set_value(page, input, value);
                    if let Some(cell) = page.cells.get_mut(&input) {
                        cell.formula = None;
                        cell.array_range = None;
                        cell.spill = None;
                    }
                }
                let (result, without) = pass(&mut trial, cells.max(1), &told_here)?;
                report.steps_used = result.steps_used;
                if result.timed_out {
                    report.timed_out = true;
                    break;
                }
                let (r, c) = t.source(at);
                let coord = (index, r, c);
                if !result.evaluated_coords.contains(&coord)
                    || result.old_results.contains_key(&coord)
                {
                    unresolved.insert((index, at.0, at.1));
                    done.remove(&(index, at.0, at.1));
                    let why = result.old_results.get(&coord).cloned();
                    reasons.insert((index, at.0, at.1), why.unwrap_or(OldResult::Reads(coord)));
                    // A header or the formula can show the same as in the file, and still not have
                    // it from what the other cells are now.
                    let past = past.get_or_insert_with(|| {
                        let old = report.old_results.keys();
                        let without = told.iter().chain(&unknown).chain(old).copied();
                        let replaced = [t.across, t.down].into_iter().flatten();
                        let replaced = replaced.map(|(row, col)| (index, row, col)).collect();
                        Past::new(&staged, without.collect(), replaced)
                    });
                    let is_known = has_headers
                        && !report.old_results.contains_key(&coord)
                        && is_still_true(past, &staged, table, (index, at.0, at.1))
                        && *same_sources
                            .entry(coord)
                            .or_insert_with(|| past.is_same(coord));
                    values.push((at, None, is_known));
                    continue;
                }
                if result.unsupported_coords.contains(&coord) {
                    // The cell says that there is no result.
                    unresolved.insert((index, at.0, at.1));
                }
                reasons.remove(&(index, at.0, at.1));
                let value = trial.sheets[index].cells[&(r, c)].value.clone();
                values.push((at, Some(value), !without.contains(&coord)));
            }
            if report.timed_out {
                break;
            }
            for (at, value, is_known) in values {
                let cell = (index, at.0, at.1);
                if is_known {
                    told.remove(&cell);
                } else {
                    told.insert(cell);
                }
                let Some(value) = value else {
                    continue;
                };
                let sheet = &mut staged.sheets[index];
                if !sheet.cells.contains_key(&at) {
                    if room == 0 {
                        report.timed_out = true;
                        break;
                    }
                    room -= 1;
                    set_value(sheet, at, CellValue::Empty);
                }
                if let Some(found) = sheet.cells.get_mut(&at) {
                    changed |= found.value != value;
                    found.set_result(value);
                    done.insert(cell);
                }
            }
            if report.timed_out {
                break;
            }
        }
        // A cell can show the same as before and have no result any more.
        changed |= told != told_before;
        if !changed || report.timed_out {
            break;
        }
        // Ordinary dependents, including headers of other tables. What had no result beside the
        // older values of a table can have one now.
        (report, unknown) = pass(&mut staged, cells, &told)?;
    }
    if report.timed_out {
        // An edit has taken the results out of their cells, and only the copy got new ones.
        let blocked_coords = spill::keep_all(wb);
        let late = wb
            .sheets
            .iter()
            .enumerate()
            .flat_map(|(i, s)| {
                s.cells
                    .busy()
                    .filter(|(_, c)| c.formula.is_some())
                    .map(move |(&(r, c), _)| (i, r, c))
            })
            .collect();
        return Ok(RecalcReport {
            timed_out: true,
            steps_used: report.steps_used,
            old_results: super::old_results::all_late(wb, &late),
            timed_out_coords: late,
            blocked_coords,
            ..Default::default()
        });
    }
    report.unsupported_coords.extend(unresolved);
    report.evaluated_coords.extend(done);
    report.evaluated_cells = report.evaluated_coords.len();
    report.unsupported_cells = report.unsupported_coords.len();
    note_unresolved(&mut staged, &told);
    mark_kept(&staged, &told, &reasons, &mut report);
    *wb = staged;
    Ok(report)
}
