// SPDX-License-Identifier: MPL-2.0
//! Results that fill the cells around their formula. Before anything changes, those cells
//! are emptied ([`retract`]), so an edit only sees what somebody typed. The recalculation
//! fills them again: around new content, moved rows and other results.
use super::arrays::{is_total, same_name, takes_whole};
use super::moving::Moving;
use super::sparse::used_sheet_end;
use super::*;
use crate::model::{MergedRange, Sheet, Spill};
use std::collections::BTreeMap;

/// How often a workbook is worked out again because a result changed its size.
const MAX_PASSES: usize = 12;
/// How many cells may be in doubt because of one formula.
const MAX_IN_DOUBT: u32 = 100_000;
/// The rows and columns that a function may fill if nobody knows what it was told.
const ANY_SIZE: (u32, u32) = (1000, 100);
/// Functions that are told a size, or take one from a text.
const ANY: &[&str] = &[
    "EXPAND",
    "INDIRECT",
    "MAKEARRAY",
    "MUNIT",
    "OFFSET",
    "FILTERXML",
    "TEXTSPLIT",
    "WRAPCOLS",
    "WRAPROWS",
];
/// From this pass on, a result that still changes its size is not shown.
const SETTLED_AFTER: usize = 8;

fn intersect(a: MergedRange, b: MergedRange) -> bool {
    a.start_row <= b.end_row
        && a.end_row >= b.start_row
        && a.start_col <= b.end_col
        && a.end_col >= b.start_col
}

/// Empty the cells of one result and return what was in them, row by row. The cell with
/// the formula keeps its value. If it `removes` cells, those go that [`put`] makes again just
/// as they were.
fn take(sheet: &mut Sheet, at: (u32, u32), range: MergedRange, removes: bool) -> Vec<CellValue> {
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
            let value = std::mem::take(&mut cell.value);
            let is_plain = *cell == Cell::default();
            if removes && is_plain && !value.is_empty() && sheet.empty_style(row, col).is_none() {
                sheet.cells.remove(&(row, col));
            }
            values.push(value);
        }
    }
    values
}

/// Fill the cells of one result, and return those that were not there before.
fn put(
    sheet: &mut Sheet,
    at: (u32, u32),
    range: MergedRange,
    values: &[CellValue],
) -> Vec<(u32, u32)> {
    let mut added = Vec::new();
    let mut values = values.iter();
    for row in range.start_row..=range.end_row {
        for col in range.start_col..=range.end_col {
            let Some(value) = values.next() else {
                return added;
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
                    added.push((row, col));
                }
            }
        }
    }
    added
}

/// See [`Cell::lacks_first_result`].
pub(super) fn lacks_first(wb: &Workbook, (sheet, row, col): CellCoord) -> bool {
    let cell = wb.sheets.get(sheet).and_then(|s| s.get_cell(row, col));
    cell.is_some_and(Cell::lacks_first_result)
}

/// All cells of [`lacks_first`]. They look empty and are not: whatever reads one while nothing
/// is worked out again has to be told.
pub(crate) fn lacking_first(wb: &Workbook) -> BTreeSet<CellCoord> {
    let sheets = wb.sheets.iter().enumerate();
    let cells = sheets.flat_map(|(index, sheet)| {
        let cells = sheet.cells.busy();
        let cells = cells.filter(|(_, cell)| cell.lacks_first_result());
        cells.map(move |(&(row, col), _)| (index, row, col))
    });
    cells.collect()
}

fn update_extents(sheet: &mut Sheet) {
    (sheet.max_row, sheet.max_col) = sheet.cells.extent();
}

/// The formulas whose results are in cells of their own, and all of their cells.
pub(crate) fn claims(sheet: &Sheet) -> Vec<((u32, u32), MergedRange)> {
    let cells = sheet.cells.busy();
    cells
        .filter(|(_, cell)| cell.formula.is_some() && cell.spill.is_some())
        .filter_map(|(&at, cell)| Some((at, claimed(at, cell.array_range?))))
        .collect()
}

/// The cells of a result, from its formula on. A damaged file can say anything in `range`.
pub(crate) fn claimed(at: (u32, u32), range: MergedRange) -> MergedRange {
    MergedRange {
        start_row: at.0,
        start_col: at.1,
        end_row: range.end_row.max(at.0),
        end_col: range.end_col.max(at.1),
    }
}

/// Write the range of each result as it is read, before cells move. One that starts somewhere
/// else would not follow its formula.
pub(crate) fn mend_ranges(sheet: &mut Sheet) {
    for (at, range) in claims(sheet) {
        let Some(cell) = sheet.cells.get(&at) else {
            continue;
        };
        if cell.array_range == Some(range) {
            continue;
        }
        if let Some(cell) = sheet.cells.get_mut(&at) {
            cell.array_range = Some(range);
        }
    }
}

pub(crate) fn size_of(range: MergedRange) -> usize {
    let rows = range.end_row - range.start_row + 1;
    let cols = range.end_col - range.start_col + 1;
    (rows as usize).saturating_mul(cols as usize)
}

/// Whether [`retract`] takes back a result, which uses up some of the `room`. One that is
/// too large to work out here keeps the results of the file.
fn goes(range: MergedRange, room: &mut usize) -> bool {
    let size = size_of(range);
    let goes = size <= crate::edit::MAX_RANGE_EDIT_CELLS.min(*room);
    if goes {
        *room -= size;
    }
    goes
}

/// The results on a sheet that stay in their cells when an edit begins, because [`retract`]
/// has no room for them or, if `deferred`, does not run. Another calculation can still take
/// each of them back, with all that was put over them until then: the limit of the workbook
/// can go up, other results can go away, and deleted rows make a large one small.
pub(crate) fn staying(
    wb: &Workbook,
    index: usize,
    deferred: bool,
) -> Vec<((u32, u32), MergedRange)> {
    Staying::new(wb, deferred).on(wb, index)
}

#[cfg(test)]
thread_local! {
    /// How many sheets [`Staying`] went through in a test.
    pub(crate) static SHEETS_SEEN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// [`staying`] for one sheet after the other. All of them share the room, also hidden ones and
/// others that nobody asks about, and none is looked at twice.
pub(crate) struct Staying {
    deferred: bool,
    room: usize,
    /// The first sheet that did not get its room yet.
    next: usize,
}

impl Staying {
    pub(crate) fn new(wb: &Workbook, deferred: bool) -> Self {
        Self {
            deferred,
            room: wb.max_cells(),
            next: 0,
        }
    }

    /// The results on this sheet. It is further on than the one before.
    pub(crate) fn on(&mut self, wb: &Workbook, index: usize) -> Vec<((u32, u32), MergedRange)> {
        debug_assert!(index >= self.next);
        let mut own = claims(&wb.sheets[index]);
        if own.is_empty() || self.deferred {
            return own;
        }
        for sheet in &wb.sheets[self.next..index] {
            for (_, range) in claims(sheet) {
                goes(range, &mut self.room);
            }
        }
        #[cfg(test)]
        SHEETS_SEEN.with(|seen| seen.set(seen.get() + index + 1 - self.next));
        self.next = index + 1;
        own.retain(|(_, range)| !goes(*range, &mut self.room));
        own
    }
}

/// Take all results back into their formulas.
pub(crate) fn retract(wb: &mut Workbook) {
    // Only a damaged file has claims on more cells than a workbook can have here.
    let mut room = wb.max_cells();
    for sheet in &mut wb.sheets {
        let out = claims(sheet);
        if out.is_empty() {
            continue;
        }
        for (at, range) in out {
            if !goes(range, &mut room) {
                continue;
            }
            let cell = sheet.cells.get(&at);
            let cleared = cell.and_then(|cell| cell.spill.as_ref().map(|s| s.cleared));
            let spill = Spill {
                rows: range.end_row - range.start_row + 1,
                cols: range.end_col - range.start_col + 1,
                values: take(sheet, at, range, true),
                out: true,
                cleared: cleared.unwrap_or(0),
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
            .busy()
            .filter_map(|(&at, cell)| Some((at, cell.spill.clone().filter(|s| s.out)?)))
            .collect();
        for (at, spill) in taken {
            let range = spill.range(at);
            put(sheet, at, range, &spill.values);
            if let Some(cell) = sheet.cells.get_mut(&at) {
                cell.array_range = Some(range);
                cell.spill = Some(Arc::new(spill.mark()));
            }
        }
    }
}

/// How many cells went away as [`retract`] took a result out of them. Those with a format are
/// still there.
fn taken(sheet: &Sheet, at: CellCoord, saved: &Spill) -> usize {
    if !saved.out {
        return 0;
    }
    let places = cells(at, saved.range((at.1, at.2)));
    let values = saved.values.iter().skip(1);
    let gone = places.zip(values).filter(|(place, value)| {
        !value.is_empty() && !sheet.cells.contains_key(&(place.1, place.2))
    });
    gone.count()
}

struct Held {
    /// The size that the other formulas are told before this one is worked out.
    expected: (u32, u32),
    /// The size that it had in this pass.
    found: Option<(u32, u32)>,
    /// Whether it has a `#SPILL!` of its own in this pass.
    blocked: bool,
    /// The cells that it fills now.
    now: Option<MergedRange>,
    /// Those of them that were not there before.
    added: Vec<(u32, u32)>,
    /// What it was before, for a formula that cannot be worked out here.
    saved: Arc<Spill>,
    /// `saved` was worked out here and is not the result of the file.
    worked_out: bool,
    /// Nothing but this can come out.
    forced: Option<CellError>,
    /// Whether `saved` is still needed after this.
    unseen: bool,
    /// Whether `saved` is in the cells again, without those that somebody cleared.
    restored: bool,
    /// The cells that it may fill in Excel, while nobody knows what comes out.
    in_doubt: Vec<MergedRange>,
    /// The ones that the other formulas were told before this one was worked out.
    told: Vec<MergedRange>,
    /// The size that it may have then.
    most: (u32, u32),
    /// `saved` was in its cells before, and the results of others took their room.
    crowded: bool,
    /// How many cells are kept free for it because of that.
    reserved: usize,
    /// How many cells `saved` needs, see [`taken`].
    taken: usize,
    /// Others took the room of a new result that is no larger than it can be. See
    /// [`Spills::is_displaced`].
    displaced: bool,
}

/// The formulas that fill other cells, while a workbook is worked out.
#[derive(Default)]
pub(super) struct Spills {
    held: BTreeMap<CellCoord, Held>,
    /// Older array formulas, which own their cells.
    fixed: Vec<(usize, MergedRange)>,
    /// The cells that there are now, and the most that there may be. Whatever adds one while a
    /// workbook is worked out, or takes one away, counts it here.
    cells: usize,
    most_cells: usize,
    /// How many of those that may still come are only for older results. See [`Held::reserved`].
    waiting: usize,
    /// How many there still could be if all results from before were in their cells.
    spare: usize,
    /// How many the last result needed that had no room.
    needed: Option<usize>,
    /// What was in the cells that the older ones fill, before the first pass that came to them.
    /// It is only kept if there can be several passes, as each one goes back by itself.
    older: HashMap<CellCoord, Option<Cell>>,
    keeps_older: bool,
    /// A result over a result of a formula further up has to give way next time.
    again: bool,
    /// Whether the last formula left other values around it than before.
    pub(super) touched: bool,
    /// The formulas that say late which cells they read.
    pub(super) moving: Moving,
}

impl Spills {
    fn of(wb: &Workbook) -> Self {
        let mut out = Self::default();
        let mut cells = 0;
        for (index, sheet) in wb.sheets.iter().enumerate() {
            cells += sheet.cells.len();
            for (&(row, col), cell) in sheet.cells.busy() {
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
                                blocked: false,
                                now: None,
                                added: Vec::new(),
                                saved: saved.clone(),
                                worked_out: cell.worked_out.0,
                                forced: None,
                                unseen: false,
                                restored: false,
                                in_doubt: Vec::new(),
                                told: Vec::new(),
                                most: (1, 1),
                                crowded: false,
                                reserved: 0,
                                taken: taken(sheet, (index, row, col), saved),
                                displaced: false,
                            },
                        );
                    }
                    _ => out
                        .fixed
                        .extend(cell.array_range.map(|range| (index, range))),
                }
            }
        }
        for (&at, held) in &mut out.held {
            // Nobody knew what came out the last time either.
            if held.saved.values.is_empty() && held.expected != (1, 1) {
                held.most = std::mem::replace(&mut held.expected, (1, 1));
                held.told = free_cells(wb, at, held.most, &out.fixed);
            }
        }
        out.cells = cells;
        out.most_cells = wb.max_cells();
        let taken = out.held.values().map(|held| held.taken).sum();
        out.spare = out.most_cells.saturating_sub(cells).saturating_sub(taken);
        out
    }

    /// How many cells may still be added.
    pub(super) fn room(&self) -> usize {
        let free = self.most_cells.saturating_sub(self.cells);
        free.saturating_sub(self.waiting)
    }

    /// The same for one formula, which can have the cells that are kept free for its older result.
    fn room_for(&self, at: CellCoord, is_saved: bool) -> usize {
        let own = self.held.get(&at);
        let own = own.map_or(0, |held| held.reserved.saturating_sub(held.added.len()));
        let others = if is_saved && own > 0 {
            0
        } else {
            self.waiting.saturating_sub(own)
        };
        let free = self.most_cells.saturating_sub(self.cells);
        free.saturating_sub(others)
    }

    /// Take note of the older results that lost their room in this pass. Returns whether there are
    /// any that did not lose it before.
    fn note_crowded(&mut self) -> bool {
        let mut is_new = false;
        for held in self.held.values_mut() {
            if held.unseen && !held.blocked && held.saved.out && !held.crowded {
                held.crowded = true;
                is_new = true;
            }
        }
        is_new
    }

    /// Keep the room of those free, while no result is in its cells.
    fn reserve(&mut self, wb: &Workbook) {
        self.waiting = 0;
        for (&at, held) in &mut self.held {
            let Some(sheet) = wb.sheets.get(at.0).filter(|_| held.crowded) else {
                continue;
            };
            held.reserved = taken(sheet, at, &held.saved);
            self.waiting = self.waiting.saturating_add(held.reserved);
        }
    }

    /// An older array formula has one more cell for its values.
    pub(super) fn adds_cell(&mut self) {
        self.cells = self.cells.saturating_add(1);
    }

    /// It has one less.
    pub(super) fn drops_cell(&mut self) {
        self.cells = self.cells.saturating_sub(1);
    }

    /// Take note of what is in a cell that an older array formula is about to fill.
    pub(super) fn note_older(&mut self, at: CellCoord, cell: Option<&Cell>) {
        // The results of the formulas themselves are kept elsewhere.
        if self.keeps_older && cell.is_none_or(|cell| cell.formula.is_none()) {
            self.older.entry(at).or_insert_with(|| cell.cloned());
        }
    }

    /// Put all of that back, and take the cells away again that were added.
    fn older_back(&mut self, wb: &mut Workbook) {
        let mut sheets = BTreeSet::new();
        for (at, cell) in self.older.drain() {
            let Some(sheet) = wb.sheets.get_mut(at.0) else {
                continue;
            };
            let before = sheet.cells.len();
            match cell {
                Some(cell) => {
                    sheet.cells.insert((at.1, at.2), cell);
                }
                None => {
                    sheet.cells.remove(&(at.1, at.2));
                }
            }
            self.cells = (self.cells + sheet.cells.len()).saturating_sub(before);
            sheets.insert(at.0);
        }
        for index in sheets {
            update_extents(&mut wb.sheets[index]);
        }
    }

    pub(super) fn is_circular(&mut self, at: CellCoord) {
        if let Some(held) = self.held.get_mut(&at) {
            held.found = Some((1, 1));
        }
    }

    pub(super) fn holds(&self, at: CellCoord) -> bool {
        self.held.contains_key(&at)
    }

    /// Whether the cells around a formula have the result of the file again, which has none for
    /// the cell of the formula. That one stays empty then: an error in it would be a result of
    /// our own, and the others would go with it the next time.
    pub(super) fn lacks_first(&self, wb: &Workbook, at: CellCoord) -> bool {
        self.keeps(at) && lacks_first(wb, at)
    }

    /// Whether a formula has no new result and an older one is kept for it, in the cells or
    /// out of sight.
    pub(super) fn keeps(&self, at: CellCoord) -> bool {
        let held = self.held.get(&at);
        held.is_some_and(|held| held.restored || held.unseen)
    }

    /// The cells of formulas that have to stay in doubt, whatever the others are told.
    pub(super) fn stuck(&self) -> impl Iterator<Item = CellCoord> + '_ {
        let stuck = self.held.iter();
        let stuck = stuck.filter(|(_, held)| held.forced == Some(CellError::Unknown));
        stuck.flat_map(|(&at, held)| held.told.iter().flat_map(move |&range| cells(at, range)))
    }

    /// Where results are expected, and the formula of each.
    pub(super) fn expected(&self) -> Vec<(RangeKey, CellCoord)> {
        self.held
            .iter()
            .filter(|(_, held)| held.forced.is_none())
            .flat_map(|(&at, held)| {
                let (sheet, row, col) = at;
                let (rows, cols) = held.expected;
                let known = (sheet, row, col, row + rows - 1, col + cols - 1);
                let known = (held.expected != (1, 1)).then_some((known, at));
                let told = held.told.iter().map(move |range| {
                    let (start, end) = (range.start_row, range.end_row);
                    ((sheet, start, range.start_col, end, range.end_col), at)
                });
                known.into_iter().chain(told)
            })
            .collect()
    }

    /// Empty the cells around one formula, or all of them. The cells that the results added go
    /// away, whatever format they have from their row or column, and all others stay.
    fn withdraw(&mut self, wb: &mut Workbook, only: Option<CellCoord>) -> Vec<CellValue> {
        let mut last = Vec::new();
        let mut sheets = BTreeSet::new();
        for (&at, held) in &mut self.held {
            if only.is_some_and(|only| only != at) {
                continue;
            }
            held.restored = false;
            let Some((range, sheet)) = held.now.take().zip(wb.sheets.get_mut(at.0)) else {
                continue;
            };
            let before = sheet.cells.len();
            last = take(sheet, (at.1, at.2), range, false);
            self.waiting += held.reserved.min(held.added.len());
            for cell in std::mem::take(&mut held.added) {
                sheet.cells.remove(&cell);
            }
            self.cells = self.cells.saturating_sub(before - sheet.cells.len());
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
        // Cells that it may fill are no reason to call the others circular.
        let mut in_doubt = false;
        for (at, held) in &mut self.held {
            if held.forced.is_none() && !held.told.is_empty() && circular.contains(at) {
                in_doubt = true;
                // What is left from the last recalculation may not be true any more.
                if pass == 1 {
                    held.told.clear();
                } else {
                    held.forced = Some(CellError::Unknown);
                }
            }
        }
        if in_doubt {
            return true;
        }
        for (at, held) in &mut self.held {
            // It needs the cells that it would fill.
            if held.expected != (1, 1) && circular.contains(at) {
                held.forced = Some(CellError::Circular);
            }
            let Some(found) = held.found else {
                continue;
            };
            if held.forced.is_none() && held.in_doubt != held.told {
                held.told = std::mem::take(&mut held.in_doubt);
                again = true;
                if pass >= SETTLED_AFTER {
                    held.forced = Some(CellError::Unknown);
                }
            }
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
                } else if held.restored {
                    Arc::new(held.saved.mark())
                } else if held.most != (1, 1) {
                    // The next recalculation starts with this.
                    Arc::new(Spill {
                        rows: held.most.0,
                        cols: held.most.1,
                        ..Spill::default()
                    })
                } else {
                    Arc::default()
                });
            }
        }
    }
}

/// The report of a pass that was undone. A cell with no result yet says so.
fn nothing_new(
    wb: &mut Workbook,
    report: RecalcReport,
    formulas: impl Iterator<Item = CellCoord>,
) -> RecalcReport {
    let mut late = BTreeSet::new();
    for at in formulas {
        late.insert(at);
        let sheet = wb.sheets.get_mut(at.0);
        if let Some(cell) = sheet.and_then(|sheet| sheet.get_cell_mut(at.1, at.2)) {
            if cell.value.is_empty() && !cell.lacks_first_result() {
                cell.set_result(CellValue::Error(CellError::Limit));
            }
        }
    }
    RecalcReport {
        steps_used: report.steps_used,
        timed_out: true,
        old_results: super::old_results::all_late(wb, &late),
        timed_out_coords: late,
        ..RecalcReport::default()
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
    let extents: Vec<(u32, u32)> = wb.sheets.iter().map(|s| (s.max_row, s.max_col)).collect();
    let circular_path = wb.circular_path.clone();
    retract(wb);
    let mut spills = Spills::of(wb);
    spills.moving = Moving::of(wb);
    if spills.held.is_empty() && !spills.moving.possible {
        return pass(wb, limits, deadline, &mut spills);
    }
    spills.keeps_older = true;
    // A sum can get the format of what it adds up, so that is kept as well.
    let formulas: Vec<(CellCoord, Original, usize)> = wb
        .sheets
        .iter()
        .enumerate()
        .flat_map(|(index, sheet)| {
            let cells = sheet.cells.busy();
            cells
                .filter(|(_, cell)| cell.formula.is_some())
                .map(move |(&(row, col), cell)| {
                    ((index, row, col), Original::of(cell), cell.style_id)
                })
        })
        .collect();
    let restore = |wb: &mut Workbook| {
        for ((sheet, row, col), original, style_id) in &formulas {
            if let Some(cell) = wb.sheets[*sheet].get_cell_mut(*row, *col) {
                original.put_back(cell);
                cell.style_id = *style_id;
            }
        }
        wb.circular_path.clone_from(&circular_path);
    };
    // Nothing is left of any pass after this.
    let start_over = |wb: &mut Workbook, spills: &mut Spills, report: RecalcReport| {
        spills.withdraw(wb, None);
        // An earlier pass may have given the older ones cells that now have to go, as the results
        // from before come back into theirs.
        spills.older_back(wb);
        // All of the older results fit, so nothing has to be kept free for some of them.
        spills.waiting = 0;
        restore(wb);
        for held in spills.held.values_mut() {
            held.found = None;
            held.blocked = false;
            held.unseen = false;
            held.in_doubt.clear();
        }
        nothing_new(wb, report, formulas.iter().map(|&(at, ..)| at))
    };
    let mut steps = 0usize;
    for number in 1.. {
        let result = pass(wb, limits, deadline, &mut spills);
        let mut report = match result {
            Ok(report) => report,
            Err(error) => {
                spills.withdraw(wb, None);
                // An earlier pass may have given the older ones cells that now have to go, as
                // the newer results come back into theirs.
                spills.older_back(wb);
                restore(wb);
                put_back(wb);
                for (sheet, extent) in wb.sheets.iter_mut().zip(extents) {
                    (sheet.max_row, sheet.max_col) = extent;
                }
                return Err(error);
            }
        };
        steps = steps.saturating_add(report.steps_used);
        report.steps_used = steps;
        let mut is_undone = report.timed_out && spills.moving.is_open();
        if is_undone {
            // Some results may come from cells that were not worked out yet.
            report = start_over(wb, &mut spills, report);
        }
        let again = !report.timed_out
            && number < MAX_PASSES
            && (spills.moving.next(&report.circular_coords, number)
                || spills.next(&report.circular_coords, number));
        let mut is_crowded = false;
        let mut is_last = false;
        if !again {
            spills.leave_the_rest(wb);
            // New results that took the room of older ones have to do without it.
            // If one of those was worked out here, it may need what the new ones were made of, and
            // then there is nothing that fits.
            let is_displaced = !report.timed_out && spills.has_displaced();
            is_crowded = is_displaced || (!report.timed_out && spills.note_crowded());
            is_last = !is_crowded || is_displaced || number >= MAX_PASSES;
        }
        if is_last {
            if is_crowded || report.timed_out && !is_undone && spills.is_crowded() {
                // What was added until now has the room of results that are still needed. All of
                // those had theirs before.
                report = start_over(wb, &mut spills, report);
                spills.leave_the_rest(wb);
                is_undone = true;
            }
            if is_undone {
                for (sheet, extent) in wb.sheets.iter_mut().zip(&extents) {
                    sheet.max_row = sheet.max_row.max(extent.0);
                    sheet.max_col = sheet.max_col.max(extent.1);
                }
            }
            let circular = spills.held.iter();
            report.circular_coords.extend(
                circular
                    .filter(|(_, held)| held.forced == Some(CellError::Circular))
                    .map(|(&at, _)| at),
            );
            report.circular_cells = report.circular_coords.len();
            let blocked = spills.held.iter().filter(|(_, held)| held.blocked);
            report.blocked_coords = blocked.map(|(&at, _)| at).collect();
            spills.finish(wb);
            return Ok(report);
        }
        spills.withdraw(wb, None);
        if is_crowded {
            spills.older_back(wb);
        }
        restore(wb);
        for held in spills.held.values_mut() {
            held.found = None;
            held.blocked = false;
            held.unseen = false;
            held.in_doubt.clear();
        }
        if is_crowded {
            spills.reserve(wb);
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
            if let Some(error) = self.leave(wb, at) {
                self.keep(at);
                if let Some(held) = self.held.get_mut(&at) {
                    held.blocked = error == CellError::Spill;
                }
            }
        }
    }

    /// Whether an older result is out of sight only because there is no room for its cells.
    fn is_crowded(&self) -> bool {
        let mut held = self.held.values();
        held.any(|held| held.unseen && !held.blocked)
    }

    /// Whether the result that just had no room would have it if no other one had got larger. One
    /// that needs more than that is too large by itself.
    fn is_displaced(&self, at: CellCoord) -> bool {
        let held = self.held.get(&at);
        let held = held.filter(|held| held.saved.out && held.saved.values.len() > 1);
        held.zip(self.needed)
            .is_some_and(|(held, needed)| needed <= held.taken.saturating_add(self.spare))
    }

    fn has_displaced(&self) -> bool {
        let mut held = self.held.values();
        held.any(|held| held.unseen && held.displaced)
    }

    /// Put the result that a formula had back in its cells, or say why that cannot be.
    fn leave(&mut self, wb: &mut Workbook, at: CellCoord) -> Option<CellError> {
        let saved = self.held.get(&at)?.saved.clone();
        if saved.values.is_empty() {
            return None;
        }
        let size = (saved.rows, saved.cols);
        let error = self.blocked(wb, at, size, &saved.values, true, &mut |_| false);
        if error.is_none() {
            self.fill(wb, at, size, &saved.values);
            self.restored(at);
        }
        error
    }

    /// A formula that cannot be read has no turn among the others, and those that read its
    /// cells need them before. What has no place now gets another try after them.
    pub(super) fn leave_unread(&mut self, wb: &mut Workbook, at: CellCoord) {
        let Some(held) = self.held.get(&at) else {
            return;
        };
        let size = (held.saved.rows, held.saved.cols);
        if held.forced.is_some() || held.saved.values.is_empty() || self.leave(wb, at).is_some() {
            return;
        }
        if let Some(held) = self.held.get_mut(&at) {
            held.found = Some(size);
        }
    }

    fn restored(&mut self, at: CellCoord) {
        if let Some(held) = self.held.get_mut(&at) {
            held.restored = true;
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
        held.added = put(sheet, (at.1, at.2), range, values);
        let own = held.reserved.min(held.added.len());
        self.waiting = self.waiting.saturating_sub(own);
        self.cells = self.cells.saturating_add(sheet.cells.len() - before);
        if let Some(cell) = sheet.get_cell_mut(at.1, at.2) {
            cell.array_range = Some(range);
        }
        held.now = Some(range);
    }

    /// Why a result with these `values` cannot be shown, which `is_saved` if it is the older one.
    /// `spend` counts the cells that are looked at, and says when that is too much.
    fn blocked(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        (rows, cols): (u32, u32),
        values: &[CellValue],
        is_saved: bool,
        spend: &mut dyn FnMut(u64) -> bool,
    ) -> Option<CellError> {
        let (index, row, col) = at;
        self.needed = None;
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
        // The cells that [`put`] would add: not the one of the formula or another that is there,
        // and none for a blank value. Values that `values` leaves out count as well.
        let mut added = (rows as usize)
            .saturating_mul(cols as usize)
            .saturating_sub(values.len());
        let others = values.iter().skip(1);
        added += others.filter(|value| !value.is_empty()).count();
        let mut seen = 0;
        for (&(r, c), cell) in sheet.cells.scan_range((row, 0)..=(range.end_row, u32::MAX)) {
            seen += 1;
            if seen % 4096 == 0 && spend(4096) {
                return Some(CellError::Limit);
            }
            if (r, c) == (row, col) || !(range.start_col..=range.end_col).contains(&c) {
                continue;
            }
            if cell.formula.is_some() || !cell.value.is_empty() {
                return Some(CellError::Spill);
            }
            let place = (r - row) as usize * cols as usize + (c - col) as usize;
            added -= usize::from(values.get(place).is_some_and(|value| !value.is_empty()));
        }
        if added > self.room_for(at, is_saved) {
            self.needed = Some(added);
            return Some(CellError::Limit);
        }
        None
    }
}

/// The cells of a range, without the one `at` its start.
pub(super) fn cells(at: CellCoord, range: MergedRange) -> impl Iterator<Item = CellCoord> {
    let rows = range.start_row..=range.end_row;
    let cells = rows
        .flat_map(move |row| (range.start_col..=range.end_col).map(move |col| (at.0, row, col)));
    cells.filter(move |&cell| cell != at)
}

/// The cells that a result of at most this size can fill. It has no place over anything
/// that is there already, so only cells count that are part of a free rectangle.
pub(super) fn free_cells(
    wb: &Workbook,
    at: CellCoord,
    (rows, cols): (u32, u32),
    fixed: &[(usize, MergedRange)],
) -> Vec<MergedRange> {
    let (index, row, col) = at;
    let cols = cols.clamp(1, (MAX_EXCEL_COLS - col).max(1));
    let rows = rows.clamp(1, (MAX_EXCEL_ROWS - row).max(1).min(MAX_IN_DOUBT / cols));
    let Some(sheet) = wb.sheets.get(index) else {
        return Vec::new();
    };
    let whole = MergedRange {
        start_row: row,
        start_col: col,
        end_row: row + rows - 1,
        end_col: col + cols - 1,
    };
    // How many columns are free in each row.
    let mut free = vec![cols; rows as usize];
    let merged = sheet.merged_cells.iter().copied();
    let tables = sheet.tables.iter().map(|table| table.range);
    let fixed = fixed.iter().filter(|(sheet, _)| *sheet == index);
    let taken = merged.chain(tables).chain(fixed.map(|(_, range)| *range));
    for range in taken.filter(|range| intersect(*range, whole)) {
        for r in range.start_row.max(row)..=range.end_row.min(whole.end_row) {
            let free = &mut free[(r - row) as usize];
            *free = (*free).min(range.start_col.saturating_sub(col));
        }
    }
    for (&(r, c), cell) in sheet.cells.scan_range((row, 0)..=(whole.end_row, u32::MAX)) {
        let is_taken = cell.formula.is_some() || !cell.value.is_empty();
        if is_taken && (r, c) != (row, col) && c >= col {
            let free = &mut free[(r - row) as usize];
            *free = (*free).min(c - col);
        }
    }
    let mut areas: Vec<MergedRange> = Vec::new();
    let mut last = cols;
    for (r, free) in (row..).zip(free) {
        last = last.min(free);
        if last == 0 {
            break;
        }
        let end_col = col + last - 1;
        match areas.last_mut() {
            Some(area) if area.end_col == end_col => area.end_row = r,
            _ => areas.push(MergedRange {
                start_row: r,
                start_col: col,
                end_row: r,
                end_col,
            }),
        }
    }
    // Only its own cell is left.
    if matches!(&areas[..], [one] if (one.end_row, one.end_col) == (row, col)) {
        areas.clear();
    }
    areas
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
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
            } => {
                let sheet = sheet
                    .as_ref()
                    .map_or(Some(at.0), |name| wb.sheet_index_by_name(name));
                let end = sheet.map_or((*start_row, *start_col), |sheet| {
                    used_sheet_end(wb, sheet, *end_row, *end_col)
                });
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
                held.map_or((1, 1), |held| {
                    both(held.most, held.found.unwrap_or(held.expected))
                })
            }
            Expr::Name(name) => {
                let known = names.iter().rev().find(|(n, _)| same_name(n, name));
                if let Some((_, size)) = known {
                    return *size;
                }
                match lines::definition(wb, at, name) {
                    Some(_) if depth >= 8 => ANY_SIZE,
                    Some((scope, def)) => {
                        let at = (scope, at.1, at.2);
                        self.most(wb, at, &def, &mut Vec::new(), depth + 1)
                    }
                    None => (1, 1),
                }
            }
            Expr::Unary { expr, .. } => self.most(wb, at, expr, names, depth),
            Expr::Binary { left, rest } => rest
                .iter()
                .fold(self.most(wb, at, left, names, depth), |size, (_, right)| {
                    both(size, self.most(wb, at, right, names, depth))
                }),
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
                match (name.as_str(), args.as_slice()) {
                    ("MMULT", [a, b]) => {
                        return (
                            self.most(wb, at, a, names, depth).0,
                            self.most(wb, at, b, names, depth).1,
                        )
                    }
                    ("MINVERSE", [a]) => return self.most(wb, at, a, names, depth),
                    ("MUNIT", [Expr::Number(n)]) => return (*n as u32, *n as u32),
                    _ => {}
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
                let sizes: Vec<_> = match name.as_str() {
                    "FREQUENCY" | "MODE.MULT" | "TREND" => args
                        .iter()
                        .map(|arg| self.most(wb, at, arg, names, depth))
                        .collect(),
                    _ => Vec::new(),
                };
                let cells = |size: &(u32, u32)| size.0.saturating_mul(size.1);
                match name.as_str() {
                    // One more than there are limits.
                    "FREQUENCY" => return (sizes.get(1).map_or(0, cells).saturating_add(1), 1),
                    "MODE.MULT" => {
                        return (sizes.iter().map(cells).fold(1, u32::saturating_add), 1);
                    }
                    "TREND" => return sizes.into_iter().fold((1, 1), both),
                    _ => {}
                }
                let is_list = name == "REGEXEXTRACT" && !texts::is_one_match(args);
                if is_list || ANY.contains(&name.as_str()) {
                    return ANY_SIZE;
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
        let doubted = self.no_doubt(at, spills);
        let Some(held) = spills.held.get_mut(&at) else {
            return CellValue::Empty;
        };
        held.blocked = held.forced == Some(CellError::Spill);
        // That was for the values that the other cells had before.
        held.unseen = false;
        held.displaced = false;
        if let Some(error) = held.forced {
            held.found = Some((1, 1));
            self.unsupported |= error == CellError::Unknown;
            return CellValue::Error(error);
        }
        let mut grid = self.grid(wb, at, expr);
        let (rows, cols) = grid.size();
        // Past the edge of the sheet it fills nothing, whatever its values are.
        let fits = at.1 as usize + rows <= MAX_EXCEL_ROWS as usize
            && at.2 as usize + cols <= MAX_EXCEL_COLS as usize;
        if fits && grid.counts.is_some() {
            grid = self.all_numbers(&grid).unwrap_or_else(Grid::error);
        }
        self.unsupported |= fits && grid.cells.iter().any(unknown);
        if self.deadline.clock_error().is_some() {
            return CellValue::Empty;
        }
        let Some(held) = spills.held.get_mut(&at) else {
            return CellValue::Empty;
        };
        let saved = held.saved.clone();
        let worked_out = held.worked_out;
        let has_none = self.limit_hit || self.unsupported;
        let mut is_saved = !saved.values.is_empty() && has_none && (self.ran_out() || !worked_out);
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
        let mut size = (grid.size().0 as u32, grid.size().1 as u32);
        let mut spend = |work| self.charge_work(work).is_some();
        let mut blocked = spills.blocked(wb, at, size, &grid.cells, is_saved, &mut spend);
        if blocked == Some(CellError::Limit) {
            let _ = self.hit_limit();
            if !is_saved && !saved.values.is_empty() && (self.ran_out() || !worked_out) {
                // There is no room for the new result, so the older one is still needed.
                is_saved = true;
                size = (saved.rows, saved.cols);
                grid = Grid::new(size.0 as usize, size.1 as usize, saved.values.clone());
                let mut spend = |work| self.charge_work(work).is_some();
                blocked = spills.blocked(wb, at, size, &grid.cells, true, &mut spend);
            } else if !is_saved && spills.is_displaced(at) {
                spills.keep(at);
                if let Some(held) = spills.held.get_mut(&at) {
                    held.displaced = true;
                }
            }
        }
        let kept = is_saved.then_some(WorkedOut(worked_out));
        if let Some(error) = blocked {
            if is_saved {
                spills.keep(at);
            }
            if let Some(held) = spills.held.get_mut(&at) {
                held.found = Some((1, 1));
                held.blocked = error == CellError::Spill;
            }
            spills.touched = before.len() > 1 || !doubted.is_empty();
            return self.own(wb, at, CellValue::Error(error), kept);
        }
        if let Some(held) = spills.held.get_mut(&at) {
            held.found = Some(size);
        }
        spills.touched = !doubted.is_empty()
            || before.get(1..).unwrap_or_default() != grid.cells.get(1..).unwrap_or_default();
        let first = grid.first();
        if grid.cells.len() > 1 {
            spills.fill(wb, at, size, &grid.cells);
            if is_saved {
                spills.restored(at);
            }
            // Another formula may have been in doubt about them.
            if let Some(range) = spills.held.get(&at).and_then(|held| held.now) {
                self.is_known(at, range);
            }
        }
        self.own(wb, at, first, kept)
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
    ) -> Vec<MergedRange> {
        let most = spills.most(wb, at, expr, &mut Vec::new(), 0);
        let Some(held) = spills.held.get_mut(&at) else {
            return Vec::new();
        };
        held.found = Some((1, 1));
        held.most = (
            most.0.max(rows as u32).max(held.saved.rows),
            most.1.max(cols as u32).max(held.saved.cols),
        );
        held.in_doubt = free_cells(wb, at, held.most, &spills.fixed);
        let areas = held.in_doubt.clone();
        for &range in &areas {
            let size = u64::from(range.end_row - range.start_row + 1)
                * u64::from(range.end_col - range.start_col + 1);
            if self.charge_work(size).is_some() {
                break;
            }
            if self.limit_hit {
                self.limit_coords.extend(cells(at, range));
            } else {
                self.unknown_coords.extend(cells(at, range));
            }
        }
        areas
    }

    /// Forget the cells of [`Self::in_doubt`].
    fn no_doubt(&mut self, at: CellCoord, spills: &mut Spills) -> Vec<MergedRange> {
        let Some(held) = spills.held.get_mut(&at) else {
            return Vec::new();
        };
        if held.forced.is_none() {
            held.most = (1, 1);
        }
        let areas = std::mem::take(&mut held.in_doubt);
        for &range in &areas {
            self.is_known(at, range);
        }
        areas
    }

    fn is_known(&mut self, at: CellCoord, range: MergedRange) {
        if self.limit_coords.is_empty() && self.unknown_coords.is_empty() {
            return;
        }
        for cell in cells(at, range) {
            self.limit_coords.remove(&cell);
            self.unknown_coords.remove(&cell);
        }
    }

    /// The caller leaves a cell alone whose formula cannot be worked out, so a saved
    /// result has to be in there already. So has what is known about it: with other values
    /// around it, the same formula may have had a result of our own a moment ago.
    fn own(
        &self,
        wb: &mut Workbook,
        at: CellCoord,
        value: CellValue,
        kept: Option<WorkedOut>,
    ) -> CellValue {
        if let Some(worked_out) = kept {
            if let Some(cell) = wb
                .sheets
                .get_mut(at.0)
                .and_then(|sheet| sheet.get_cell_mut(at.1, at.2))
            {
                cell.value = value.clone();
                cell.worked_out = worked_out;
            }
        }
        value
    }
}
