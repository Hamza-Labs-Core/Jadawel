// SPDX-License-Identifier: MPL-2.0
//! A trial uses the same clock, random seed, spill logic and remaining budget
//! as the parent calculation. Never recurse into another table from a trial.
use super::{
    recalculate_once, spill, CellValue, EvalLimits, MonotonicDeadline, NaiveDateTime, RecalcReport,
    Result, Workbook,
};
use crate::what_if::{set_value, DataTable};
use std::collections::BTreeSet;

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
    let mut pass = |book: &mut Workbook, charge: usize| -> Result<RecalcReport> {
        budget.max_steps = budget.max_steps.saturating_sub(charge);
        if budget.max_steps == 0 || deadline.check_expired()? {
            return Ok(RecalcReport {
                timed_out: true,
                steps_used: limits.max_steps,
                ..Default::default()
            });
        }
        let mut report = spill::settle(book, &budget, deadline, |wb, limits, deadline, spills| {
            recalculate_once(wb, limits, now, seed, deadline, spills)
        })?;
        budget.max_steps = budget.max_steps.saturating_sub(report.steps_used);
        report.steps_used = limits.max_steps - budget.max_steps;
        Ok(report)
    };
    // Work on a copy so a failed clock or a budget limit cannot publish a
    // mixture of old and new results, even in a chain of tables.
    let mut staged = wb.clone();
    let mut report = pass(&mut staged, 0)?;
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
        unresolved.clear();
        for &(index, t) in &tables {
            let mut trial = staged.clone();
            let mut values = Vec::new();
            for at in t.positions() {
                let sheet = &staged.sheets[index];
                for (input, header) in t.substitutions(at) {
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
                let result = pass(&mut trial, cells.max(1))?;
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
                    continue;
                }
                if result.unsupported_coords.contains(&coord) {
                    // The cell says that there is no result.
                    unresolved.insert((index, at.0, at.1));
                }
                let value = trial.sheets[index].cells[&(r, c)].value.clone();
                values.push((at, value));
            }
            if report.timed_out {
                break;
            }
            for (at, value) in values {
                let sheet = &mut staged.sheets[index];
                if !sheet.cells.contains_key(&at) {
                    if room == 0 {
                        report.timed_out = true;
                        break;
                    }
                    room -= 1;
                    set_value(sheet, at, CellValue::Empty);
                }
                if let Some(cell) = sheet.cells.get_mut(&at) {
                    changed |= cell.value != value;
                    cell.set_result(value);
                    done.insert((index, at.0, at.1));
                }
            }
            if report.timed_out {
                break;
            }
        }
        if !changed || report.timed_out {
            break;
        }
        // Ordinary dependents, including headers of other tables. What had no result beside the
        // older values of a table can have one now.
        report = pass(&mut staged, cells)?;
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
