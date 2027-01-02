// SPDX-License-Identifier: MPL-2.0
//! What-if commands. Trials never enter the user's undo or redo stack.
use super::{
    check_text_length, format_sheet_qualifier, ranges_intersect, ArrayBudgetProjection,
    EditSession, SheetPermission,
};
use crate::model::{ChartKind, Color, MergedRange};
use crate::what_if::{a1, set_value, Address, DataTable, Scenario};
use crate::{Cell, CellStyle, CellValue as V, JadawelError, Result, Sheet, Workbook};
use std::collections::BTreeSet;

fn invalid() -> JadawelError {
    JadawelError::MalformedContent("Check the what-if inputs and formula cells.".into())
}

#[derive(Clone, Copy, Debug)]
pub struct GoalSolution {
    pub input: f64,
    pub result: f64,
    pub iterations: usize,
    sheet: usize,
    changing: Address,
    revision: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Forecast {
    pub timeline: MergedRange,
    pub values: MergedRange,
    pub end: f64,
    pub confidence: f64,
    /// None selects a linear trend. ETS accepts 1 for automatic detection,
    /// 0 for no season, or an explicit period.
    pub seasonality: Option<u32>,
}

impl EditSession {
    fn simulation(&self) -> Self {
        self.simulation_of(&self.wb)
    }

    /// A workbook to calculate with the limits and the clock of this one.
    pub(super) fn simulation_of(&self, wb: &Workbook) -> Self {
        let mut trial = Self::from_workbook(wb.clone());
        trial.eval_limits = self.eval_limits.clone();
        trial.clock = self.clock.clone();
        trial.eval_time = self.eval_time;
        trial.civil_date = self.civil_date;
        trial.force_calculation = true;
        trial.note_inputs();
        trial
    }

    fn changing_cell(&self, index: usize, (r, c): Address) -> Result<()> {
        self.check_coords(index, r, c)?;
        self.check_content_edit(index, MergedRange::clamped(r, c, r, c))?;
        let s = &self.wb.sheets[index];
        if s.get_cell(r, c).is_some_and(|x| x.formula.is_some())
            || s.filled_by(r, c).is_some()
            || s.tables
                .iter()
                .any(|t| t.is_header_row(r) && t.range.contains(r, c))
        {
            return Err(invalid());
        }
        Ok(())
    }

    /// The selection includes both header axes. Only the result rectangle is written.
    pub fn create_data_table(
        &mut self,
        index: usize,
        selection: MergedRange,
        across: Option<Address>,
        down: Option<Address>,
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(index, selection.end_row, selection.end_col)?;
        if selection.start_row >= selection.end_row || selection.start_col >= selection.end_col {
            return Err(invalid());
        }
        let body = MergedRange {
            start_row: selection.start_row + 1,
            start_col: selection.start_col + 1,
            ..selection
        };
        let table = DataTable { body, across, down };
        if !table.valid() {
            return Err(invalid());
        }
        self.check_content_edit(index, body)?;
        for at in [across, down].into_iter().flatten() {
            self.changing_cell(index, at)?;
            if selection.contains(at.0, at.1) {
                return Err(invalid());
            }
        }
        let sheet = &self.wb.sheets[index];
        if sheet.tables.iter().any(|t| ranges_intersect(t.range, body))
            || sheet
                .merged_cells
                .iter()
                .any(|m| ranges_intersect(*m, body))
            || sheet
                .cells
                .busy()
                .any(|(_, x)| x.array_range.is_some_and(|m| ranges_intersect(m, body)))
            || table.positions().any(|at| {
                sheet
                    .cells
                    .get(&table.source(at))
                    .is_none_or(|cell| cell.formula.is_none())
                    || sheet
                        .cells
                        .get(&at)
                        .is_some_and(|c| !c.value.is_empty() || c.formula.is_some())
            })
        {
            return Err(invalid());
        }
        let mut trial = self.simulation();
        let first = (body.start_row, body.start_col);
        let page = &mut trial.wb.sheets[index];
        set_value(page, first, V::Empty);
        table.attach(page.cells.get_mut(&first).ok_or_else(invalid)?);
        let report = trial.calculate_now(None)?;
        if report.timed_out
            || table
                .positions()
                .any(|(r, c)| !report.evaluated_coords.contains(&(index, r, c)))
        {
            return Err(invalid());
        }
        self.install_analysis(trial, report)
    }

    // A fully calculated sheet, including its chart, is one undo step.
    fn install_analysis(&mut self, trial: Self, report: crate::RecalcReport) -> Result<()> {
        if report.timed_out || trial.total_cells() > trial.wb.max_cells() {
            return Err(invalid());
        }
        self.push_undo_checkpoint();
        self.wb = trial.wb;
        self.recalc = report;
        Ok(())
    }

    /// Secant steps near the current input, then an expanding search and
    /// bisection if the slope vanishes, a trial fails, or a step overshoots.
    /// None means no verified numeric solution within the iteration budget.
    pub fn goal_seek(
        &self,
        index: usize,
        formula: Address,
        target: f64,
        changing: Address,
    ) -> Result<Option<GoalSolution>> {
        self.ensure_editable()?;
        self.changing_cell(index, changing)?;
        self.check_coords(index, formula.0, formula.1)?;
        let sheet = &self.wb.sheets[index];
        if !target.is_finite()
            || sheet
                .cells
                .get(&formula)
                .is_none_or(|c| c.formula.is_none())
        {
            return Err(invalid());
        }
        let initial = match sheet.cells.get(&changing).map(|c| &c.value) {
            None | Some(V::Empty) => 0.,
            Some(V::Number(n)) if n.is_finite() => *n,
            _ => return Err(invalid()),
        };
        let mut trial = self.simulation();
        let mut deadline =
            super::MonotonicDeadline::start(self.clock.as_ref(), self.eval_limits.max_duration)?;
        let mut points: Vec<(f64, f64)> = Vec::new();
        let step = (initial.abs() * 0.01).max(1.);
        let mut x = initial;
        let mut expand = 0;
        for iterations in 1..=100 {
            if deadline.check_expired()? || trial.eval_limits.max_steps == 0 {
                break;
            }
            set_value(&mut trial.wb.sheets[index], changing, V::Number(x));
            let report = trial.calculate_now(None)?;
            trial.eval_limits.max_steps = trial
                .eval_limits
                .max_steps
                .saturating_sub(report.steps_used.max(1));
            let coord = (index, formula.0, formula.1);
            if report.timed_out
                || report.old_results.contains_key(&coord)
                || !report.evaluated_coords.contains(&coord)
            {
                break;
            }
            let y = trial.wb.sheets[index]
                .cells
                .get(&formula)
                .and_then(|c| match c.value {
                    V::Number(n) => Some(n),
                    _ => None,
                });
            if let Some(result) = y.filter(|y| (*y - target).is_finite()) {
                let error = result - target;
                if error.abs() <= 1e-9 * target.abs().max(1.) {
                    return Ok(Some(GoalSolution {
                        input: x,
                        result,
                        iterations,
                        sheet: index,
                        changing,
                        revision: self.revision,
                    }));
                }
                points.push((x, error));
            }
            let mut ordered = points.clone();
            ordered.sort_by(|a, b| a.0.total_cmp(&b.0));
            let bracket = ordered
                .windows(2)
                .filter(|p| p[0].1.signum() != p[1].1.signum())
                .min_by(|a, b| (a[1].0 - a[0].0).total_cmp(&(b[1].0 - b[0].0)));
            let mut next = match points.as_slice() {
                [.., (a, u), (b, v)] if u != v => *b - *v * (*b - *a) / (*v - *u),
                _ => f64::NAN,
            };
            if let Some(pair) = bracket {
                let (lo, hi) = (pair[0].0, pair[1].0);
                let margin = (hi - lo) * 0.05;
                if !next.is_finite() || next <= lo + margin || next >= hi - margin {
                    next = lo * 0.5 + hi * 0.5;
                }
                if next == lo || next == hi {
                    break;
                }
            } else if !next.is_finite() || points.iter().any(|p| p.0 == next) || y.is_none() {
                let distance = step * 2f64.powi(expand / 2);
                next = initial + if expand % 2 == 0 { distance } else { -distance };
                expand += 1;
            }
            if !next.is_finite() {
                break;
            }
            x = next;
        }
        Ok(None)
    }

    /// Dropping the preview (Cancel) does not change even the redo history.
    pub fn accept_goal(&mut self, solution: GoalSolution) -> Result<()> {
        if solution.revision != self.revision || !solution.input.is_finite() {
            return Err(invalid());
        }
        self.ensure_editable()?;
        self.changing_cell(solution.sheet, solution.changing)?;
        self.apply_inputs(solution.sheet, |sheet| {
            set_value(sheet, solution.changing, V::Number(solution.input));
        })
    }

    // Track the actual changed cells for undo, even in a large workbook.
    // A user-requested analysis refreshes the result in manual mode too.
    fn apply_inputs(&mut self, index: usize, change: impl FnOnce(&mut Sheet)) -> Result<()> {
        let previous = self.force_calculation;
        self.force_calculation = true;
        let result = self.edit_cells(ArrayBudgetProjection::None, |wb| {
            change(&mut wb.sheets[index])
        });
        self.force_calculation = previous;
        result.map(|_| ())
    }

    fn validate_scenario(&self, index: usize, s: &Scenario) -> Result<()> {
        self.ensure_editable()?;
        self.check_permission(index, SheetPermission::Scenarios)?;
        if s.name.trim().is_empty()
            || s.name.encode_utf16().count() > 32
            || s.comment.encode_utf16().count() > 255
            || !(1..=32).contains(&s.inputs.len())
        {
            return Err(invalid());
        }
        let mut seen = BTreeSet::new();
        for (at, val) in &s.inputs {
            if !seen.insert(*at) {
                return Err(invalid());
            }
            self.changing_cell(index, *at)?;
            check_text_length(val)?;
        }
        Ok(())
    }

    pub fn save_scenario(
        &mut self,
        index: usize,
        replace: Option<usize>,
        scenario: Scenario,
    ) -> Result<()> {
        self.validate_scenario(index, &scenario)?;
        let list = &self.wb.sheets[index].scenarios;
        if replace.is_some_and(|i| i >= list.len())
            || list.iter().enumerate().any(|(i, s)| {
                Some(i) != replace && s.name.to_lowercase() == scenario.name.to_lowercase()
            })
        {
            return Err(invalid());
        }
        self.push_undo_checkpoint();
        let list = &mut self.wb.sheets[index].scenarios;
        if let Some(i) = replace {
            list[i] = scenario;
        } else {
            list.push(scenario);
        }
        Ok(())
    }

    pub fn delete_scenario(&mut self, index: usize, which: usize) -> Result<()> {
        self.ensure_editable()?;
        self.check_permission(index, SheetPermission::Scenarios)?;
        if which >= self.wb.sheets[index].scenarios.len() {
            return Err(invalid());
        }
        self.push_undo_checkpoint();
        self.wb.sheets[index].scenarios.remove(which);
        Ok(())
    }

    pub fn apply_scenario(&mut self, index: usize, which: usize) -> Result<()> {
        self.check_coords(index, 0, 0)?;
        let s = self.wb.sheets[index]
            .scenarios
            .get(which)
            .ok_or_else(invalid)?
            .clone();
        self.validate_scenario(index, &s)?;
        self.apply_inputs(index, |sheet| s.apply(sheet))
    }

    fn heading(&mut self) -> usize {
        let mut style = CellStyle::default();
        style.font.bold = true;
        style.font.theme_text = false;
        style.font.color = Color::from_hex("007777");
        self.intern_style(style)
    }

    pub fn scenario_summary(
        &mut self,
        index: usize,
        results: &[Address],
        rtl: bool,
    ) -> Result<usize> {
        self.check_coords(index, 0, 0)?;
        let label = |en: &str, ar: &str| if rtl { ar.to_owned() } else { en.to_owned() };
        let title = label("Scenario Summary", "ملخص السيناريوهات");
        let mut out = self.report_sheet(&title, rtl)?;
        let scenarios = &self.wb.sheets[index].scenarios;
        if scenarios.is_empty() || scenarios.len() > 256 || results.len() > 256 {
            return Err(invalid());
        }
        let mut changing = BTreeSet::new();
        for s in scenarios {
            self.validate_scenario(index, s)?;
            changing.extend(s.inputs.iter().map(|v| v.0));
        }
        for &(r, c) in results {
            self.check_coords(index, r, c)?;
        }
        if (changing.len() + results.len() + 5) * (scenarios.len() + 2) > 50000 {
            return Err(invalid());
        }
        let mut staged = self.simulation();
        let bold = staged.heading();
        out.default_col_width_px = 168.;
        let divider = 3 + changing.len() as u32;
        put(&mut out, 0, 0, V::text(title), bold);
        put(&mut out, 1, 0, V::text(label("Comment", "التعليق")), bold);
        put(
            &mut out,
            2,
            0,
            V::text(label("Changing cells", "الخلايا المتغيرة")),
            bold,
        );
        put(
            &mut out,
            divider,
            0,
            V::text(label("Result cells", "خلايا النتائج")),
            bold,
        );
        let rows: Vec<_> = changing
            .into_iter()
            .enumerate()
            .map(|(i, p)| (3 + i as u32, p))
            .chain(
                results
                    .iter()
                    .enumerate()
                    .map(|(i, &p)| (divider + 1 + i as u32, p)),
            )
            .collect();
        for &(r, at) in &rows {
            put(&mut out, r, 0, V::text(a1(at)), 0);
        }
        let mut deadline =
            super::MonotonicDeadline::start(self.clock.as_ref(), self.eval_limits.max_duration)?;
        let mut steps = self.eval_limits.max_steps;
        for (i, scenario) in std::iter::once(None)
            .chain(scenarios.iter().map(Some))
            .enumerate()
        {
            if deadline.check_expired()? || steps == 0 {
                return Err(invalid());
            }
            let mut trial = self.simulation();
            trial.eval_limits.max_steps = steps;
            let c = i as u32 + 1;
            if let Some(s) = scenario {
                s.apply(&mut trial.wb.sheets[index]);
                put(&mut out, 0, c, V::text(s.name.clone()), bold);
                put(&mut out, 1, c, V::text(s.comment.clone()), 0);
            } else {
                put(
                    &mut out,
                    0,
                    c,
                    V::text(label("Current values", "القيم الحالية")),
                    bold,
                );
            }
            let report = trial.calculate_now(None)?;
            steps = steps.saturating_sub(report.steps_used.max(1));
            if report.timed_out {
                return Err(invalid());
            }
            // A table can also show an error that is no result, and no formula reads it there.
            let cells: Vec<Address> = rows.iter().map(|&(_, at)| at).collect();
            if crate::formula::lacks_result(&trial.wb, index, &cells) {
                return Err(invalid());
            }
            for &(r, at) in &rows {
                let coord = (index, at.0, at.1);
                if report.old_results.contains_key(&coord)
                    || report.unsupported_coords.contains(&coord)
                {
                    return Err(invalid());
                }
                if let Some(cell) = trial.wb.sheets[index].cells.get(&at) {
                    put(&mut out, r, c, cell.value.clone(), cell.style_id);
                }
            }
        }
        let dest = staged.wb.sheets.len();
        staged.wb.sheets.push(out);
        self.install_analysis(staged, self.recalc.clone())?;
        Ok(dest)
    }

    pub fn forecast_sheet(&mut self, index: usize, spec: Forecast, rtl: bool) -> Result<usize> {
        let title = if rtl { "التنبؤ" } else { "Forecast" };
        let mut out = self.report_sheet(title, rtl)?;
        let series = |a: MergedRange| -> Result<Vec<Address>> {
            self.check_coords(index, a.end_row, a.end_col)?;
            let h = a.end_row.checked_sub(a.start_row).ok_or_else(invalid)?;
            let w = a.end_col.checked_sub(a.start_col).ok_or_else(invalid)?;
            if (h != 0 && w != 0) || !(2..4096).contains(&h.max(w)) {
                return Err(invalid());
            }
            Ok((0..=h.max(w))
                .map(|i| (a.start_row + i.min(h), a.start_col + i.min(w)))
                .collect())
        };
        let times = series(spec.timeline)?;
        let values = series(spec.values)?;
        let n = times.len();
        if n != values.len()
            || !(spec.confidence > 0. && spec.confidence < 1.)
            || !spec.end.is_finite()
            || spec.seasonality.is_some_and(|s| s as usize > n / 2)
        {
            return Err(invalid());
        }
        let s = &self.wb.sheets[index];
        let number = |p: &Address| match s.cells.get(p).map(|c| &c.value) {
            Some(V::Number(v)) if v.is_finite() => Ok(*v),
            _ => Err(invalid()),
        };
        let x = times.iter().map(number).collect::<Result<Vec<_>>>()?;
        let step = x[1] - x[0];
        let horizon = (spec.end - x[n - 1]) / step;
        if !step.is_finite()
            || step <= 0.
            || x.windows(2)
                .any(|p| ((p[1] - p[0]) / step - 1.).abs() > 1e-7)
            || !(1. - 1e-8..4097. - n as f64).contains(&horizon)
        {
            return Err(invalid());
        }
        let last = n as u32 + (horizon + 1e-8).floor() as u32;
        let mut staged = self.simulation();
        let bold = staged.heading();
        out.default_col_width_px = 150.;
        let labels = if rtl {
            [
                "الزمن",
                "القيم الفعلية",
                "التنبؤ",
                "الحد الأدنى",
                "الحد الأعلى",
            ]
        } else {
            [
                "Timeline",
                "Actual",
                "Forecast",
                "Lower bound",
                "Upper bound",
            ]
        };
        for (i, name) in labels.into_iter().enumerate() {
            put(&mut out, 0, i as u32, V::text(name), bold);
        }
        let prefix = format_sheet_qualifier(&s.name);
        for (i, (t, v)) in times.iter().zip(&values).enumerate() {
            number(v)?;
            for (c, p) in [(0, t), (1, v)] {
                formula(
                    &mut out,
                    i as u32 + 1,
                    c,
                    format!("{prefix}{}", a1(*p)),
                    s.cells[p].style_id,
                );
            }
        }
        let time_style = s.cells[&times[0]].style_id;
        let style = s.cells[&values[0]].style_id;
        let start = n + 1;
        let history = format!("$B$2:$B${start},$A$2:$A${start}");
        formula(&mut out, n as u32, 2, format!("B{start}"), style);
        for r in n as u32 + 1..=last {
            let i = r + 1;
            formula(&mut out, r, 0, format!("A{r}+($A$3-$A$2)"), time_style);
            let level = spec.confidence;
            let (prediction, width) = if let Some(season) = spec.seasonality {
                (
                    format!("FORECAST.ETS(A{i},{history},{season})"),
                    format!("FORECAST.ETS.CONFINT(A{i},{history},{level},{season})"),
                )
            } else {
                let xs = format!("$A$2:$A${start}");
                let leverage = format!("1+1/{n}+(A{i}-AVERAGE({xs}))^2/DEVSQ({xs})");
                (
                    format!("FORECAST.LINEAR(A{i},{history})"),
                    format!("T.INV.2T(1-{level},{n}-2)*STEYX({history})*SQRT({leverage})"),
                )
            };
            formula(&mut out, r, 2, prediction, style);
            formula(&mut out, r, 3, format!("C{i}-{width}"), style);
            formula(&mut out, r, 4, format!("C{i}+(C{i}-D{i})"), style);
        }
        let dest = staged.wb.sheets.len();
        staged.wb.sheets.push(out);
        let report = staged.calculate_now(None)?;
        let sheet = &staged.wb.sheets[dest];
        let complete = (n as u32 + 1..=last).all(|r| {
            (2..=4).all(|c| matches!(sheet.cells[&(r, c)].value, V::Number(v) if v.is_finite()))
        });
        if report.timed_out || !complete {
            return Err(invalid());
        }
        staged.insert_chart(dest, MergedRange::clamped(0, 0, last, 4), ChartKind::Line)?;
        if let Some(chart) = staged.wb.sheets[dest].charts.first_mut() {
            chart.title = Some(title.to_owned());
        }
        self.install_analysis(staged, report)?;
        Ok(dest)
    }
}

fn put(sheet: &mut Sheet, r: u32, c: u32, value: V, style_id: usize) {
    sheet.set_cell(
        r,
        c,
        Cell {
            value,
            style_id,
            ..Default::default()
        },
    );
}

fn formula(sheet: &mut Sheet, r: u32, c: u32, text: String, style_id: usize) {
    sheet.set_cell(
        r,
        c,
        Cell {
            formula: Some(text.into()),
            style_id,
            ..Default::default()
        },
    );
}
