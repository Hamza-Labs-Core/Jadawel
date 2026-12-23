// SPDX-License-Identifier: MPL-2.0
//! Results that fill the cells around their formula. Before anything changes, those cells
//! are emptied ([`retract`]), so an edit only sees what somebody typed. The recalculation
//! fills them again: around new content, moved rows and other results.
use super::arrays::{is_total, same_name, takes_whole};
use super::*;
use crate::model::{MergedRange, Sheet, Spill};
use std::collections::BTreeMap;

/// How often a workbook is worked out again because a result changed its size.
const MAX_PASSES: usize = 12;
/// How many cells may be in doubt because of one formula.
const MAX_IN_DOUBT: u32 = 100_000;
/// The rows and columns that a function may fill if nobody knows what it was told.
const ANY_SIZE: (u32, u32) = (1000, 100);
/// From this pass on, a result that still changes its size is not shown.
const SETTLED_AFTER: usize = 8;

fn intersect(a: MergedRange, b: MergedRange) -> bool {
    a.start_row <= b.end_row
        && a.end_row >= b.start_row
        && a.start_col <= b.end_col
        && a.end_col >= b.start_col
}

/// Empty the cells of one result and return what was in them, row by row. The cell with
/// the formula keeps its value.
fn take(sheet: &mut Sheet, at: (u32, u32), range: MergedRange) -> Vec<CellValue> {
    let mut values = Vec::new();
    for row in range.start_row..=range.end_row {
        for col in range.start_col..=range.end_col {
            if (row, col) == at {
                values.push(
                    sheet
                        .get_cell(row, col)
                        .map(|c| c.value.clone())
                        .unwrap_or_default(),
                );
                continue;
            }
            let Some(cell) = sheet.cells.get_mut(&(row, col)) else {
                values.push(CellValue::Empty);
                continue;
            };
            if cell.formula.is_some() {
                values.push(cell.value.clone());
                continue;
            }
            values.push(std::mem::take(&mut cell.value));
            if *cell == Cell::default() {
                sheet.cells.remove(&(row, col));
            }
        }
    }
    values
}

fn put(sheet: &mut Sheet, at: (u32, u32), range: MergedRange, values: &[CellValue]) {
    let mut values = values.iter();
    for row in range.start_row..=range.end_row {
        for col in range.start_col..=range.end_col {
            let Some(value) = values.next() else {
                return;
            };
            if (row, col) == at || value.is_empty() {
                continue;
            }
            match sheet.get_cell_mut(row, col) {
                Some(cell) => cell.value = value.clone(),
                None => {
                    let style_id = sheet.empty_style(row, col).unwrap_or(0);
                    sheet.set_cell(
                        row,
                        col,
                        Cell {
                            value: value.clone(),
                            style_id,
                            ..Cell::default()
                        },
                    );
                }
            }
        }
    }
}

fn update_extents(sheet: &mut Sheet) {
    sheet.max_row = sheet.cells.keys().map(|&(r, _)| r).max().unwrap_or(0);
    sheet.max_col = sheet.cells.keys().map(|&(_, c)| c).max().unwrap_or(0);
}

/// Take all results back into their formulas.
pub(crate) fn retract(wb: &mut Workbook) {
    // Only a damaged file has claims on more cells than a workbook can have here.
    let mut room = crate::edit::MAX_EDIT_WORKBOOK_CELLS;
    for sheet in &mut wb.sheets {
        let out: Vec<((u32, u32), MergedRange)> = sheet
            .cells
            .iter()
            .filter(|(_, cell)| cell.formula.is_some() && cell.spill.is_some())
            .filter_map(|(&at, cell)| Some((at, cell.array_range?)))
            .collect();
        if out.is_empty() {
            continue;
        }
        for (at, range) in out {
            // A damaged file can say anything here.
            let range = MergedRange {
                start_row: at.0,
                start_col: at.1,
                end_row: range.end_row.max(at.0),
                end_col: range.end_col.max(at.1),
            };
            let rows = range.end_row - range.start_row + 1;
            let cols = range.end_col - range.start_col + 1;
            // Too large to work out here. It keeps the results of the file.
            let size = (rows as usize).saturating_mul(cols as usize);
            if size > crate::edit::MAX_RANGE_EDIT_CELLS.min(room) {
                continue;
            }
            room -= size;
            let spill = Spill {
                rows,
                cols,
                values: take(sheet, at, range),
                out: true,
            };
            if let Some(cell) = sheet.cells.get_mut(&at) {
                cell.array_range = None;
                cell.spill = Some(Arc::new(spill));
            }
        }
        update_extents(sheet);
    }
}

/// Undo [`retract`] on a workbook that did not change since.
pub(crate) fn put_back(wb: &mut Workbook) {
    for sheet in &mut wb.sheets {
        let taken: Vec<((u32, u32), Arc<Spill>)> = sheet
            .cells
            .iter()
            .filter_map(|(&at, cell)| Some((at, cell.spill.clone().filter(|s| s.out)?)))
            .collect();
        for (at, spill) in taken {
            let range = spill.range(at);
            put(sheet, at, range, &spill.values);
            if let Some(cell) = sheet.cells.get_mut(&at) {
                cell.array_range = Some(range);
                cell.spill = Some(Arc::default());
            }
        }
    }
}

struct Held {
    /// The size that the other formulas are told before this one is worked out.
    expected: (u32, u32),
    /// The size that it had in this pass.
    found: Option<(u32, u32)>,
    /// The cells that it fills now.
    now: Option<MergedRange>,
    /// What it was before, for a formula that cannot be worked out here.
    saved: Arc<Spill>,
    /// `saved` was worked out here and is not the result of the file.
    worked_out: bool,
    /// Nothing but this can come out.
    forced: Option<CellError>,
    /// Whether `saved` is still needed after this.
    unseen: bool,
    /// The cells that it may fill in Excel, while nobody knows what comes out.
    in_doubt: Option<MergedRange>,
}

/// The formulas that fill other cells, while a workbook is worked out.
#[derive(Default)]
pub(super) struct Spills {
    held: BTreeMap<CellCoord, Held>,
    /// Older array formulas, which own their cells.
    fixed: Vec<(usize, MergedRange)>,
    /// Cells that may still be added.
    room: usize,
    /// A result over a result of a formula further up has to give way next time.
    again: bool,
    /// Whether the last formula left other values around it than before.
    pub(super) touched: bool,
}

impl Spills {
    fn of(wb: &Workbook) -> Self {
        let mut out = Self::default();
        let mut cells = 0;
        for (index, sheet) in wb.sheets.iter().enumerate() {
            cells += sheet.cells.len();
            for (&(row, col), cell) in &sheet.cells {
                if cell.formula.is_none() {
                    continue;
                }
                match &cell.spill {
                    Some(saved) if cell.array_range.is_none() => {
                        out.held.insert(
                            (index, row, col),
                            Held {
                                expected: (saved.rows.max(1), saved.cols.max(1)),
                                found: None,
                                now: None,
                                saved: saved.clone(),
                                worked_out: cell.worked_out.0,
                                forced: None,
                                unseen: false,
                                in_doubt: None,
                            },
                        );
                    }
                    _ => out
                        .fixed
                        .extend(cell.array_range.map(|range| (index, range))),
                }
            }
        }
        out.room = crate::edit::MAX_EDIT_WORKBOOK_CELLS.saturating_sub(cells);
        out
    }

    pub(super) fn is_circular(&mut self, at: CellCoord) {
        if let Some(held) = self.held.get_mut(&at) {
            held.found = Some((1, 1));
        }
    }

    pub(super) fn holds(&self, at: CellCoord) -> bool {
        self.held.contains_key(&at)
    }

    /// Where results are expected, and the formula of each.
    pub(super) fn expected(&self) -> Vec<(RangeKey, CellCoord)> {
        self.held
            .iter()
            .filter(|(_, held)| held.forced.is_none() && held.expected != (1, 1))
            .map(|(&at, held)| {
                let (sheet, row, col) = at;
                let (rows, cols) = held.expected;
                ((sheet, row, col, row + rows - 1, col + cols - 1), at)
            })
            .collect()
    }

    /// Empty the cells around one formula, or all of them.
    fn withdraw(&mut self, wb: &mut Workbook, only: Option<CellCoord>) -> Vec<CellValue> {
        let mut last = Vec::new();
        let mut sheets = BTreeSet::new();
        for (&at, held) in &mut self.held {
            if only.is_some_and(|only| only != at) {
                continue;
            }
            let Some((range, sheet)) = held.now.take().zip(wb.sheets.get_mut(at.0)) else {
                continue;
            };
            let before = sheet.cells.len();
            last = take(sheet, (at.1, at.2), range);
            self.room += before - sheet.cells.len();
            if let Some(cell) = sheet.cells.get_mut(&(at.1, at.2)) {
                cell.array_range = None;
            }
            sheets.insert(at.0);
        }
        if only.is_none() {
            for index in sheets {
                update_extents(&mut wb.sheets[index]);
            }
        }
        last
    }

    /// Prepare the next pass. Returns whether there has to be one.
    fn next(&mut self, circular: &BTreeSet<CellCoord>, pass: usize) -> bool {
        let mut again = std::mem::take(&mut self.again);
        for (at, held) in &mut self.held {
            // It needs the cells that it would fill.
            if held.expected != (1, 1) && circular.contains(at) {
                held.forced = Some(match held.in_doubt {
                    Some(_) => CellError::Unknown,
                    None => CellError::Circular,
                });
            }
            let Some(found) = held.found else {
                continue;
            };
            if found != held.expected {
                held.expected = found;
                again = true;
                if pass >= SETTLED_AFTER && held.forced.is_none() {
                    held.forced = Some(CellError::Spill);
                    held.expected = (1, 1);
                }
            }
        }
        again
    }

    /// Keep what the cells need after this.
    fn finish(self, wb: &mut Workbook) {
        for ((sheet, row, col), held) in self.held {
            if let Some(cell) = wb
                .sheets
                .get_mut(sheet)
                .and_then(|s| s.get_cell_mut(row, col))
            {
                cell.spill = Some(if held.unseen {
                    Arc::new(Spill {
                        out: false,
                        ..(*held.saved).clone()
                    })
                } else {
                    Arc::default()
                });
            }
        }
    }
}

/// Run `pass` until every result has the size that the others were told.
pub(super) fn settle(
    wb: &mut Workbook,
    limits: &EvalLimits,
    deadline: &mut MonotonicDeadline<'_>,
    mut pass: impl FnMut(
        &mut Workbook,
        &EvalLimits,
        &mut MonotonicDeadline<'_>,
        &mut Spills,
    ) -> Result<RecalcReport>,
) -> Result<RecalcReport> {
    retract(wb);
    let mut spills = Spills::of(wb);
    if spills.held.is_empty() {
        return pass(wb, limits, deadline, &mut spills);
    }
    let formulas: Vec<(CellCoord, Original)> = wb
        .sheets
        .iter()
        .enumerate()
        .flat_map(|(index, sheet)| {
            let cells = sheet.cells.iter();
            cells
                .filter(|(_, cell)| cell.formula.is_some())
                .map(move |(&(row, col), cell)| ((index, row, col), Original::of(cell)))
        })
        .collect();
    let restore = |wb: &mut Workbook| {
        for ((sheet, row, col), original) in &formulas {
            if let Some(cell) = wb.sheets[*sheet].get_cell_mut(*row, *col) {
                original.put_back(cell);
            }
        }
    };
    let mut steps = 0usize;
    for number in 1.. {
        let result = pass(wb, limits, deadline, &mut spills);
        let mut report = match result {
            Ok(report) => report,
            Err(error) => {
                spills.withdraw(wb, None);
                restore(wb);
                put_back(wb);
                return Err(error);
            }
        };
        steps = steps.saturating_add(report.steps_used);
        report.steps_used = steps;
        if report.timed_out || number >= MAX_PASSES || !spills.next(&report.circular_coords, number)
        {
            let circular = spills.held.iter();
            report.circular_coords.extend(
                circular
                    .filter(|(_, held)| held.forced == Some(CellError::Circular))
                    .map(|(&at, _)| at),
            );
            report.circular_cells = report.circular_coords.len();
            spills.leave_the_rest(wb);
            spills.finish(wb);
            return Ok(report);
        }
        spills.withdraw(wb, None);
        restore(wb);
        for held in spills.held.values_mut() {
            held.found = None;
            held.unseen = false;
        }
    }
    unreachable!("the loop only ends with a result")
}

impl Spills {
    /// Formulas that nobody came to keep the result that they had.
    fn leave_the_rest(&mut self, wb: &mut Workbook) {
        let rest: Vec<CellCoord> = self
            .held
            .iter()
            .filter(|(_, held)| held.found.is_none())
            .map(|(&at, _)| at)
            .collect();
        for at in rest {
            let saved = self.held[&at].saved.clone();
            if saved.values.is_empty() {
                continue;
            }
            if self
                .blocked(wb, at, (saved.rows, saved.cols), &mut |_| false)
                .is_none()
            {
                self.fill(wb, at, (saved.rows, saved.cols), &saved.values);
            } else {
                self.keep(at);
            }
        }
    }

    fn keep(&mut self, at: CellCoord) {
        if let Some(held) = self.held.get_mut(&at) {
            held.unseen = true;
        }
    }

    fn fill(
        &mut self,
        wb: &mut Workbook,
        at: CellCoord,
        (rows, cols): (u32, u32),
        values: &[CellValue],
    ) {
        let (Some(sheet), Some(held)) = (wb.sheets.get_mut(at.0), self.held.get_mut(&at)) else {
            return;
        };
        let range = MergedRange {
            start_row: at.1,
            start_col: at.2,
            end_row: at.1 + rows - 1,
            end_col: at.2 + cols - 1,
        };
        let before = sheet.cells.len();
        put(sheet, (at.1, at.2), range, values);
        self.room = self.room.saturating_sub(sheet.cells.len() - before);
        if let Some(cell) = sheet.get_cell_mut(at.1, at.2) {
            cell.array_range = Some(range);
        }
        held.now = Some(range);
    }

    /// Why a result cannot be shown. `spend` counts the cells that are looked at, and
    /// says when that is too much.
    fn blocked(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        (rows, cols): (u32, u32),
        spend: &mut dyn FnMut(u64) -> bool,
    ) -> Option<CellError> {
        let (index, row, col) = at;
        if (rows, cols) == (1, 1) {
            return None;
        }
        if row + rows > MAX_EXCEL_ROWS || col + cols > MAX_EXCEL_COLS {
            return Some(CellError::Spill);
        }
        let range = MergedRange {
            start_row: row,
            start_col: col,
            end_row: row + rows - 1,
            end_col: col + cols - 1,
        };
        let sheet = wb.sheets.get(index)?;
        if sheet.merged_cells.iter().any(|&m| intersect(m, range))
            || sheet.tables.iter().any(|t| intersect(t.range, range))
            || self
                .fixed
                .iter()
                .any(|&(s, fixed)| s == index && intersect(fixed, range))
        {
            return Some(CellError::Spill);
        }
        let mut hit = false;
        let mut others = Vec::new();
        for (&other, held) in self.held.range((index, 0, 0)..=(index, u32::MAX, u32::MAX)) {
            if other != at && held.now.is_some_and(|now| intersect(now, range)) {
                others.push(other);
            }
        }
        for other in others {
            hit = true;
            // The one further up wins, whichever was worked out first.
            if other > at && !range.contains(other.1, other.2) {
                if let Some(held) = self.held.get_mut(&other) {
                    held.forced = Some(CellError::Spill);
                    self.again = true;
                }
            }
        }
        if hit {
            return Some(CellError::Spill);
        }
        let mut seen = 0;
        for (&(r, c), cell) in sheet.cells.range((row, 0)..=(range.end_row, u32::MAX)) {
            seen += 1;
            if seen % 4096 == 0 && spend(4096) {
                return Some(CellError::Limit);
            }
            if (r, c) != (row, col)
                && (range.start_col..=range.end_col).contains(&c)
                && (cell.formula.is_some() || !cell.value.is_empty())
            {
                return Some(CellError::Spill);
            }
        }
        if (rows as usize).saturating_mul(cols as usize) > self.room {
            return Some(CellError::Limit);
        }
        None
    }
}

/// The cells in a range that nobody typed anything into, without the one `at` its start.
fn empty_cells(
    wb: &Workbook,
    at: CellCoord,
    range: MergedRange,
) -> impl Iterator<Item = CellCoord> + '_ {
    let cells = (range.start_row..=range.end_row)
        .flat_map(move |row| (range.start_col..=range.end_col).map(move |col| (at.0, row, col)));
    cells.filter(move |&cell| {
        let known = wb.sheets.get(cell.0);
        let known = known.and_then(|sheet| sheet.get_cell(cell.1, cell.2));
        cell != at && known.is_none_or(|cell| cell.formula.is_none() && cell.value.is_empty())
    })
}

impl Spills {
    /// The most rows and columns that can come out of a formula, whatever is in the cells.
    fn most(
        &self,
        wb: &Workbook,
        at: CellCoord,
        expr: &Expr,
        names: &mut Vec<(String, (u32, u32))>,
        depth: usize,
    ) -> (u32, u32) {
        let both = |a: (u32, u32), b: (u32, u32)| (a.0.max(b.0), a.1.max(b.1));
        match expr {
            Expr::Array(grid) => (grid.size().0 as u32, grid.size().1 as u32),
            Expr::RangeRef {
                start_row,
                start_col,
                end_row,
                end_col,
                ..
            } => {
                let end = used_end(wb, *end_row, *end_col);
                (
                    end.0.saturating_sub(*start_row) + 1,
                    end.1.saturating_sub(*start_col) + 1,
                )
            }
            Expr::Spilled(cell) => {
                let Expr::CellRef { sheet, row, col } = &**cell else {
                    return ANY_SIZE;
                };
                let sheet = sheet
                    .as_ref()
                    .map_or(Some(at.0), |name| wb.sheet_index_by_name(name));
                let held = sheet.and_then(|sheet| self.held.get(&(sheet, *row, *col)));
                held.map_or((1, 1), |held| held.found.unwrap_or(held.expected))
            }
            Expr::Name(name) => {
                let known = names.iter().rev().find(|(n, _)| same_name(n, name));
                if let Some((_, size)) = known {
                    return *size;
                }
                match lines::definition(wb, at.0, name) {
                    Some(_) if depth >= 8 => ANY_SIZE,
                    Some((scope, def)) => {
                        let at = (scope, at.1, at.2);
                        self.most(wb, at, &def, &mut Vec::new(), depth + 1)
                    }
                    None => (1, 1),
                }
            }
            Expr::Unary { expr, .. } => self.most(wb, at, expr, names, depth),
            Expr::Binary { left, right, .. } => both(
                self.most(wb, at, left, names, depth),
                self.most(wb, at, right, names, depth),
            ),
            Expr::Call { name, args } => {
                if name == "LET" {
                    let known = names.len();
                    let mut last = (1, 1);
                    for pair in args.chunks(2) {
                        last = match pair {
                            [Expr::Name(name), value] => {
                                let size = self.most(wb, at, value, names, depth);
                                names.push((name.clone(), size));
                                size
                            }
                            [.., value] => self.most(wb, at, value, names, depth),
                            [] => last,
                        };
                    }
                    names.truncate(known);
                    return last;
                }
                if is_total(name) {
                    return (1, 1);
                }
                if matches!(name.as_str(), "SEQUENCE" | "RANDARRAY") {
                    let told = |index: usize, any: u32| match args.get(index) {
                        None | Some(Expr::Missing) => 1,
                        Some(Expr::Number(n)) => *n as u32,
                        Some(_) => any,
                    };
                    return (told(0, ANY_SIZE.0), told(1, ANY_SIZE.1));
                }
                let mut sizes = Vec::with_capacity(args.len());
                for (index, arg) in args.iter().enumerate() {
                    if name == "INDEX" || !takes_whole(name, index) {
                        sizes.push(self.most(wb, at, arg, names, depth));
                    }
                }
                let most = sizes.iter().copied().fold((1, 1), both);
                let sum = |size: fn(&(u32, u32)) -> u32| {
                    sizes.iter().map(size).fold(0, u32::saturating_add)
                };
                match name.as_str() {
                    "TRANSPOSE" => (most.1, most.0),
                    "VSTACK" => (sum(|size| size.0), most.1),
                    "HSTACK" => (most.0, sum(|size| size.1)),
                    "TOCOL" => (sum(|size| size.0.saturating_mul(size.1)), 1),
                    "TOROW" => (1, sum(|size| size.0.saturating_mul(size.1))),
                    _ => most,
                }
            }
            _ => (1, 1),
        }
    }
}

impl EvalCtx<'_, '_> {
    /// Work out a formula that fills other cells, and fill them. Returns the value of its
    /// own cell.
    pub(super) fn eval_spill(
        &mut self,
        wb: &mut Workbook,
        at: CellCoord,
        expr: &Expr,
        spills: &mut Spills,
    ) -> CellValue {
        spills.touched = false;
        let before = spills.withdraw(wb, Some(at));
        let doubted = self.no_doubt(wb, at, spills);
        let Some(held) = spills.held.get_mut(&at) else {
            return CellValue::Empty;
        };
        if let Some(error) = held.forced {
            held.found = Some((1, 1));
            self.unsupported |= error == CellError::Unknown;
            return CellValue::Error(error);
        }
        let mut grid = self.grid(wb, at, expr);
        self.unsupported |= unknown(&grid.first());
        if self.deadline.clock_error().is_some() {
            return CellValue::Empty;
        }
        let Some(held) = spills.held.get_mut(&at) else {
            return CellValue::Empty;
        };
        let saved = held.saved.clone();
        let has_none = self.limit_hit || self.unsupported;
        let is_saved = !saved.values.is_empty() && has_none && (self.ran_out() || !held.worked_out);
        if has_none && !is_saved {
            let area = self.in_doubt(wb, at, expr, spills, grid.size());
            spills.touched = before.len() > 1 || doubted != area;
            return self.without_result(grid.first());
        }
        if is_saved {
            let (rows, cols) = (saved.rows as usize, saved.cols as usize);
            grid = Grid::new(rows, cols, saved.values.clone());
        } else {
            // A blank cell that is passed on is 0, as it is in Excel.
            for value in &mut grid.cells {
                if value.is_empty() {
                    *value = CellValue::Number(0.);
                }
            }
            if grid.cells != saved.values {
                let sheet = wb.sheets.get_mut(at.0);
                if let Some(cell) = sheet.and_then(|sheet| sheet.get_cell_mut(at.1, at.2)) {
                    cell.worked_out = WorkedOut(true);
                }
            }
        }
        let size = (grid.size().0 as u32, grid.size().1 as u32);
        let blocked = spills.blocked(wb, at, size, &mut |work| self.charge_work(work).is_some());
        if let Some(error) = blocked {
            if error == CellError::Limit {
                let _ = self.hit_limit();
            }
            if is_saved {
                spills.keep(at);
            }
            if let Some(held) = spills.held.get_mut(&at) {
                held.found = Some((1, 1));
            }
            spills.touched = before.len() > 1 || doubted.is_some();
            return self.own(wb, at, CellValue::Error(error), is_saved);
        }
        if let Some(held) = spills.held.get_mut(&at) {
            held.found = Some(size);
        }
        spills.touched = doubted.is_some()
            || before.get(1..).unwrap_or_default() != grid.cells.get(1..).unwrap_or_default();
        let first = grid.first();
        if grid.cells.len() > 1 {
            spills.fill(wb, at, size, &grid.cells);
        }
        self.own(wb, at, first, is_saved)
    }

    /// The cells that a formula without a result may fill in Excel look empty here. What
    /// reads them has no result either.
    fn in_doubt(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &Expr,
        spills: &mut Spills,
        (rows, cols): (usize, usize),
    ) -> Option<MergedRange> {
        let most = spills.most(wb, at, expr, &mut Vec::new(), 0);
        let held = spills.held.get_mut(&at)?;
        let cols = most.1.max(cols as u32).max(held.saved.cols);
        let cols = cols.clamp(1, MAX_EXCEL_COLS - at.2);
        let rows = most.0.max(rows as u32).max(held.saved.rows);
        let rows = rows.clamp(1, (MAX_EXCEL_ROWS - at.1).min(MAX_IN_DOUBT / cols));
        held.found = Some((rows, cols));
        held.in_doubt = ((rows, cols) != (1, 1)).then_some(MergedRange {
            start_row: at.1,
            start_col: at.2,
            end_row: at.1 + rows - 1,
            end_col: at.2 + cols - 1,
        });
        let range = held.in_doubt?;
        if self
            .charge_work(u64::from(rows) * u64::from(cols))
            .is_some()
        {
            return None;
        }
        for cell in empty_cells(wb, at, range) {
            if self.limit_hit {
                self.limit_coords.insert(cell);
            } else {
                self.unknown_coords.insert(cell);
            }
        }
        Some(range)
    }

    /// Forget the cells of [`Self::in_doubt`].
    fn no_doubt(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        spills: &mut Spills,
    ) -> Option<MergedRange> {
        let held = spills.held.get_mut(&at)?;
        // Those of an earlier pass are forgotten already.
        let range = held.in_doubt.take().filter(|_| held.found.is_some())?;
        for cell in empty_cells(wb, at, range) {
            self.limit_coords.remove(&cell);
            self.unknown_coords.remove(&cell);
        }
        Some(range)
    }

    /// The caller leaves a cell alone whose formula cannot be worked out, so a saved
    /// result has to be in there already.
    fn own(&self, wb: &mut Workbook, at: CellCoord, value: CellValue, is_saved: bool) -> CellValue {
        if is_saved {
            if let Some(cell) = wb
                .sheets
                .get_mut(at.0)
                .and_then(|sheet| sheet.get_cell_mut(at.1, at.2))
            {
                cell.value = value.clone();
            }
        }
        value
    }
}
