// SPDX-License-Identifier: MPL-2.0
//! A trial uses the same clock, random seed, spill logic and remaining budget
//! as the parent calculation. Never recurse into another table from a trial.
use super::inputs::{has_changed, Inputs};
use super::{
    recalculate_once, spill, CellCoord, CellError, CellValue, EvalLimits, MonotonicDeadline,
    NaiveDateTime, RecalcReport, Result, Workbook,
};
use crate::model::Cell;
use crate::what_if::{set_value, DataTable};
use std::collections::{BTreeMap, BTreeSet};

/// Whether a cell of a table says itself that it has no result.
fn says_so(cell: &Cell) -> bool {
    match cell.value {
        CellValue::Error(CellError::Name) => cell.worked_out.0,
        CellValue::Error(error) => error.is_ours(),
        _ => false,
    }
}

/// The cells of tables that say so. While the tables are not worked out, nothing else tells what
/// reads them that there is no result.
pub(super) fn without_result(wb: &Workbook) -> BTreeSet<CellCoord> {
    let mut found = BTreeSet::new();
    for (index, sheet) in wb.sheets.iter().enumerate() {
        let tables = sheet.cells.busy();
        for table in tables.filter_map(|(_, cell)| DataTable::of(cell)) {
            let cells = table.positions().filter(|at| {
                let cell = sheet.cells.get(at);
                cell.is_some_and(says_so)
            });
            found.extend(cells.map(|(row, col)| (index, row, col)));
        }
    }
    found
}

/// Whether the cell of a table that gets no new result still has the one of its file, and that of
/// the same numbers and formulas. Then it counts like that of any formula that is not known here.
fn is_still_true(inputs: &mut Inputs<'_>, wb: &Workbook, table: CellCoord, at: CellCoord) -> bool {
    let cell = wb.sheets[at.0].cells.get(&(at.1, at.2));
    cell.is_some_and(|cell| !cell.value.is_empty() && !cell.worked_out.0 && !says_so(cell))
        && !has_changed(inputs, table)
}

pub(super) fn calculate(
    wb: &mut Workbook,
    limits: &EvalLimits,
    now: Option<NaiveDateTime>,
    seed: u64,
    deadline: &mut MonotonicDeadline<'_>,
) -> Result<RecalcReport> {
    let tables: Vec<_> = wb
        .sheets
        .iter()
        .enumerate()
        .flat_map(|(i, s)| {
            s.cells
                .busy()
                .filter_map(|(_, cell)| DataTable::of(cell))
                .map(move |t| (i, t))
        })
        .collect();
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
            let mut inputs = Inputs::new(&staged);
            let mut same_sources = BTreeMap::new();
            let table = (index, t.body.start_row, t.body.start_col);
            for at in t.positions() {
                let sheet = &staged.sheets[index];
                let mut told_here = told.clone();
                for (input, header) in t.substitutions(at) {
                    // The input has the value of the header, and is known if that one is.
                    let from = (index, header.0, header.1);
                    let to = (index, input.0, input.1);
                    if told.contains(&from)
                        || unknown.contains(&from)
                        || report.old_results.contains_key(&from)
                    {
                        told_here.insert(to);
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
                    let is_known = is_still_true(&mut inputs, &staged, table, (index, at.0, at.1))
                        && *same_sources
                            .entry(coord)
                            .or_insert_with(|| !has_changed(&mut inputs, coord));
                    values.push((at, None, is_known));
                    continue;
                }
                if result.unsupported_coords.contains(&coord) {
                    // The cell says that there is no result.
                    unresolved.insert((index, at.0, at.1));
                }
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
            ..Default::default()
        });
    }
    report.unsupported_coords.extend(unresolved);
    report.evaluated_coords.extend(done);
    report.evaluated_cells = report.evaluated_coords.len();
    report.unsupported_cells = report.unsupported_coords.len();
    *wb = staged;
    Ok(report)
}
