// SPDX-License-Identifier: MPL-2.0
//! Results of a formula that stay in their cells during an edit, because the workbook is only
//! calculated on request or they are too many to work out again. Other results are taken back
//! before each edit, and none of this applies to them.
use super::*;

/// Shown when a formula would change, but other content could be among its old results.
pub const RESULTS_UNCLEAR_MESSAGE: &str =
    "It is not clear which cells show results of this formula. Nothing was changed.";

/// Shown when only some of the cells with a formula and its results would move.
pub const MOVE_RESULTS_MESSAGE: &str =
    "Some of these cells show results of one formula. Select the formula and all of its results to move them.";

/// The old results of formulas that an edit replaces. They go away together with them.
#[derive(Default)]
pub(super) struct OldResults {
    sheet: usize,
    places: Vec<(u32, u32)>,
    /// Formulas that stay without some of their results, and how many those are.
    cleared: Vec<((u32, u32), usize)>,
}

impl OldResults {
    pub(super) fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    /// Empty the cells. What else is known about them stays, such as their formats.
    pub(super) fn take_away(&self, wb: &mut Workbook) {
        let sheet = &mut wb.sheets[self.sheet];
        for &(at, cleared) in &self.cleared {
            if let Some(cell) = sheet.cells.get_mut(&at) {
                cell.spill = Some(Arc::new(Spill {
                    cleared,
                    ..Spill::default()
                }));
            }
        }
        if self.places.is_empty() {
            return;
        }
        for at in &self.places {
            // Without a cell, the style of the row or column would show again.
            let stays = sheet.empty_style(at.0, at.1).is_some() || sheet.comments.contains_key(at);
            let Some(cell) = sheet.cells.get_mut(at) else {
                continue;
            };
            cell.value = CellValue::Empty;
            if *cell == Cell::default() && !stays {
                sheet.cells.remove(at);
            }
        }
        recompute_sheet_extents(sheet);
    }
}

/// Tells how many of many areas a cell is in, for cells from the top down. The areas can
/// overlap and be of any size. None of them is looked at more than once.
pub(super) struct Coverage {
    /// Where the number of areas changes: a row, a column and by how much.
    edges: std::iter::Peekable<std::vec::IntoIter<(u32, u32, isize)>>,
    cols: Vec<u32>,
    /// A Fenwick tree with the changes in each column so far.
    sums: Vec<isize>,
}

impl Coverage {
    pub(super) fn of(areas: &[MergedRange]) -> Self {
        let mut edges = Vec::with_capacity(areas.len() * 4);
        for area in areas {
            let (below, after) = (
                area.end_row.saturating_add(1),
                area.end_col.saturating_add(1),
            );
            edges.push((area.start_row, area.start_col, 1));
            edges.push((area.start_row, after, -1));
            edges.push((below, area.start_col, -1));
            edges.push((below, after, 1));
        }
        edges.sort_unstable();
        let mut cols: Vec<u32> = edges.iter().map(|edge| edge.1).collect();
        cols.sort_unstable();
        cols.dedup();
        Self {
            edges: edges.into_iter().peekable(),
            sums: vec![0; cols.len()],
            cols,
        }
    }

    /// Each call is for the same row as the last one, or for one below it.
    pub(super) fn count(&mut self, row: u32, col: u32) -> usize {
        while let Some((_, col, change)) = self.edges.next_if(|edge| edge.0 <= row) {
            let mut at = self.cols.partition_point(|&other| other < col);
            while let Some(sum) = self.sums.get_mut(at) {
                *sum += change;
                at |= at + 1;
            }
        }
        let mut at = self.cols.partition_point(|&other| other <= col);
        let mut sum = 0isize;
        while at > 0 {
            sum += self.sums[at - 1];
            at &= at - 1;
        }
        sum.unsigned_abs()
    }

    pub(super) fn has(&mut self, row: u32, col: u32) -> bool {
        self.count(row, col) > 0
    }
}

/// The cells of each formula that fills several of them, also of the older arrays. Anything
/// else in there goes away when the formula is worked out.
pub(super) fn filled_areas(sheet: &Sheet) -> Vec<MergedRange> {
    let claims = spill::claims(sheet).into_iter().map(|(_, area)| area);
    claims
        .chain(arrays(sheet))
        .filter(|a| (a.start_row, a.start_col) != (a.end_row, a.end_col))
        .collect()
}

/// The cells of the older array formulas, which somebody chose.
fn arrays(sheet: &Sheet) -> impl Iterator<Item = MergedRange> + '_ {
    let cells = sheet.cells.busy();
    let cells = cells.filter(|(_, cell)| cell.formula.is_some());
    cells.filter_map(|(_, cell)| cell.fixed_array())
}

/// A total row cannot have results of a formula in it, and no older array formula either: the
/// table would make each of them a total of its own. That is so also for one in a single cell,
/// which can be in the other rows of a table.
pub(super) fn check_no_results(sheet: &Sheet, line: MergedRange) -> Result<()> {
    let mut areas = filled_areas(sheet).into_iter().chain(arrays(sheet));
    if areas.any(|area| ranges_intersect(area, line)) {
        tracing::debug!("refused a row of a table over results");
        return Err(JadawelError::MalformedContent(INPUT_SPILL_MESSAGE.into()));
    }
    Ok(())
}

/// The formulas on a sheet that a calculation had no room for.
fn blocked_on(report: &RecalcReport, index: usize) -> Vec<(u32, u32)> {
    let blocked = report.blocked_coords.iter();
    let blocked = blocked.filter(|&&(sheet, ..)| sheet == index);
    blocked.map(|&(_, row, col)| (row, col)).collect()
}

/// The cells in these areas with content that is no formula.
fn filled(sheet: &Sheet, areas: &[MergedRange]) -> Vec<(u32, u32)> {
    let first = areas.iter().map(|area| area.start_row).min();
    let last = areas.iter().map(|area| area.end_row).max();
    let Some((first, last)) = first.zip(last) else {
        return Vec::new();
    };
    let mut covered = Coverage::of(areas);
    let cells = sheet.cells.scan_range((first, 0)..=(last, u32::MAX));
    let cells = cells.filter(|(_, cell)| cell.formula.is_none() && !cell.value.is_empty());
    let places = cells.map(|(&at, _)| at);
    places.filter(|at| covered.has(at.0, at.1)).collect()
}

/// Whether all that is among the results of a formula is known to be a result. They have no
/// gaps, because a blank one is 0, other than what somebody cleared. A damaged file can claim
/// cells with anything in them, or a whole sheet.
fn is_whole(sheet: &Sheet, (at, area): ((u32, u32), MergedRange), filled: usize) -> bool {
    let spill = sheet.get_cell(at.0, at.1).and_then(|c| c.spill.as_ref());
    let cleared = spill.map_or(0, |spill| spill.cleared);
    let results = spill::size_of(area) - 1;
    filled == results || filled + cleared == results
}

/// The formulas whose results are all known, before rows or columns go in or out.
pub(super) fn known_results(sheet: &Sheet) -> Vec<(u32, u32)> {
    let claims = spill::claims(sheet);
    let counts = count_filled(sheet, &claims);
    let known = claims.into_iter().zip(counts);
    let known = known.filter(|&(claim, filled)| is_whole(sheet, claim, filled));
    known.map(|((at, _), _)| at).collect()
}

/// The same formulas are at these places afterwards. Their gaps are new, or somebody cleared
/// what was there. Nobody knows that about the gaps of the others.
pub(super) fn keep_known_results(sheet: &mut Sheet, known: impl Iterator<Item = (u32, u32)>) {
    let claims = spill::claims(sheet);
    if claims.is_empty() {
        return;
    }
    let known: HashSet<(u32, u32)> = known.collect();
    let counts = count_filled(sheet, &claims);
    for ((at, area), filled) in claims.into_iter().zip(counts) {
        let gaps = (spill::size_of(area) - 1).saturating_sub(filled);
        let cleared = if known.contains(&at) { gaps } else { 0 };
        let Some(cell) = sheet.cells.get_mut(&at) else {
            continue;
        };
        if cell.spill.as_ref().is_some_and(|s| s.cleared != cleared) {
            cell.spill = Some(Arc::new(Spill {
                cleared,
                ..Spill::default()
            }));
        }
    }
}

fn count_filled(sheet: &Sheet, claims: &[((u32, u32), MergedRange)]) -> Vec<usize> {
    let areas: Vec<MergedRange> = claims.iter().map(|(_, area)| *area).collect();
    inputs::count_in(&filled(sheet, &areas).into_iter().collect(), &areas)
}

fn unclear() -> JadawelError {
    tracing::debug!("refused to change a formula with unclear results");
    JadawelError::MalformedContent(RESULTS_UNCLEAR_MESSAGE.into())
}

impl EditSession {
    /// After an edit with this `report`, an error if a formula on this sheet has no room for its
    /// results and had it `before`. They are compared one by one, because another one can have
    /// room again. `moved` tells where a formula is now, and `others` may lose their room.
    ///
    /// On request only, nobody knows that yet. A copy is calculated then, within the limits of
    /// any calculation, and nothing of it is kept. What it has no time for passes, as it does
    /// when each edit is calculated.
    pub(super) fn check_room(
        &self,
        index: usize,
        before: &Workbook,
        report: &RecalcReport,
        others: &HashSet<(u32, u32)>,
        moved: impl Fn((u32, u32)) -> (u32, u32),
    ) -> Result<()> {
        let mut cells = self.wb.sheets[index].cells.busy();
        if !cells.any(|(_, cell)| cell.formula.is_some() && cell.spill.is_some()) {
            return Ok(());
        }
        let now = if self.deferred() {
            self.blocked_in(&self.wb, index)
        } else {
            blocked_on(report, index)
        };
        if now.is_empty() {
            return Ok(());
        }
        // What had no room before is not the fault of this edit. The cells do not tell: what
        // they show can be out of date, or the error of another formula.
        let known = self.blocked_in(before, index);
        let known = known.into_iter().chain(others.iter().copied());
        let known: HashSet<(u32, u32)> = known.map(moved).collect();
        if now.iter().any(|at| !known.contains(at)) {
            tracing::debug!("refused an edit that leaves no room for results");
            return Err(JadawelError::MalformedContent(INPUT_SPILL_MESSAGE.into()));
        }
        Ok(())
    }

    /// The formulas on a sheet that a calculation of this workbook finds no room for.
    fn blocked_in(&self, wb: &Workbook, index: usize) -> Vec<(u32, u32)> {
        match self.simulation_of(wb).calculate_now(None) {
            Ok(report) => blocked_on(&report, index),
            Err(error) => {
                tracing::debug!(%error, "no calculation to look for results without room");
                Vec::new()
            }
        }
    }

    /// The results on a sheet that stay in their cells during an edit, and that a later
    /// calculation may still take away with everything that was put over them.
    pub(super) fn results_to_keep(&self, sheet: usize) -> Vec<((u32, u32), MergedRange)> {
        spill::staying(&self.wb, sheet, self.deferred())
    }

    /// Before new content goes in these cells, also if it is the same as now. It cannot go
    /// over a result that stays, unless it replaces the formula, too. The other results of
    /// that formula come back, for the edit to take away.
    pub(super) fn check_results(
        &self,
        sheet: usize,
        written: impl FnOnce() -> HashSet<(u32, u32)>,
    ) -> Result<OldResults> {
        let results = self.results_to_keep(sheet);
        if results.is_empty() {
            return Ok(OldResults::default());
        }
        let written = written();
        let areas: Vec<MergedRange> = results.iter().map(|(_, area)| *area).collect();
        let found = inputs::count_in(&written, &areas);
        let mut results_of = results.iter().zip(found);
        if results_of.any(|((at, _), filled)| filled > 0 && !written.contains(at)) {
            tracing::debug!("refused an edit over results that stay");
            return Err(JadawelError::MalformedContent(INPUT_SPILL_MESSAGE.into()));
        }
        self.old_results(sheet, &results, &written)
    }

    /// The same for cells that are cleared. A result alone can be cleared, too: nothing that
    /// somebody typed is lost when it comes back. The formula remembers that it is not there.
    pub(super) fn results_of_cleared(
        &self,
        index: usize,
        areas: &[MergedRange],
    ) -> Result<OldResults> {
        let results = self.results_to_keep(index);
        if results.is_empty() {
            return Ok(OldResults::default());
        }
        let sheet = &self.wb.sheets[index];
        let written: HashSet<(u32, u32)> = cleared(sheet, areas).into_iter().collect();
        let mut old = self.old_results(index, &results, &written)?;
        let all: Vec<MergedRange> = results.iter().map(|(_, area)| *area).collect();
        let mut found = inputs::count_in(&written, &all).into_iter();
        let mut torn = results;
        torn.retain(|(at, _)| found.next().is_some_and(|n| n > 0) && !written.contains(at));
        let torn_areas: Vec<MergedRange> = torn.iter().map(|(_, area)| *area).collect();
        let places: HashSet<_> = filled(sheet, &torn_areas).into_iter().collect();
        let gone: HashSet<_> = places.intersection(&written).copied().collect();
        let counts = inputs::count_in(&places, &torn_areas).into_iter();
        let counts = counts.zip(inputs::count_in(&gone, &torn_areas));
        for (claim, (filled, gone)) in torn.into_iter().zip(counts) {
            if gone > 0 && is_whole(sheet, claim, filled) {
                let missing = spill::size_of(claim.1) - 1 - filled;
                old.cleared.push((claim.0, missing + gone));
            }
        }
        old.sheet = index;
        Ok(old)
    }

    /// The formulas that move together with their results, which stay in their cells, and the
    /// cells of each in `source`. Any other result that stays has to be out of the way, or go
    /// away as a whole with its formula: a later calculation would take what came over it,
    /// and results without their formula would look like something that was typed.
    pub(super) fn results_that_move(
        &self,
        (from, source): (usize, MergedRange),
        (to, target): (usize, MergedRange),
    ) -> Result<Vec<((u32, u32), MergedRange)>> {
        let (moving, others): (Vec<_>, Vec<_>) = self
            .results_to_keep(from)
            .into_iter()
            .partition(|(_, area)| cut::holds(source, *area));
        if others
            .iter()
            .any(|(_, area)| ranges_intersect(*area, source))
        {
            tracing::debug!("refused to move a part of results that stay");
            return Err(JadawelError::MalformedContent(MOVE_RESULTS_MESSAGE.into()));
        }
        let others = if from == to {
            others
        } else {
            self.results_to_keep(to)
        };
        let is_torn = |area| ranges_intersect(area, target) && !cut::holds(target, area);
        if others.iter().any(|(_, area)| is_torn(*area)) {
            tracing::debug!("refused a move over results that stay");
            return Err(JadawelError::MalformedContent(INPUT_SPILL_MESSAGE.into()));
        }
        if moving.is_empty() {
            return Ok(moving);
        }
        let formulas: HashSet<(u32, u32)> = moving.iter().map(|(at, _)| *at).collect();
        self.old_results(from, &moving, &formulas)?;
        // Nobody knows whose the cells in two of them are.
        let areas: Vec<MergedRange> = moving.iter().map(|(_, area)| *area).collect();
        let mut places = formulas;
        places.extend(filled(&self.wb.sheets[from], &areas));
        if inputs::count_in(&places, &areas).iter().sum::<usize>() != places.len() {
            return Err(unclear());
        }
        Ok(moving)
    }

    /// What is left of the results whose formulas are among the written cells. This is an
    /// error if other content may be among them, or if some of them are locked.
    pub(super) fn old_results(
        &self,
        index: usize,
        results: &[((u32, u32), MergedRange)],
        written: &HashSet<(u32, u32)>,
    ) -> Result<OldResults> {
        let sheet = &self.wb.sheets[index];
        let mut replaced = results.to_vec();
        replaced.retain(|(at, _)| written.contains(at));
        let areas: Vec<MergedRange> = replaced.iter().map(|(_, area)| *area).collect();
        let mut places = filled(sheet, &areas);
        let now: HashSet<(u32, u32)> = places.iter().copied().collect();
        places.retain(|at| !written.contains(at));
        if places.is_empty() {
            return Ok(OldResults::default());
        }
        let counts = inputs::count_in(&now, &areas);
        let mut claims = replaced.into_iter().zip(counts);
        if !claims.all(|(claim, filled)| is_whole(sheet, claim, filled)) {
            return Err(unclear());
        }
        let is_guarded = sheet.protected || self.wb.pivot_ranges(sheet).next().is_some();
        for &(row, col) in &places {
            let cell = sheet.get_cell(row, col);
            // No formula has a result with several fonts, or with a picture of its own.
            let is_typed = |cell: &Cell| {
                matches!(cell.value, CellValue::RichText(_)) || cell.picture().is_some()
            };
            if cell.is_some_and(is_typed) {
                return Err(unclear());
            }
            if is_guarded {
                self.check_unlocked(sheet, MergedRange::clamped(row, col, row, col))?;
            }
        }
        let left: HashSet<(u32, u32)> = places.iter().copied().collect();
        // Results are never in these, and nobody knows whose the ones in two claims are.
        let arrays = sheet.cells.busy();
        let arrays = arrays.filter(|(_, cell)| cell.formula.is_some());
        let arrays = arrays.filter_map(|(_, cell)| cell.fixed_array());
        let claims = spill::claims(sheet).into_iter();
        let claims = claims.filter(|(at, _)| !written.contains(at));
        let others: Vec<MergedRange> = (sheet.merged_cells.iter().copied())
            .chain(sheet.tables.iter().map(|table| table.range))
            .chain(arrays)
            .chain(claims.map(|(_, area)| area))
            .collect();
        if inputs::count_in(&left, &others).iter().any(|&n| n > 0) {
            return Err(unclear());
        }
        Ok(OldResults {
            sheet: index,
            places,
            cleared: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::series::{Mode as Kind, Series};
    use super::*;
    use crate::calculation::Mode;
    use crate::clipboard::Clip;
    use crate::model::{FindOptions, RichTextRun};

    const FORMULA: (u32, u32) = (0, 4);

    /// The formulas that can fill several cells and show that they have no room.
    fn blocked(sheet: &Sheet) -> Vec<(u32, u32)> {
        let cells = sheet.cells.busy();
        let cells = cells.filter(|(_, cell)| cell.formula.is_some() && cell.spill.is_some());
        cells
            .filter(|(_, cell)| cell.value == CellValue::Error(CellError::Spill))
            .map(|(&at, _)| at)
            .collect()
    }

    fn cell(value: f64) -> Cell {
        Cell {
            value: CellValue::Number(value),
            ..Cell::default()
        }
    }

    fn limits(max_materialized_cells: usize) -> Arc<SecurityLimits> {
        Arc::new(SecurityLimits {
            max_materialized_cells,
            ..SecurityLimits::default()
        })
    }

    /// `=SEQUENCE(3)` in E1 with its results, that stay there during an edit: on request
    /// only, or because the claim in A1 takes the room. D1:D3 has 42, 50 and 60, and B2 50.
    fn book(mode: Mode) -> EditSession {
        let mut s = EditSession::new_blank(false);
        let claim = |last, col| Cell {
            formula: Some("SEQUENCE(3)".into()),
            spill: Some(Arc::default()),
            array_range: Some(MergedRange::clamped(0, col, last, col)),
            ..cell(1.)
        };
        let sheet = &mut s.wb.sheets[0];
        sheet.set_cell(0, 0, claim(99, 0));
        sheet.set_cell(0, 4, claim(2, 4));
        for (row, col, value) in [
            (1, 4, 2.),
            (2, 4, 3.),
            (0, 3, 42.),
            (1, 3, 50.),
            (2, 3, 60.),
            (1, 1, 50.),
        ] {
            sheet.set_cell(row, col, cell(value));
        }
        s.wb.limits = limits(102);
        s.wb.calculation.mode = mode;
        assert!(s.results_to_keep(0).iter().any(|(at, _)| *at == FORMULA));
        s
    }

    fn books() -> [EditSession; 2] {
        [Mode::Manual, Mode::Automatic].map(book)
    }

    fn results(s: &EditSession) -> [String; 4] {
        [0, 1, 2, 3].map(|row| {
            let cell = s.wb.sheets[0].get_cell(row, 4);
            cell.map_or(String::new(), |cell| cell.value.to_plain_string())
        })
    }

    /// Calculate with room for everything.
    fn work_out(s: &mut EditSession) {
        s.set_workbook_limits(&limits(10_000));
        s.recalculate_with_date(None).unwrap();
    }

    fn history(s: &EditSession) -> (u64, usize, usize, usize, bool) {
        let pending = s.pending_range.is_some();
        let (undo, redo) = (s.undo_stack.len(), s.redo_stack.len());
        (s.revision, undo, redo, s.history_bytes, pending)
    }

    /// The edit changes nothing at all.
    fn refused(s: &mut EditSession, why: &str, edit: impl FnOnce(&mut EditSession) -> Result<()>) {
        let (before, steps) = (s.snapshot(), history(s));
        let error = edit(s).unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot()));
        assert_eq!(history(s), steps);
    }

    type Edit = fn(&mut EditSession) -> Result<()>;

    fn across(s: &mut EditSession, area: MergedRange, spec: Series<'_>) -> Result<()> {
        s.fill_series(0, area, &spec).map(drop)
    }

    fn by_one() -> Series<'static> {
        Series {
            rows: true,
            mode: Kind::Linear,
            step: 1.,
            stop: None,
            friday_weekend: false,
            lists: "",
            seeds: None,
        }
    }

    fn paste(s: &mut EditSession, last: u32, text: &str) -> Result<()> {
        let clip = Clip::from_text(text).unwrap();
        let area = MergedRange::clamped(0, 4, last, 4);
        s.paste(0, area, &clip, PasteMode::Values).map(drop)
    }

    #[test]
    fn fills_do_not_go_over_results_that_stay() {
        use FillDirection::{Down, Right};
        let edits: [Edit; 6] = [
            |s| s.fill_range(0, 1, 4, 1, 4, Right).map(drop),
            |s| s.fill_range(0, 1, 3, 2, 4, Right).map(drop),
            // From the formula, which is not written itself.
            |s| s.fill_range(0, 0, 4, 3, 4, Down).map(drop),
            |s| s.fill_range(0, 2, 4, 2, 4, Down).map(drop),
            |s| {
                let day = CivilDate::new(2026, 6, 15).unwrap();
                s.fill_range_on(0, 1, 4, 1, 4, Right, day).map(drop)
            },
            |s| across(s, MergedRange::clamped(1, 1, 1, 5), by_one()),
        ];
        for mut s in books() {
            for edit in edits {
                refused(&mut s, INPUT_SPILL_MESSAGE, edit);
            }
            // The same value is new content, too.
            s.wb.sheets[0].set_cell(1, 3, cell(2.));
            refused(&mut s, INPUT_SPILL_MESSAGE, edits[0]);
        }
    }

    #[test]
    fn cells_that_a_fill_leaves_alone_are_in_nobodys_way() {
        for mut s in books() {
            // It stops right before the result.
            let spec = Series {
                stop: Some(52.),
                ..by_one()
            };
            across(&mut s, MergedRange::clamped(1, 1, 1, 5), spec).unwrap();
            // What is there already is where it starts, and nothing is written there.
            across(&mut s, MergedRange::clamped(1, 4, 1, 6), by_one()).unwrap();
            assert_eq!(results(&s), ["1", "2", "3", ""]);
            work_out(&mut s);
            assert_eq!(results(&s), ["1", "2", "3", ""]);
            let value = |col| s.wb.sheets[0].get_cell(1, col).unwrap().value.clone();
            assert_eq!(
                [2, 3, 5, 6].map(value),
                [51., 52., 3., 4.].map(CellValue::Number)
            );
        }
        // A hidden row.
        let mut s = book(Mode::Manual);
        s.wb.sheets[0].filter_hidden_rows.insert(1);
        let right = FillDirection::Right;
        s.fill_range(0, 1, 4, 1, 4, right).unwrap();
        assert_eq!(results(&s), ["1", "2", "3", ""]);
    }

    #[test]
    fn all_of_the_results_can_be_filled() {
        let down = || Series {
            rows: false,
            seeds: Some(1),
            ..by_one()
        };
        let edits: [(Edit, [&str; 4]); 2] = [
            (
                |s| {
                    let right = FillDirection::Right;
                    s.fill_range(0, 0, 4, 2, 4, right).map(drop)
                },
                ["42", "50", "60", ""],
            ),
            (
                |s| {
                    let area = MergedRange::clamped(0, 3, 2, 4);
                    across(s, area, by_one())
                },
                ["43", "51", "61", ""],
            ),
        ];
        for (edit, wanted) in edits {
            for mut s in books() {
                edit(&mut s).unwrap();
                assert_eq!(results(&s), wanted);
                work_out(&mut s);
                assert_eq!(results(&s), wanted);
            }
        }
        // But not by going on from the formula.
        for mut s in books() {
            let area = MergedRange::clamped(0, 4, 3, 4);
            refused(&mut s, INPUT_SPILL_MESSAGE, |s| across(s, area, down()));
        }
    }

    #[test]
    fn old_results_go_away_with_their_formula() {
        let edits: [(Edit, [&str; 4]); 9] = [
            (
                |s| s.set_cell_input(0, 0, 4, "=SEQUENCE(2)").map(drop),
                ["1", "2", "", ""],
            ),
            (
                |s| s.set_cell_input(0, 0, 4, "42").map(drop),
                ["42", "", "", ""],
            ),
            (
                |s| s.set_cell_input(0, 0, 4, "").map(drop),
                ["", "", "", ""],
            ),
            (|s| paste(s, 0, "42"), ["42", "", "", ""]),
            (|s| paste(s, 1, "42\n50"), ["42", "50", "", ""]),
            (
                |s| {
                    let right = FillDirection::Right;
                    s.fill_range(0, 0, 4, 0, 4, right).map(drop)
                },
                ["42", "", "", ""],
            ),
            (
                |s| across(s, MergedRange::clamped(0, 3, 0, 4), by_one()),
                ["43", "", "", ""],
            ),
            (|s| s.clear_range(0, 0, 4, 0, 4).map(drop), ["", "", "", ""]),
            (
                |s| {
                    let areas = [(0, 4), (2, 4)];
                    let areas = areas.map(|(r, c)| MergedRange::clamped(r, c, r, c));
                    s.clear_areas(0, &areas)
                },
                ["", "", "", ""],
            ),
        ];
        for (n, (edit, wanted)) in edits.into_iter().enumerate() {
            for mut s in books() {
                edit(&mut s).unwrap();
                // Nothing old is there, also before the next calculation.
                let now = results(&s);
                for (now, wanted) in now.iter().zip(wanted).skip(1) {
                    assert!(now.is_empty() || now == wanted, "{n}: {now}");
                }
                assert!(s.undo());
                assert_eq!(results(&s), ["1", "2", "3", ""], "{n}");
                assert!(s.redo());
                assert_eq!(results(&s), now, "{n}");
                work_out(&mut s);
                assert_eq!(results(&s), wanted, "{n}");
            }
        }
    }

    #[test]
    fn a_replaced_formula_takes_its_old_results_along() {
        let options = FindOptions {
            formulas: true,
            ..Default::default()
        };
        let place = ReplaceIn::Cell(0, 0, 4);
        for mut s in books() {
            let report = s.replace("(3)", "(2)", options, place).unwrap();
            assert_eq!((report.cells, report.left), (1, 0));
            work_out(&mut s);
            assert_eq!(results(&s), ["1", "2", "", ""]);
        }
    }

    #[test]
    fn a_damaged_range_has_the_same_results_for_every_command() {
        let mut s = book(Mode::Manual);
        let sheet = &mut s.wb.sheets[0];
        let text = |text: &str| Cell {
            value: CellValue::text(text),
            ..Cell::default()
        };
        sheet.set_cell(1, 4, text("wrod"));
        sheet.set_cell(1, 6, text("wrod"));
        // It starts after the formula, and ends before that.
        sheet.get_cell_mut(0, 4).unwrap().array_range = Some(MergedRange {
            start_row: 9,
            start_col: 9,
            end_row: 2,
            end_col: 4,
        });
        let texts = s.spelling_text(0);
        assert_eq!(texts, [(TextPlace::Cell(1, 6), "wrod".to_owned())]);
        let sheet = ReplaceIn::Sheet(0);
        let report = s.replace("wrod", "word", FindOptions::default(), sheet);
        let report = report.unwrap();
        assert_eq!((report.cells, report.left), (1, 1));
        assert_eq!(results(&s), ["1", "wrod", "3", ""]);
        let right = FillDirection::Right;
        refused(&mut s, INPUT_SPILL_MESSAGE, |s| {
            s.fill_range(0, 2, 4, 2, 4, right).map(drop)
        });
        s.set_cell_input(0, 0, 4, "42").unwrap();
        assert_eq!(results(&s), ["42", "", "", ""]);
    }

    #[test]
    fn nothing_goes_away_that_may_not_be_a_result() {
        let changes: [fn(&mut Sheet); 3] = [
            |sheet| sheet.merged_cells.push(MergedRange::clamped(1, 4, 1, 5)),
            |sheet| {
                let run = RichTextRun {
                    text: "typed".into(),
                    font: None,
                };
                let cell = Cell {
                    value: CellValue::RichText(vec![run].into()),
                    ..Cell::default()
                };
                sheet.set_cell(1, 4, cell);
            },
            // The claim of another formula.
            |sheet| {
                let other = Cell {
                    formula: Some("SEQUENCE(1,2)".into()),
                    spill: Some(Arc::default()),
                    array_range: Some(MergedRange::clamped(1, 2, 1, 4)),
                    ..cell(1.)
                };
                sheet.set_cell(1, 2, other);
            },
        ];
        for change in changes {
            let mut s = book(Mode::Manual);
            change(&mut s.wb.sheets[0]);
            refused(&mut s, RESULTS_UNCLEAR_MESSAGE, |s| {
                s.set_cell_input(0, 0, 4, "42").map(drop)
            });
            refused(&mut s, RESULTS_UNCLEAR_MESSAGE, |s| {
                s.clear_range(0, 0, 4, 0, 4).map(drop)
            });
        }
        // A locked cell.
        let mut s = book(Mode::Manual);
        let style = CellStyle {
            unlocked: true,
            ..Default::default()
        };
        let style = s.wb.add_style(style);
        let sheet = &mut s.wb.sheets[0];
        sheet.get_cell_mut(0, 4).unwrap().style_id = style;
        sheet.protected = true;
        refused(&mut s, "locked", |s| {
            s.set_cell_input(0, 0, 4, "42").map(drop)
        });
    }

    #[test]
    fn a_claim_on_very_many_cells_needs_all_of_them() {
        let last = MAX_RANGE_EDIT_CELLS as u32;
        for is_full in [false, true] {
            let mut s = book(Mode::Manual);
            s.wb.limits = limits(MAX_RANGE_EDIT_CELLS * 2);
            let sheet = &mut s.wb.sheets[0];
            let area = MergedRange::clamped(0, 4, last, 4);
            sheet.get_cell_mut(0, 4).unwrap().array_range = Some(area);
            if is_full {
                for row in 3..=last {
                    sheet.set_cell(row, 4, cell(1.));
                }
                s.set_cell_input(0, 0, 4, "42").unwrap();
                assert_eq!(results(&s), ["42", "", "", ""]);
                assert!(s.wb.sheets[0].get_cell(last, 4).is_none());
            } else {
                refused(&mut s, RESULTS_UNCLEAR_MESSAGE, |s| {
                    s.set_cell_input(0, 0, 4, "42").map(drop)
                });
            }
        }
    }

    #[test]
    fn a_note_in_a_gap_of_the_results_stays() {
        let edits: [Edit; 7] = [
            |s| s.set_cell_input(0, 0, 4, "42").map(drop),
            |s| paste(s, 0, "42"),
            |s| paste(s, 1, "42\n50"),
            |s| {
                let right = FillDirection::Right;
                s.fill_range(0, 0, 4, 0, 4, right).map(drop)
            },
            |s| across(s, MergedRange::clamped(0, 3, 0, 4), by_one()),
            |s| s.clear_range(0, 0, 4, 0, 4).map(drop),
            |s| {
                let options = FindOptions {
                    formulas: true,
                    ..Default::default()
                };
                let place = ReplaceIn::Cell(0, 0, 4);
                s.replace("(3)", "(2)", options, place).map(drop)
            },
        ];
        let mut s = book(Mode::Manual);
        let sheet = &mut s.wb.sheets[0];
        let damaged = MergedRange::clamped(0, 4, 999, 4);
        sheet.get_cell_mut(0, 4).unwrap().array_range = Some(damaged);
        let note = Cell {
            value: CellValue::text("note"),
            ..Cell::default()
        };
        sheet.set_cell(499, 4, note);
        for edit in edits {
            refused(&mut s, RESULTS_UNCLEAR_MESSAGE, edit);
        }
        // To clear a result says nothing about the note.
        s.clear_range(0, 1, 4, 1, 4).unwrap();
        refused(&mut s, RESULTS_UNCLEAR_MESSAGE, edits[0]);
        // All of it can go if somebody says so.
        s.clear_range(0, 0, 4, 999, 4).unwrap();
        assert!(s.wb.sheets[0].get_cell(499, 4).is_none());
    }

    #[test]
    fn a_picture_among_the_results_stays() {
        let mut s = book(Mode::Manual);
        let picture = crate::picture::CellPicture {
            index: 1,
            picture: crate::picture::Picture::new(vec![1, 2, 3].into()),
            description: None,
        };
        let cell = Cell {
            value: CellValue::Error(CellError::Value),
            picture: Some(Arc::new(picture)),
            ..Cell::default()
        };
        s.wb.sheets[0].set_cell(1, 4, cell);
        refused(&mut s, RESULTS_UNCLEAR_MESSAGE, |s| {
            s.set_cell_input(0, 0, 4, "42").map(drop)
        });
        let cell = s.wb.sheets[0].get_cell(1, 4).unwrap();
        assert!(cell.picture().is_some());
    }

    #[test]
    fn a_formula_can_change_after_a_result_was_cleared() {
        let mut s = book(Mode::Manual);
        for row in [1, 2] {
            s.clear_range(0, row, 4, row, 4).unwrap();
            let mut s = EditSession::from_workbook(s.workbook().clone());
            assert!(s.wb.sheets[0].get_cell(row, 4).is_none());
            s.set_cell_input(0, 0, 4, "42").unwrap();
            assert_eq!(results(&s), ["42", "", "", ""]);
        }
        assert!(s.undo());
        assert_eq!(results(&s), ["1", "", "3", ""]);
        // That says nothing about a range with more gaps than that.
        let sheet = &mut s.wb.sheets[0];
        let damaged = MergedRange::clamped(0, 4, 9, 4);
        sheet.get_cell_mut(0, 4).unwrap().array_range = Some(damaged);
        refused(&mut s, RESULTS_UNCLEAR_MESSAGE, |s| {
            s.set_cell_input(0, 0, 4, "42").map(drop)
        });
        // The next calculation brings all of them back.
        let mut s = book(Mode::Manual);
        s.clear_range(0, 1, 4, 1, 4).unwrap();
        work_out(&mut s);
        assert_eq!(results(&s), ["1", "2", "3", ""]);
    }

    #[test]
    fn a_calculation_that_ran_out_of_steps_keeps_what_was_cleared() {
        let (mut restored, mut worked_out) = (0, 0);
        for max_steps in (0..100).chain([100_000]) {
            let mut s = book(Mode::Manual);
            s.wb.limits = limits(10_000);
            s.clear_range(0, 1, 4, 1, 4).unwrap();
            s.set_eval_limits(EvalLimits {
                max_steps,
                ..EvalLimits::default()
            });
            let report = s.recalculate_with_date(None).unwrap();
            let sheet = &s.wb.sheets[0];
            let cleared = sheet
                .get_cell(0, 4)
                .unwrap()
                .spill
                .as_ref()
                .unwrap()
                .cleared;
            match results(&s).each_ref().map(String::as_str) {
                ["1", "", "3", ""] => {
                    assert!(report.timed_out);
                    assert_eq!(cleared, 1);
                    restored += 1;
                }
                ["1", "2", "3", ""] => {
                    assert_eq!(cleared, 0);
                    worked_out += 1;
                }
                _ => continue,
            }
            let before = results(&s);
            s.set_cell_input(0, 0, 4, "42").unwrap();
            assert_eq!(results(&s), ["42", "", "", ""], "{max_steps}");
            assert!(s.undo());
            assert_eq!(results(&s), before);
            assert!(s.redo());
            assert_eq!(results(&s), ["42", "", "", ""]);
        }
        assert!(restored > 0 && worked_out > 0, "{restored} {worked_out}");
    }

    /// The results of a formula in A1, in rows or in columns, with a gap that nobody knows.
    fn line(in_rows: bool, count: u32, gap: Option<u32>) -> EditSession {
        let mut s = EditSession::new_blank(false);
        s.wb.calculation.mode = Mode::Manual;
        let place = |n| if in_rows { (n, 0) } else { (0, n) };
        let sheet = &mut s.wb.sheets[0];
        for n in (0..count).filter(|n| Some(*n) != gap) {
            let (row, col) = place(n);
            sheet.set_cell(row, col, cell(f64::from(n + 1)));
        }
        let (row, col) = place(count - 1);
        let formula = sheet.get_cell_mut(0, 0).unwrap();
        formula.formula = Some("SEQUENCE(3)".into());
        formula.spill = Some(Arc::default());
        formula.array_range = Some(MergedRange::clamped(0, 0, row, col));
        s
    }

    fn shown(s: &EditSession, in_rows: bool) -> Vec<String> {
        let places = (0..6).map(|n| if in_rows { (n, 0) } else { (0, n) });
        let cells = places.map(|(row, col)| s.wb.sheets[0].get_cell(row, col));
        let texts = cells.map(|c| c.map_or(String::new(), |c| c.value.to_plain_string()));
        texts.collect()
    }

    #[test]
    fn rows_and_columns_in_results_leave_them_known() {
        type Step = (bool, u32, u32);
        fn change(s: &mut EditSession, in_rows: bool, (adds, at, count): Step) {
            let done = match (in_rows, adds) {
                (true, true) => s.insert_rows(0, at, count),
                (true, false) => s.delete_rows(0, at, count),
                (false, true) => s.insert_cols(0, at, count),
                (false, false) => s.delete_cols(0, at, count),
            };
            done.unwrap();
        }
        let clear = |s: &mut EditSession, in_rows: bool, n: u32| {
            let (row, col) = if in_rows { (n, 0) } else { (0, n) };
            s.clear_range(0, row, col, row, col).unwrap();
        };
        // What is cleared first, what goes in or out, and what is left.
        let cases: [(Option<u32>, &[Step], [&str; 6]); 6] = [
            (None, &[(true, 1, 1)], ["1", "", "2", "3", "", ""]),
            (None, &[(true, 1, 2)], ["1", "", "", "2", "3", ""]),
            (Some(1), &[(false, 1, 1)], ["1", "3", "", "", "", ""]),
            (Some(1), &[(false, 2, 1)], ["1", "", "", "", "", ""]),
            (Some(1), &[(true, 2, 1)], ["1", "", "", "3", "", ""]),
            (
                Some(1),
                &[(true, 1, 1), (false, 2, 1)],
                ["1", "", "3", "", "", ""],
            ),
        ];
        for in_rows in [true, false] {
            for (cleared, steps, wanted) in cases {
                let mut s = line(in_rows, 3, None);
                if let Some(n) = cleared {
                    clear(&mut s, in_rows, n);
                }
                for &step in steps {
                    change(&mut s, in_rows, step);
                }
                assert_eq!(shown(&s, in_rows), wanted);
                let edit = |s: &mut EditSession| {
                    s.set_cell_input(0, 0, 0, "42").unwrap();
                    assert_eq!(shown(s, in_rows), ["42", "", "", "", "", ""]);
                };
                edit(&mut s);
                assert!(s.undo());
                assert_eq!(shown(&s, in_rows), wanted);
                // The same after the change was undone, and done again.
                assert!(s.undo());
                edit(&mut s);
                assert!(s.undo());
                change(&mut s, in_rows, steps[steps.len() - 1]);
                assert!(s.undo() && s.redo());
                assert_eq!(shown(&s, in_rows), wanted);
                edit(&mut s);
            }
            // A gap that nobody made stays one, also beside one that is known.
            for step in [(true, 1, 1), (true, 4, 1), (false, 1, 1), (false, 4, 1)] {
                let mut s = line(in_rows, 6, Some(2));
                clear(&mut s, in_rows, 3);
                change(&mut s, in_rows, step);
                refused(&mut s, RESULTS_UNCLEAR_MESSAGE, |s| {
                    s.set_cell_input(0, 0, 0, "42").map(drop)
                });
            }
        }
    }

    #[test]
    fn a_replacement_looks_at_the_results_of_each_sheet_once() {
        let sheets = 60usize;
        let options = FindOptions {
            formulas: true,
            ..Default::default()
        };
        for only_last in [false, true] {
            let mut s = line(true, 3, None);
            s.wb.calculation.mode = Mode::Automatic;
            let first = s.wb.sheets[0].clone();
            for n in 1..sheets {
                let mut sheet = first.clone();
                sheet.name = format!("Copy {n}");
                s.wb.sheets.push(sheet);
            }
            if only_last {
                let last = s.wb.sheets.last_mut().unwrap();
                last.get_cell_mut(0, 0).unwrap().formula = Some("SEQUENCE(3,1)".into());
            }
            let found = if only_last { "3,1" } else { "(3)" };
            let with = if only_last { "2,1" } else { "(2)" };
            spill::SHEETS_SEEN.with(|seen| seen.set(0));
            let report = s.replace(found, with, options, ReplaceIn::Workbook);
            assert_eq!(report.unwrap().cells, if only_last { 1 } else { sheets });
            let seen = spill::SHEETS_SEEN.with(|seen| seen.get());
            assert_eq!(seen, sheets);
        }
    }

    fn area(name: &str) -> MergedRange {
        let (_, (a, b)) = parse_a1_cell_or_range(name).unwrap();
        let b = b.unwrap_or(a);
        MergedRange::clamped(a.row, a.col, b.row, b.col)
    }

    fn shift(s: &mut EditSession, from: (usize, &str), to: (usize, &str)) -> Result<()> {
        let at = area(to.1);
        s.move_range(from.0, area(from.1), to.0, (at.start_row, at.start_col))
            .map(drop)
    }

    /// The first rows of a column.
    fn column<const N: usize>(s: &EditSession, sheet: usize, col: u32) -> [String; N] {
        std::array::from_fn(|row| {
            let cell = s.wb.sheets[sheet].get_cell(row as u32, col);
            cell.map_or(String::new(), |cell| cell.value.to_plain_string())
        })
    }

    #[test]
    fn a_move_does_not_go_over_a_part_of_results_that_stay() {
        for mut s in books() {
            let mut other = EditSession::new_blank(false).wb.sheets[0].clone();
            other.name = "Other".into();
            other.set_cell(0, 0, cell(7.));
            s.wb.sheets.push(other);
            // A step to undo and one to do again.
            s.set_cell_input(1, 5, 5, "one").unwrap();
            s.set_cell_input(1, 5, 5, "two").unwrap();
            assert!(s.undo());
            // The first edit worked out the formula in A1. It takes all of the room again.
            let first = s.wb.sheets[0].get_cell_mut(0, 0).unwrap();
            first.array_range = Some(area("A1:A100"));
            s.ensure_complete().unwrap();
            let formula = (FORMULA, area("E1:E3"));
            assert!(s.results_to_keep(0).contains(&formula));
            s.watch_commits();
            for (from, to) in [
                ((0, "B2"), (0, "E2")),
                ((0, "B2"), (0, "E3")),
                // The formula goes away, but not all of its results.
                ((0, "B2"), (0, "E1")),
                ((0, "D1:D2"), (0, "E1")),
                ((0, "D2:D3"), (0, "E3")),
                ((0, "C2:D2"), (0, "D2")),
                // An empty cell, too.
                ((0, "H8"), (0, "E2")),
                ((1, "A1"), (0, "E2")),
            ] {
                refused(&mut s, INPUT_SPILL_MESSAGE, |s| shift(s, from, to));
            }
            assert_eq!(s.take_commit(), Commit::None);
            work_out(&mut s);
            assert_eq!(results(&s), ["1", "2", "3", ""]);
            assert_eq!(column(&s, 0, 1), ["", "50", ""]);
            assert_eq!(column(&s, 0, 3), ["42", "50", "60"]);
            assert_eq!(column(&s, 1, 0), ["7"]);
        }
    }

    #[test]
    fn a_part_of_results_that_stay_does_not_move() {
        for mut s in books() {
            for from in ["E1", "E2", "E3", "E1:E2", "E2:E3", "D1:E2", "E2:F9"] {
                for to in ["H1", "E6"] {
                    refused(&mut s, MOVE_RESULTS_MESSAGE, |s| {
                        shift(s, (0, from), (0, to))
                    });
                }
            }
            // Over its own place.
            refused(&mut s, MOVE_RESULTS_MESSAGE, |s| {
                shift(s, (0, "E1:E2"), (0, "E2"))
            });
            work_out(&mut s);
            assert_eq!(results(&s), ["1", "2", "3", ""]);
        }
    }

    #[test]
    fn other_cells_move_past_results_that_stay() {
        for mut s in books() {
            shift(&mut s, (0, "B2"), (0, "E4")).unwrap();
            shift(&mut s, (0, "D1:D3"), (0, "F1")).unwrap();
            assert_eq!(results(&s), ["1", "2", "3", "50"]);
            work_out(&mut s);
            assert_eq!(results(&s), ["1", "2", "3", "50"]);
            assert_eq!(column(&s, 0, 5), ["42", "50", "60"]);
        }
    }

    #[test]
    fn a_move_can_replace_a_formula_with_all_of_its_results() {
        for mut s in books() {
            shift(&mut s, (0, "D1:D3"), (0, "E1")).unwrap();
            assert_eq!(results(&s), ["42", "50", "60", ""]);
            assert!(s.undo());
            assert_eq!(results(&s), ["1", "2", "3", ""]);
            assert_eq!(column(&s, 0, 3), ["42", "50", "60"]);
            assert!(s.redo());
            work_out(&mut s);
            assert_eq!(results(&s), ["42", "50", "60", ""]);
        }
    }

    #[test]
    fn a_formula_moves_with_all_of_its_results() {
        // Away, one cell further over its own place, back over other cells, and with others.
        for (from, to, col, first, others) in [
            ("E1:E3", "H1", 7, 0, None),
            ("E1:E3", "E2", 4, 1, None),
            ("E1:E3", "D1", 3, 0, None),
            ("D1:E3", "E1", 5, 0, Some(4)),
            ("E1:F4", "D1", 3, 0, None),
        ] {
            for mut s in books() {
                let wanted = |s: &EditSession| {
                    let moved: [String; 5] = column(s, 0, col);
                    let mut all = [""; 5];
                    all[first..first + 3].copy_from_slice(&["1", "2", "3"]);
                    assert_eq!(moved, all, "{from} {to}");
                    if let Some(other) = others {
                        assert_eq!(column(s, 0, other), ["42", "50", "60"]);
                    } else if col != 4 {
                        assert_eq!(results(s), ["", "", "", ""]);
                    }
                    let (at, sheet) = (first as u32, &s.wb.sheets[0]);
                    let formula = sheet.get_cell(at, col).unwrap();
                    assert_eq!(formula.formula.as_deref(), Some("SEQUENCE(3)"));
                    let own = MergedRange::clamped(at, col, at + 2, col);
                    assert_eq!(formula.array_range, Some(own));
                };
                shift(&mut s, (0, from), (0, to)).unwrap();
                wanted(&s);
                assert!(s.undo());
                assert_eq!(results(&s), ["1", "2", "3", ""]);
                assert_eq!(column(&s, 0, 3), ["42", "50", "60"]);
                assert!(s.redo());
                wanted(&s);
                work_out(&mut s);
                wanted(&s);
            }
        }
    }

    #[test]
    fn results_that_stay_move_to_another_sheet() {
        for mut s in books() {
            let mut other = EditSession::new_blank(false).wb.sheets[0].clone();
            other.name = "Other".into();
            s.wb.sheets.push(other);
            shift(&mut s, (0, "E1:E3"), (1, "B1")).unwrap();
            assert_eq!(results(&s), ["", "", "", ""]);
            assert_eq!(column(&s, 1, 1), ["1", "2", "3", ""]);
            work_out(&mut s);
            assert_eq!(results(&s), ["", "", "", ""]);
            assert_eq!(column(&s, 1, 1), ["1", "2", "3", ""]);
        }
    }

    #[test]
    fn a_cleared_result_stays_cleared_on_the_way() {
        let mut s = book(Mode::Manual);
        s.clear_range(0, 1, 4, 1, 4).unwrap();
        shift(&mut s, (0, "E1:E3"), (0, "H1")).unwrap();
        assert_eq!(column(&s, 0, 7), ["1", "", "3"]);
        // All of them are still known.
        s.set_cell_input(0, 0, 7, "42").unwrap();
        assert_eq!(column(&s, 0, 7), ["42", "", ""]);
    }

    #[test]
    fn results_move_only_if_nothing_else_can_be_among_them() {
        let book = |cells: &[(u32, u32)], claims: &[(u32, u32, u32, u32)]| {
            let mut s = EditSession::new_blank(false);
            s.wb.calculation.mode = Mode::Manual;
            let sheet = &mut s.wb.sheets[0];
            for &(row, col) in cells {
                sheet.set_cell(row, col, cell(5.));
            }
            for &(row, col, end_row, end_col) in claims {
                let claim = Cell {
                    formula: Some("SEQUENCE(3)".into()),
                    spill: Some(Arc::default()),
                    array_range: Some(MergedRange::clamped(row, col, end_row, end_col)),
                    ..cell(1.)
                };
                sheet.set_cell(row, col, claim);
            }
            s
        };
        // A gap that nobody knows, and two formulas for the same cells.
        let gap = book(&[(1, 4), (2, 4), (4, 4)], &[(0, 4, 4, 4)]);
        let twice = book(&[(1, 5), (2, 5), (2, 4)], &[(0, 5, 2, 5), (1, 4, 2, 5)]);
        for mut s in [gap, twice] {
            for to in ["E2", "H1"] {
                refused(&mut s, RESULTS_UNCLEAR_MESSAGE, |s| {
                    shift(s, (0, "E1:F5"), (0, to))
                });
            }
        }
        let mut s = book(&[(1, 4), (2, 4)], &[(0, 4, 2, 4)]);
        s.wb.sheets[0].merged_cells.push(area("E3:F3"));
        refused(&mut s, RESULTS_UNCLEAR_MESSAGE, |s| {
            shift(s, (0, "E1:F3"), (0, "H1"))
        });
        // A claim on the whole sheet keeps everything in its place, without a look at each cell.
        let mut s = book(&[(7, 7)], &[(0, 0, MAX_EXCEL_ROWS - 1, MAX_EXCEL_COLS - 1)]);
        refused(&mut s, MOVE_RESULTS_MESSAGE, |s| {
            shift(s, (0, "H8"), (0, "J8"))
        });
    }

    #[test]
    fn a_damaged_range_takes_nothing_from_other_cells_on_the_way() {
        for mode in [Mode::Manual, Mode::Automatic] {
            let mut s = book(mode);
            s.wb.limits = limits(10_000);
            let sheet = &mut s.wb.sheets[0];
            sheet.cells.remove(&(0, 0));
            // The results are right of D1:D3, whatever the file says.
            sheet.get_cell_mut(0, 4).unwrap().array_range = Some(area("D1:E3"));
            shift(&mut s, (0, "D1:E3"), (0, "H1")).unwrap();
            assert_eq!(column(&s, 0, 7), ["42", "50", "60"], "{mode:?}");
            assert_eq!(column(&s, 0, 8), ["1", "2", "3"], "{mode:?}");
            assert_eq!(column(&s, 0, 3), ["", "", ""], "{mode:?}");
        }
    }

    #[test]
    fn rows_that_are_made_in_columns_leave_results_whole() {
        for mut s in books() {
            for row in [1, 2] {
                refused(&mut s, MOVE_RESULTS_MESSAGE, |s| {
                    s.insert_cells(0, row, 4..=5)
                });
            }
            // Beside them, and then above them.
            s.insert_cells(0, 1, 3..=3).unwrap();
            assert_eq!(column(&s, 0, 3), ["42", "", "50", "60"]);
            assert_eq!(results(&s), ["1", "2", "3", ""]);
            s.insert_cells(0, 0, 4..=4).unwrap();
            assert_eq!(results(&s), ["", "1", "2", "3"]);
            work_out(&mut s);
            assert_eq!(results(&s), ["", "1", "2", "3"]);
        }
    }

    #[test]
    fn cells_are_not_shifted_through_results() {
        let mut s = book(Mode::Manual);
        // The file leaves out the cell with the formula.
        let formula = s.wb.sheets[0].get_cell_mut(0, 4).unwrap();
        formula.array_range = Some(area("E2:E3"));
        refused(&mut s, "split an array formula or spill", |s| {
            s.shift_cells(0, area("E2"), true, false).map(drop)
        });
        s.shift_cells(0, area("E1"), true, false).unwrap();
        assert_eq!(results(&s), ["", "1", "2", "3"]);
    }

    #[test]
    fn results_with_a_damaged_range_follow_their_formula() {
        type Shift = fn(&mut EditSession, bool, MergedRange) -> Result<RecalcReport>;
        let shifts: [(bool, Shift); 4] = [
            (true, |s, in_rows, at| s.shift_cells(0, at, in_rows, true)),
            (false, |s, in_rows, at| s.shift_cells(0, at, in_rows, false)),
            (true, |s, in_rows, _| match in_rows {
                true => s.delete_rows(0, 0, 1),
                false => s.delete_cols(0, 0, 1),
            }),
            (false, |s, in_rows, _| match in_rows {
                true => s.insert_rows(0, 0, 1),
                false => s.insert_cols(0, 0, 1),
            }),
        ];
        for in_rows in [true, false] {
            // `=SEQUENCE(3)` in E2 with E2:E4 and 50 in E5, or the same across in row 5.
            let place = |n: u32| if in_rows { (n, 4) } else { (4, n) };
            let block = |first: u32| {
                let ((row, col), (end_row, end_col)) = (place(first), place(first + 2));
                MergedRange::clamped(row, col, end_row, end_col)
            };
            let book = |damaged| {
                let mut s = EditSession::new_blank(false);
                s.wb.calculation.mode = Mode::Manual;
                let sheet = &mut s.wb.sheets[0];
                for (n, value) in [(1, 1.), (2, 2.), (3, 3.), (4, 50.)] {
                    let (row, col) = place(n);
                    sheet.set_cell(row, col, cell(value));
                }
                let (row, col) = place(1);
                let formula = sheet.get_cell_mut(row, col).unwrap();
                let text = if in_rows {
                    "SEQUENCE(3)"
                } else {
                    "SEQUENCE(1,3)"
                };
                formula.formula = Some(text.into());
                formula.spill = Some(Arc::default());
                formula.array_range = Some(damaged);
                s
            };
            let shown = |s: &EditSession| -> Vec<String> {
                let cells = (0..6).map(place);
                let cells = cells.map(|(row, col)| s.wb.sheets[0].get_cell(row, col));
                let texts = cells.map(|c| c.map_or(String::new(), |c| c.value.to_plain_string()));
                texts.collect()
            };
            // It starts beside the formula, or after it.
            let beside = if in_rows { "D2:E4" } else { "B4:D5" };
            let after = if in_rows { "E3:E4" } else { "C5:D5" };
            for damaged in [beside, after].map(area) {
                for (i, (deletes, shift)) in shifts.into_iter().enumerate() {
                    let mut s = book(damaged);
                    let (row, col) = place(0);
                    let at = MergedRange::clamped(row, col, row, col);
                    let before = s.snapshot();
                    shift(&mut s, in_rows, at).unwrap();
                    let (first, wanted) = if deletes {
                        (0, ["1", "2", "3", "50", "", ""])
                    } else {
                        (2, ["", "", "1", "2", "3", "50"])
                    };
                    let check = |s: &EditSession| {
                        assert_eq!(shown(s), wanted, "{in_rows} {damaged:?} {i}");
                        let (row, col) = place(first);
                        let formula = s.wb.sheets[0].get_cell(row, col).unwrap();
                        assert!(formula.formula.is_some());
                        assert_eq!(formula.array_range, Some(block(first)));
                    };
                    check(&s);
                    assert!(s.undo());
                    assert!(s.wb.sheets[0].cells == before.sheets[0].cells);
                    assert!(s.redo());
                    check(&s);
                    s.recalculate_with_date(None).unwrap();
                    check(&s);
                }
                // Through the results.
                for delete in [true, false] {
                    let mut s = book(damaged);
                    let (row, col) = place(2);
                    let at = MergedRange::clamped(row, col, row, col);
                    refused(&mut s, "split an array formula or spill", |s| {
                        s.shift_cells(0, at, in_rows, delete).map(drop)
                    });
                }
            }
        }
    }

    /// A table without a header, with 5 in each row of its last column. A formula starts the
    /// other range. Somebody cleared all of its results, which stay there as in [`book`].
    fn with_table(mode: Mode, table: &str, claim: &str) -> EditSession {
        let (table, claim) = (area(table), area(claim));
        let mut s = EditSession::new_blank(false);
        for row in table.start_row..=table.end_row {
            s.wb.sheets[0].set_cell(row, table.end_col, cell(5.));
        }
        let plain = TableCreateOptions {
            header_row: false,
            ..TableCreateOptions::default()
        };
        let (r1, c1, r2, c2) = (
            table.start_row,
            table.start_col,
            table.end_row,
            table.end_col,
        );
        s.create_table(0, r1, c1, r2, c2, plain).unwrap();
        let rows = claim.end_row - claim.start_row + 1;
        let cols = claim.end_col - claim.start_col + 1;
        let formula = |text: String, area: MergedRange| Cell {
            formula: Some(text.into()),
            spill: Some(Arc::new(Spill {
                cleared: spill::size_of(area) - 1,
                ..Spill::default()
            })),
            array_range: Some(area),
            ..cell(1.)
        };
        let sheet = &mut s.wb.sheets[0];
        sheet.set_cell(0, 0, formula("SEQUENCE(3)".into(), area("A1:A100")));
        let own = formula(format!("SEQUENCE({rows},{cols})"), claim);
        sheet.set_cell(claim.start_row, claim.start_col, own);
        s.wb.limits = limits(102);
        s.wb.calculation.mode = mode;
        let at = (claim.start_row, claim.start_col);
        assert!(s.results_to_keep(0).contains(&(at, claim)));
        s
    }

    fn set_table(s: &mut EditSession, header_row: bool, total_row: bool) -> Result<()> {
        let table = &s.wb.sheets[0].tables[0];
        let (id, setup) = (table.id, TableSetup::of(table));
        let setup = TableSetup {
            header_row,
            total_row,
            ..setup
        };
        s.change_table(0, id, &setup)
    }

    fn text_at(s: &EditSession, name: &str) -> String {
        let at = area(name);
        let cell = s.wb.sheets[0].get_cell(at.start_row, at.start_col);
        cell.map_or(String::new(), |cell| cell.value.to_plain_string())
    }

    #[test]
    fn a_header_does_not_go_among_results_that_stay() {
        for mode in [Mode::Manual, Mode::Automatic] {
            // E3 is empty, and the results still want it. The header gets a row of its own.
            let mut s = with_table(mode, "E4:F5", "E1:E3");
            let before = s.snapshot();
            set_table(&mut s, true, false).unwrap();
            let sheet = &s.wb.sheets[0];
            assert_eq!(sheet.tables[0].range, area("E4:F6"));
            let name = sheet.tables[0].columns[0].name.clone();
            assert_eq!(text_at(&s, "E4"), name);
            assert!(s.undo());
            assert!(s.wb.sheets[0].cells == before.sheets[0].cells);
            assert_eq!(s.wb.sheets[0].tables[0].range, area("E4:F5"));
            assert!(s.redo());
            work_out(&mut s);
            assert_eq!(text_at(&s, "E4"), name);
            assert_eq!(column(&s, 0, 4), ["1", "2", "3"]);

            // Results beside the table are in nobody's way.
            let mut s = with_table(mode, "E4:F5", "H1:H3");
            set_table(&mut s, true, false).unwrap();
            assert_eq!(s.wb.sheets[0].tables[0].range, area("E3:F5"));
            work_out(&mut s);
            assert_eq!(text_at(&s, "E3"), name);
            assert_eq!(column(&s, 0, 7), ["1", "2", "3"]);
        }
    }

    #[test]
    fn a_total_does_not_go_among_results_that_stay() {
        let stays = [Mode::Manual, Mode::Automatic].map(|mode| with_table(mode, "E3:F4", "D5:F5"));
        // Results that are taken back are in the way as well.
        let mut taken_back = with_table(Mode::Automatic, "E3:F4", "D5:F5");
        work_out(&mut taken_back);
        assert!(taken_back.results_to_keep(0).is_empty());
        for mut s in stays.into_iter().chain([taken_back]) {
            let before = s.snapshot();
            set_table(&mut s, false, true).unwrap();
            let totals = |s: &EditSession| ["E5", "F5", "D6"].map(|name| text_at(s, name));
            assert_eq!(text_at(&s, "E5"), "Total");
            assert_eq!(s.wb.sheets[0].tables[0].range, area("E3:F5"));
            assert!(s.undo());
            assert!(s.wb.sheets[0].cells == before.sheets[0].cells);
            assert!(s.redo());
            work_out(&mut s);
            assert_eq!(totals(&s), ["Total", "10", "1"]);
            assert_eq!(["E6", "F6"].map(|name| text_at(&s, name)), ["2", "3"]);
        }
    }

    #[test]
    fn a_table_row_through_results_is_refused() {
        for mode in [Mode::Manual, Mode::Automatic] {
            // A new row would be one of the results, too.
            let mut s = with_table(mode, "E4:F5", "E1:E9");
            for (header, total) in [(true, false), (false, true), (true, true)] {
                table_refused(&mut s, |s| set_table(s, header, total));
            }
            let id = s.wb.sheets[0].tables[0].id;
            let header = TableOptionsPatch {
                header_row: Some(true),
                ..Default::default()
            };
            let total = TableOptionsPatch {
                total_row: Some(true),
                ..Default::default()
            };
            for patch in [header, total] {
                refused(&mut s, INPUT_SPILL_MESSAGE, |s| {
                    s.update_table_options(0, id, &patch)
                });
            }
        }
    }

    #[test]
    fn a_new_table_writes_no_header_over_results_that_stay() {
        let create = |s: &mut EditSession, name: &str| {
            let at = area(name);
            let options = TableCreateOptions::default();
            s.create_table(
                0,
                at.start_row,
                at.start_col,
                at.end_row,
                at.end_col,
                options,
            )
            .map(drop)
        };
        for mut s in books() {
            refused(&mut s, INPUT_SPILL_MESSAGE, |s| create(s, "E2:F4"));
            refused(&mut s, INPUT_SPILL_MESSAGE, |s| create(s, "D3:F6"));
            // Nor in place of the formula with all of its results.
            refused(&mut s, INPUT_SPILL_MESSAGE, |s| create(s, "D1:F3"));
            work_out(&mut s);
            assert_eq!(results(&s), ["1", "2", "3", ""]);
            assert_eq!(column(&s, 0, 3), ["42", "50", "60"]);
        }
    }

    #[test]
    fn a_new_table_takes_no_results_in_any_mode() {
        for mode in [Mode::Automatic, Mode::Manual] {
            let mut s = EditSession::new_blank(false);
            type_in(
                &mut s,
                &[("D1", "Name"), ("E1", "Count"), ("E2", "=SEQUENCE(3)")],
            );
            s.wb.calculation.mode = mode;
            let shown = ["Count", "1", "2", "3"];
            assert_eq!(results(&s), shown);
            // All of them, the formula alone, some of them, and beside other cells.
            for name in ["E1:E4", "E2:E4", "E2:E3", "E3:E4", "D4:F6", "D1:F2"] {
                for header in [true, false] {
                    refused(&mut s, INPUT_SPILL_MESSAGE, |s| {
                        create_with(s, name, header, false)
                    });
                }
                table_refused(&mut s, |s| format_with_header(s, name));
            }
            s.recalculate_with_date(None).unwrap();
            assert_eq!(results(&s), shown);
            // Right beside them is fine.
            create_with(&mut s, "F1:G4", true, false).unwrap();
            s.recalculate_with_date(None).unwrap();
            assert_eq!(results(&s), shown);

            // An older array stays as well, and Excel opens no table with one.
            let mut s = with_array("A5:A7*2", "E5:E7", mode);
            for (name, header) in [("E4:F8", true), ("E5:F7", false), ("E7:F8", false)] {
                refused(&mut s, INPUT_SPILL_MESSAGE, |s| {
                    create_with(s, name, header, false)
                });
            }
            let first = s.wb.sheets[0].get_cell(4, 4).unwrap();
            assert_eq!(first.fixed_array(), Some(area("E5:E7")));
        }
    }

    #[test]
    fn a_formula_that_is_not_worked_out_yet_gets_no_table_over_it() {
        for mode in [Mode::Automatic, Mode::Manual] {
            // With a name in G2, it has one more result.
            let mut s = EditSession::new_blank(false);
            type_in(
                &mut s,
                &[("F2", "a"), ("E3", "=SEQUENCE(1+COUNTA(G2))"), ("F3", "5")],
            );
            s.wb.calculation.mode = mode;
            assert_eq!(text_at(&s, "E3"), "1");
            table_refused(&mut s, |s| create_with(s, "E2:G3", true, false));
            s.recalculate_with_date(None).unwrap();
            assert_eq!(text_at(&s, "E3"), "1");
        }
    }

    #[test]
    fn a_picture_does_not_become_a_header() {
        let picture = crate::picture::CellPicture {
            index: 1,
            picture: crate::picture::Picture::new(vec![1, 2, 3].into()),
            description: None,
        };
        let picture = Cell {
            value: CellValue::Error(CellError::Value),
            picture: Some(Arc::new(picture)),
            ..Cell::default()
        };
        let mut s = EditSession::new_blank(false);
        type_in(&mut s, &[("F1", "b"), ("E2", "1"), ("F2", "2")]);
        s.wb.sheets[0].set_cell(0, 4, picture);
        refused(&mut s, TABLE_HEADER_MESSAGE, |s| {
            create_with(s, "E1:F2", true, false)
        });
        create_with(&mut s, "E1:F2", false, false).unwrap();
        let (id, header) = (
            s.wb.sheets[0].tables[0].id,
            TableOptionsPatch {
                header_row: Some(true),
                ..Default::default()
            },
        );
        refused(&mut s, TABLE_HEADER_MESSAGE, |s| {
            s.update_table_options(0, id, &header)
        });
        let cell = s.wb.sheets[0].get_cell(0, 4).unwrap();
        assert!(cell.picture().is_some());
    }

    /// The edit of a table is refused, and nothing is different afterwards.
    fn table_refused(s: &mut EditSession, edit: impl FnOnce(&mut EditSession) -> Result<()>) {
        let (before, steps) = (s.snapshot(), history(s));
        let error = edit(s).unwrap_err().to_string();
        assert!(error.contains(INPUT_SPILL_MESSAGE), "{error}");
        let (old, new) = (&before.sheets[0], &s.wb.sheets[0]);
        assert!(old.cells == new.cells && old.tables == new.tables);
        assert_eq!(history(s), steps);
    }

    fn create_with(s: &mut EditSession, name: &str, header: bool, total: bool) -> Result<()> {
        let at = area(name);
        let options = TableCreateOptions {
            header_row: header,
            total_row: total,
            ..TableCreateOptions::default()
        };
        s.create_table(
            0,
            at.start_row,
            at.start_col,
            at.end_row,
            at.end_col,
            options,
        )
        .map(drop)
    }

    #[test]
    fn a_new_table_takes_no_results_for_its_totals() {
        let across = |s: &EditSession| ["E5", "F5", "G5"].map(|name| text_at(s, name));
        for (mode, room) in [
            (Mode::Manual, 10_000),
            (Mode::Automatic, 102),
            (Mode::Automatic, 10_000),
        ] {
            let mut s = EditSession::new_blank(false);
            s.set_cell_input(0, 4, 4, "=SEQUENCE(1,3)").unwrap();
            s.set_cell_input(0, 7, 7, "x").unwrap();
            assert!(s.undo());
            let claim = Cell {
                formula: Some("SEQUENCE(3)".into()),
                spill: Some(Arc::default()),
                array_range: Some(area("A1:A100")),
                ..cell(1.)
            };
            s.wb.sheets[0].set_cell(0, 0, claim);
            s.wb.limits = limits(room);
            s.wb.calculation.mode = mode;
            let stays = s.results_to_keep(0);
            let stays = stays.contains(&((4, 4), area("E5:G5")));
            assert_eq!(stays, mode == Mode::Manual || room == 102);
            assert_eq!(across(&s), ["1", "2", "3"]);
            for (name, header) in [("E3:F5", true), ("E3:F5", false), ("F3:G5", true)] {
                table_refused(&mut s, |s| create_with(s, name, header, true));
            }
            // Right above them there is room, and the totals can go again.
            create_with(&mut s, "E2:F4", true, true).unwrap();
            set_table(&mut s, true, false).unwrap();
            work_out(&mut s);
            assert_eq!(across(&s), ["1", "2", "3"]);
        }
    }

    #[test]
    fn a_header_replaces_no_formula_with_results_in_the_total_row() {
        for mut s in books() {
            refused(&mut s, INPUT_SPILL_MESSAGE, |s| {
                create_with(s, "D1:F3", true, true)
            });
            work_out(&mut s);
            assert_eq!(results(&s), ["1", "2", "3", ""]);
        }
    }

    /// A table without a header in E4:F5, and a formula in E1 with three results above it.
    fn above_table(formula: &str) -> EditSession {
        let mut s = EditSession::new_blank(false);
        for row in [3, 4] {
            s.set_cell_input(0, row, 5, "5").unwrap();
        }
        create_with(&mut s, "E4:F5", false, false).unwrap();
        s.set_cell_input(0, 0, 4, formula).unwrap();
        s.set_cell_input(0, 7, 7, "x").unwrap();
        assert!(s.undo());
        assert_eq!(results(&s), ["1", "2", "3", ""]);
        s
    }

    #[test]
    fn a_header_makes_no_room_that_results_take() {
        // With a new row, they would get as far as the header, or as far as the table.
        for formula in ["=SEQUENCE(ROW(A4)-1)", "=SEQUENCE(ROW(A4)*2-5)"] {
            let mut s = above_table(formula);
            table_refused(&mut s, |s| set_table(s, true, false));
            assert!(s.can_redo());
            s.recalculate_with_date(None).unwrap();
            assert_eq!(results(&s), ["1", "2", "3", ""]);
            assert_eq!(s.wb.sheets[0].tables[0].range, area("E4:F5"));
        }
        // These stay as many.
        let mut s = above_table("=SEQUENCE(ROW(A3))");
        set_table(&mut s, true, false).unwrap();
        let sheet = &s.wb.sheets[0];
        assert_eq!(sheet.tables[0].range, area("E4:F6"));
        let name = sheet.tables[0].columns[0].name.clone();
        let wanted = ["1", "2", "3", name.as_str()];
        assert_eq!(results(&s), wanted);
        s.recalculate_with_date(None).unwrap();
        assert_eq!(results(&s), wanted);
        assert!(s.undo() && s.undo());
        assert_eq!(results(&s), ["1", "2", "3", ""]);
    }

    const KEY_AND_SUM: MergedRange = MergedRange {
        start_row: 0,
        start_col: 0,
        end_row: 3,
        end_col: 1,
    };

    /// These inputs, and a step to undo and one to do again.
    fn typed(inputs: &[(&str, &str)]) -> EditSession {
        let mut s = EditSession::new_blank(false);
        for (name, raw) in inputs.iter().chain(&[("H30", "x"), ("H31", "y")]) {
            let at = area(name);
            s.set_cell_input(0, at.start_row, at.start_col, raw)
                .unwrap();
        }
        assert!(s.undo());
        s
    }

    /// As it is on request only, with room for all results, and with a claim in J1 that
    /// leaves it for one cell. The results of the formula in this cell stay in two of them.
    fn in_each_mode(make: impl Fn() -> EditSession, formula: &str) -> Vec<EditSession> {
        let at = area(formula);
        let at = (at.start_row, at.start_col);
        let stays = |s: &EditSession| s.results_to_keep(0).iter().any(|(own, _)| *own == at);
        let mut manual = make();
        manual.wb.calculation.mode = Mode::Manual;
        let automatic = make();
        let mut crowded = make();
        let claim = Cell {
            formula: Some("SEQUENCE(3)".into()),
            spill: Some(Arc::default()),
            array_range: Some(area("J1:J100")),
            ..cell(1.)
        };
        crowded.wb.sheets[0].set_cell(0, 9, claim);
        crowded.wb.limits = limits(101);
        assert!(stays(&manual) && !stays(&automatic) && stays(&crowded));
        let all = vec![manual, automatic, crowded];
        all.iter().for_each(|s| s.ensure_complete().unwrap());
        all
    }

    fn sums(s: &mut EditSession) -> Result<()> {
        s.subtotals(0, KEY_AND_SUM, 1, 2, "SUM", false)
    }

    /// What the first two columns show.
    fn report(s: &EditSession) -> Vec<[String; 2]> {
        let row = |row: u32| [0, 1].map(|col| shown_at(s, row, col));
        (0..8).map(row).collect()
    }

    fn shown_at(s: &EditSession, row: u32, col: u32) -> String {
        let cell = s.wb.sheets[0].get_cell(row, col);
        cell.map_or(String::new(), |cell| cell.value.to_plain_string())
    }

    #[test]
    fn subtotals_do_not_go_among_results() {
        let key = ("A2", "=SEQUENCE(3)");
        let keys = [("A2", "a"), ("A3", "a"), ("A4", "b")];
        let numbers = [("B2", "10"), ("B3", "20"), ("B4", "30")];
        let in_key = [&[key][..], &numbers].concat();
        let in_sum = [&keys[..], &[("B2", "=SEQUENCE(3)")]].concat();
        let in_both = vec![("A2", "=SEQUENCE(3,2)")];
        for (inputs, formula) in [(in_key, "A2"), (in_sum, "B2"), (in_both, "A2")] {
            for mut s in in_each_mode(|| typed(&inputs), formula) {
                let before = report(&s);
                assert!(!before[3][0].is_empty() && !before[3][1].is_empty());
                refused(&mut s, INPUT_SPILL_MESSAGE, sums);
                assert!(s.can_undo() && s.can_redo());
                work_out(&mut s);
                assert_eq!(report(&s), before);
            }
        }

        // The cells under the numbers are empty, but the results still want them.
        let mut s = typed(&[&[("A2", "=SEQUENCE(5,1,1,0)")][..], &numbers].concat());
        s.wb.calculation.mode = Mode::Manual;
        s.clear_range(0, 4, 0, 5, 0).unwrap();
        assert_eq!(report(&s)[4], ["", ""]);
        refused(&mut s, INPUT_SPILL_MESSAGE, sums);

        // An older array formula gets longer with the new rows, too.
        for mode in [Mode::Manual, Mode::Automatic] {
            let mut s = typed(&[&[key][..], &numbers].concat());
            s.wb.sheets[0].get_cell_mut(1, 0).unwrap().spill = None;
            s.wb.calculation.mode = mode;
            let array = s.wb.sheets[0].get_cell(1, 0).unwrap().fixed_array();
            assert_eq!(array, Some(area("A2:A4")));
            refused(&mut s, INPUT_SPILL_MESSAGE, sums);
        }
    }

    #[test]
    fn subtotals_make_no_room_that_results_take() {
        // With the new row, one more result goes in it, or too many for the cells below.
        for count in ["2", "9"] {
            let formula = format!("=SEQUENCE(IF(ROWS(B2:B4)>3,{count},1))");
            let mut s = typed(&[
                ("A2", "1"),
                ("A3", formula.as_str()),
                ("A4", "2"),
                ("B2", "10"),
                ("B3", "20"),
                ("B4", "30"),
            ]);
            let before = report(&s);
            assert_eq!(before[2], ["1", "20"]);
            // The row alone has this effect.
            let mut other = EditSession::from_workbook(s.workbook().clone());
            other.insert_rows(0, 3, 1).unwrap();
            let wanted = if count == "2" {
                ["1", "2"]
            } else {
                ["#SPILL!", ""]
            };
            assert_eq!([2, 3].map(|row| shown_at(&other, row, 0)), wanted);

            table_refused(&mut s, sums);
            assert_eq!(s.wb.sheets[0].outline_depths(), [0, 0]);
            assert!(s.can_undo() && s.can_redo());
            s.recalculate_with_date(None).unwrap();
            assert_eq!(report(&s), before);
        }
    }

    #[test]
    fn a_later_calculation_takes_no_room_from_subtotals() {
        for mode in [Mode::Manual, Mode::Automatic] {
            // The row of the first total moves D4, and B2 gets one more result.
            let mut s = typed(&[
                ("A2", "a"),
                ("A3", "a"),
                ("A4", "b"),
                ("B2", "=SEQUENCE(ROW(D4)-2)"),
                ("B4", "30"),
            ]);
            s.wb.calculation.mode = mode;
            let before = report(&s);
            assert_eq!(before[1..4], [["a", "1"], ["a", "2"], ["b", "30"]]);
            table_refused(&mut s, sums);
            assert!(s.can_undo() && s.can_redo() && !s.wb.needs_calculation);
            assert_eq!(s.wb.sheets[0].outline_depths(), [0, 0]);
            s.recalculate_with_date(None).unwrap();
            assert_eq!(report(&s), before);
        }
    }

    #[test]
    fn subtotals_leave_room_for_results_that_start_with_an_error() {
        for mode in [Mode::Manual, Mode::Automatic] {
            // E2 has no room, and its error is the first result of B2. The label of the first
            // total gives B2 a third one.
            let mut s = typed(&[
                ("A2", "a"),
                ("A3", "a"),
                ("A4", "b"),
                ("E2", "=SEQUENCE(2)"),
                ("E3", "20"),
                ("E4", "30"),
                ("B2", "=FILTER(E2:E4,(A2:A4=\"a\")+(A2:A4=\"a Total\"))"),
                ("B4", "30"),
            ]);
            s.wb.calculation.mode = mode;
            let before = report(&s);
            assert_eq!(before[1..4], [["a", "#SPILL!"], ["a", "20"], ["b", "30"]]);
            table_refused(&mut s, sums);
            assert!(s.can_undo() && s.can_redo());
            assert_eq!(s.wb.sheets[0].outline_depths(), [0, 0]);
            s.recalculate_with_date(None).unwrap();
            assert_eq!(report(&s), before);
        }
    }

    #[test]
    fn subtotals_can_add_up_an_error_that_was_there() {
        for mode in [Mode::Manual, Mode::Automatic] {
            let mut s = typed(&[
                ("A2", "a"),
                ("A3", "a"),
                ("A4", "b"),
                ("B2", "=SEQUENCE(2)"),
                ("B3", "20"),
                ("B4", "30"),
            ]);
            s.wb.calculation.mode = mode;
            assert_eq!(blocked(&s.wb.sheets[0]), [(1, 1)]);
            let before = report(&s);
            sums(&mut s).unwrap();
            s.recalculate_with_date(None).unwrap();
            let wanted = [
                ["a", "#SPILL!"],
                ["a", "20"],
                ["a Total", "#SPILL!"],
                ["b", "30"],
                ["b Total", "30"],
                ["Grand Total", "#SPILL!"],
            ];
            assert_eq!(report(&s)[1..7], wanted);
            assert_eq!(blocked(&s.wb.sheets[0]), [(1, 1)]);
            assert!(s.undo() && s.undo());
            assert_eq!(report(&s), before);
        }
    }

    #[test]
    fn subtotals_look_at_each_formula_that_loses_its_room() {
        let numbers = [("B2", "10"), ("B3", "20"), ("B4", "30")];
        let keys = [
            ("A2", "1"),
            ("A3", "=SEQUENCE(IF(ROWS(B2:B4)>3,9,1))"),
            ("A4", "2"),
        ];
        // H1 gets room when A3 loses it.
        let others = [("H1", "=SEQUENCE(4)"), ("H4", "x")];
        let mut s = typed(&[&numbers[..], &keys, &others].concat());
        assert_eq!(blocked(&s.wb.sheets[0]), [(0, 7)]);
        let mut other = EditSession::from_workbook(s.workbook().clone());
        other.insert_rows(0, 3, 1).unwrap();
        assert_eq!(blocked(&other.wb.sheets[0]), [(2, 0)]);
        table_refused(&mut s, sums);
        assert!(s.can_undo() && s.can_redo());
        s.recalculate_with_date(None).unwrap();
        assert_eq!(blocked(&s.wb.sheets[0]), [(0, 7)]);

        // Errors that were there stay or go down with their formulas.
        let keys = [("A2", "1"), ("A3", "1"), ("A4", "2")];
        let others = [
            ("J2", "=SEQUENCE(2)"),
            ("J3", "x"),
            ("H4", "=SEQUENCE(1,2)"),
            ("I4", "x"),
            ("H6", "=SEQUENCE(2)"),
            ("H7", "x"),
        ];
        let mut s = typed(&[&numbers[..], &keys, &others].concat());
        assert_eq!(blocked(&s.wb.sheets[0]), [(1, 9), (3, 7), (5, 7)]);
        sums(&mut s).unwrap();
        assert_eq!(blocked(&s.wb.sheets[0]), [(1, 9), (4, 7), (8, 7)]);
        assert_eq!(text_at(&s, "A7"), "Grand Total");
    }

    #[test]
    fn subtotals_under_and_beside_results_come_and_go() {
        let make = || {
            typed(&[
                ("A1", "Group"),
                ("B1", "Sum"),
                ("A2", "a"),
                ("A3", "a"),
                ("A4", "a"),
                ("B2", "=SEQUENCE(3)"),
                ("D2", "=SEQUENCE(9)"),
            ])
        };
        for mut s in in_each_mode(make, "B2") {
            let before = report(&s);
            let done = |s: &EditSession| {
                let report = report(s);
                assert_eq!(report[..4], before[..4]);
                assert_eq!([&report[4][0], &report[5][0]], ["a Total", "Grand Total"]);
                let sum = |row| s.wb.sheets[0].get_cell(row, 1).unwrap().formula.clone();
                assert_eq!(sum(4).as_deref(), Some("SUBTOTAL(9,B2:B4)"));
                assert_eq!(sum(5).as_deref(), Some("SUBTOTAL(9,B2:B5)"));
            };
            sums(&mut s).unwrap();
            done(&s);
            assert!(s.undo());
            assert_eq!(report(&s), before);
            assert!(s.redo());
            done(&s);
            work_out(&mut s);
            done(&s);
            assert_eq!(["B5", "B6"].map(|name| text_at(&s, name)), ["6", "6"]);
            assert_eq!(text_at(&s, "D10"), "9");
        }

        // With nothing else in their rows, they can go again.
        let mut s = make();
        s.clear_range(0, 1, 3, 1, 3).unwrap();
        let before = report(&s);
        sums(&mut s).unwrap();
        work_out(&mut s);
        s.remove_subtotals(0, KEY_AND_SUM).unwrap();
        assert_eq!(report(&s), before);
        assert!(s.undo());
        assert_eq!(text_at(&s, "A6"), "Grand Total");
    }

    /// A report of one row with its two totals in rows 3 and 4, and more inputs. The filter
    /// shows only the rows with these labels.
    fn filtered_report(labels: &[&str], others: &[(&str, &str)], mode: Mode) -> EditSession {
        report_with_filter(labels, others, mode, false)
    }

    /// The same, and all groups can be folded before the filter is applied.
    fn report_with_filter(
        labels: &[&str],
        others: &[(&str, &str)],
        mode: Mode,
        folded: bool,
    ) -> EditSession {
        use super::outline::Outline;
        let own = [
            ("A1", "Group"),
            ("A2", "a"),
            ("A3", "a Total"),
            ("A4", "Grand Total"),
            ("B1", "Sum"),
            ("B2", "10"),
            ("B3", "=SUBTOTAL(9,B2:B2)"),
            ("B4", "=SUBTOTAL(9,B2:B3)"),
        ];
        let mut s = typed(&[&own[..], others].concat());
        s.outline(0, false, 1, 2, Outline::Group).unwrap();
        s.outline(0, false, 1, 1, Outline::Group).unwrap();
        if folded {
            s.outline(0, false, 3, 3, Outline::Detail(false)).unwrap();
        }
        if !labels.is_empty() {
            let shown = labels.iter().map(|label| label.to_string()).collect();
            s.filter_values(0, KEY_AND_SUM, 0, shown).unwrap();
        }
        type_in(&mut s, &[]);
        s.wb.calculation.mode = mode;
        s
    }

    /// The totals stay, and with them all that the sheet has.
    fn totals_stay(s: &mut EditSession, why: &str) {
        let (before, steps) = (s.snapshot(), history(s));
        let error = s.remove_subtotals(0, KEY_AND_SUM).unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
        let (old, new) = (&before.sheets[0], &s.wb.sheets[0]);
        assert!(old.cells == new.cells);
        assert!(old.rows == new.rows);
        assert_eq!(old.filter_hidden_rows, new.filter_hidden_rows);
        assert!(old.auto_filter == new.auto_filter);
        assert_eq!(old.outline_depths(), new.outline_depths());
        assert_eq!(history(s), steps);
        assert!(s.can_undo() && s.can_redo());
    }

    #[test]
    fn totals_that_a_filter_hides_are_not_removed_in_part() {
        const FILTER: &str = "Clear the current filter first.";
        // Without one of the rows, G5 loses its room where G6 had none.
        let others = [
            ("G5", "=SEQUENCE(1,IF(ROWS(A2:A5)<4,3,2))"),
            ("I5", "x"),
            ("G6", "=SEQUENCE(IF(ROWS(A2:A5)<4,1,2))"),
            ("G7", "x"),
        ];
        let all = ["a", "a Total", "Grand Total"];
        for mode in [Mode::Manual, Mode::Automatic] {
            for (labels, hidden) in [
                (&["a", "a Total"][..], 3),
                (&["a", "Grand Total"][..], 2),
                (&["a"][..], 2),
            ] {
                let mut s = filtered_report(labels, &others, mode);
                assert!(s.wb.sheets[0].filtered_out(hidden));
                let shown =
                    |s: &EditSession| ["G5", "H5", "I5", "G6", "G7"].map(|name| text_at(s, name));
                let before = shown(&s);
                assert_eq!(before, ["1", "2", "x", "#SPILL!", "x"]);
                totals_stay(&mut s, FILTER);
                s.recalculate_with_date(None).unwrap();
                assert_eq!(shown(&s), before);
                // With all rows there, the formula is what stands in the way.
                s.clear_filter(0).unwrap();
                type_in(&mut s, &[]);
                totals_stay(&mut s, INPUT_SPILL_MESSAGE);
            }

            // Somebody hid the row, and there is a filter.
            let mut s = filtered_report(&all, &[], mode);
            s.hide_rows(0, 2..=2).unwrap();
            type_in(&mut s, &[]);
            totals_stay(&mut s, FILTER);
        }
    }

    #[test]
    fn totals_that_a_filter_hides_on_the_way_are_not_removed_in_part() {
        // Without one of the rows, G5 loses its room where G6 had none.
        let others = [
            ("G5", "=SEQUENCE(1,IF(ROWS(A2:A5)<4,3,2))"),
            ("I5", "x"),
            ("G6", "=SEQUENCE(IF(ROWS(A2:A5)<4,1,2))"),
            ("G7", "x"),
        ];
        for mode in [Mode::Manual, Mode::Automatic] {
            let mut s = report_with_filter(&["a", "Grand Total"], &others, mode, true);
            let shown = |s: &EditSession| {
                let sheet = &s.wb.sheets[0];
                // The rows are folded, and the filter did not look at them.
                assert!(sheet.is_row_hidden(1) && sheet.is_row_hidden(2));
                assert!(!sheet.is_row_hidden(3) && sheet.filter_hidden_rows.is_empty());
                assert_eq!(sheet.outline_line(false, 3), (0, true));
                assert_eq!(sheet.outline_depths(), [2, 0]);
                ["A3", "A4", "G5", "H5", "I5", "G6", "G7"].map(|name| text_at(s, name))
            };
            let before = shown(&s);
            let wanted = ["a Total", "Grand Total", "1", "2", "x", "#SPILL!", "x"];
            assert_eq!(before, wanted);
            totals_stay(&mut s, "Clear the current filter first.");
            assert_eq!(shown(&s), before);
            s.recalculate_with_date(None).unwrap();
            assert_eq!(shown(&s), before);
            // With all rows there, the formula is what stands in the way.
            s.clear_filter(0).unwrap();
            type_in(&mut s, &[]);
            totals_stay(&mut s, INPUT_SPILL_MESSAGE);
        }
    }

    #[test]
    fn totals_that_show_or_are_only_folded_are_removed() {
        use super::outline::Outline;
        let all = ["a", "a Total", "Grand Total"];
        for mode in [Mode::Manual, Mode::Automatic] {
            let visible = filtered_report(&all, &[], mode);
            // The filter hides the row of the group, and not its totals.
            let detail = filtered_report(&all[1..], &[], mode);
            assert!(detail.wb.sheets[0].filtered_out(1));
            let mut folded = filtered_report(&all, &[], mode);
            folded
                .outline(0, false, 3, 3, Outline::Detail(false))
                .unwrap();
            assert!(folded.wb.sheets[0].filtered_out(2));
            // The same the other way round.
            let folded_first = report_with_filter(&all, &[], mode, true);
            assert!(folded_first.wb.sheets[0].filtered_out(2));
            // Without a filter, a hidden row goes like any other.
            let mut by_hand = filtered_report(&[], &[], mode);
            by_hand.hide_rows(0, 2..=2).unwrap();
            for (mut s, hides) in [
                (visible, false),
                (detail, true),
                (folded, false),
                (folded_first, false),
                (by_hand, false),
            ] {
                s.remove_subtotals(0, KEY_AND_SUM).unwrap();
                let check = |s: &EditSession| {
                    assert_eq!(
                        report(s)[..4],
                        [["Group", "Sum"], ["a", "10"], ["", ""], ["", ""]]
                    );
                    assert_eq!(s.wb.sheets[0].outline_depths(), [0, 0]);
                    assert_eq!(s.wb.sheets[0].is_row_hidden(1), hides);
                };
                check(&s);
                assert!(s.undo());
                assert_eq!(
                    ["A3", "A4"].map(|name| text_at(&s, name)),
                    ["a Total", "Grand Total"]
                );
                assert!(s.redo());
                s.recalculate_with_date(None).unwrap();
                check(&s);
            }
        }
    }

    #[test]
    fn a_result_is_no_label_of_a_subtotal() {
        use super::outline::Outline;
        let make = |labels: &[(&str, &str)]| {
            let own = [
                ("B1", "Sum"),
                ("B2", "10"),
                ("B3", "=SUBTOTAL(9,B2:B2)"),
                ("B4", "=SUBTOTAL(9,B2:B3)"),
                ("D11", "a"),
                ("D12", "a Total"),
                ("D13", "Grand Total"),
            ];
            let mut s = typed(&[&own[..], labels].concat());
            s.outline(0, false, 1, 2, Outline::Group).unwrap();
            s.outline(0, false, 1, 1, Outline::Group).unwrap();
            assert_eq!(text_at(&s, "A3"), "a Total");
            assert_eq!(text_at(&s, "A4"), "Grand Total");
            s
        };
        // Somebody typed these.
        let typed_labels = [
            ("A1", "Group"),
            ("A2", "a"),
            ("A3", "a Total"),
            ("A4", "Grand Total"),
        ];
        let mut s = make(&typed_labels);
        s.remove_subtotals(0, KEY_AND_SUM).unwrap();
        assert_eq!(report(&s)[..3], [["Group", "Sum"], ["a", "10"], ["", ""]]);

        // The grand total is an older array formula, with two more cells under it.
        for mode in [Mode::Manual, Mode::Automatic] {
            let mut s = make(&typed_labels);
            let sheet = &mut s.wb.sheets[0];
            sheet.get_cell_mut(3, 1).unwrap().array_range = Some(area("B4:B6"));
            for row in [4, 5] {
                sheet.set_cell(row, 1, cell(10.));
            }
            s.wb.calculation.mode = mode;
            let (before, steps) = (s.snapshot(), history(&s));
            let error = s.remove_subtotals(0, KEY_AND_SUM).unwrap_err();
            assert!(error.to_string().contains("outline or summary"), "{error}");
            let (old, new) = (&before.sheets[0], &s.wb.sheets[0]);
            assert!(old.cells == new.cells);
            assert_eq!(new.outline_depths(), [2, 0]);
            assert_eq!(history(&s), steps);
            s.recalculate_with_date(None).unwrap();
            let shown = ["A4", "B4", "B5", "B6"].map(|name| text_at(&s, name));
            assert_eq!(shown, ["Grand Total", "10", "10", "10"]);
        }

        // Other results are in the rows of both totals, also where somebody cleared them.
        let kept = |s: &mut EditSession| {
            let (before, steps) = (s.snapshot(), history(s));
            assert!(s.remove_subtotals(0, KEY_AND_SUM).is_err());
            let (old, new) = (&before.sheets[0], &s.wb.sheets[0]);
            assert!(old.cells == new.cells);
            assert_eq!(new.outline_depths(), [2, 0]);
            assert_eq!(history(s), steps);
            assert!(s.can_undo() && s.can_redo());
        };
        for mode in [Mode::Manual, Mode::Automatic] {
            let mut s = make(&typed_labels);
            type_in(&mut s, &[("G2", "=SEQUENCE(3)"), ("G5", "x")]);
            s.wb.calculation.mode = mode;
            if mode == Mode::Manual {
                s.clear_range(0, 2, 6, 3, 6).unwrap();
                type_in(&mut s, &[]);
                assert_eq!(["G3", "G4"].map(|name| text_at(&s, name)), ["", ""]);
            }
            kept(&mut s);
            s.recalculate_with_date(None).unwrap();
            let shown = ["G2", "G3", "G4", "G5"].map(|name| text_at(&s, name));
            assert_eq!(shown, ["1", "2", "3", "x"]);

            // Without the two rows, G1 has three results, and G5 comes up to G3.
            let formula = ("G1", "=SEQUENCE(IF(ROWS(A2:A5)<4,3,1))");
            let mut s = make(&typed_labels);
            type_in(&mut s, &[formula, ("G5", "x")]);
            s.wb.calculation.mode = mode;
            kept(&mut s);
            s.recalculate_with_date(None).unwrap();
            assert_eq!(["G1", "G5"].map(|name| text_at(&s, name)), ["1", "x"]);

            // They have room here. G6 has none before or after, and J6 goes up whole.
            let mut s = make(&typed_labels);
            let others = [
                formula,
                ("G6", "=SEQUENCE(2)"),
                ("G7", "x"),
                ("J6", "=SEQUENCE(2)"),
            ];
            type_in(&mut s, &others);
            s.wb.calculation.mode = mode;
            s.remove_subtotals(0, KEY_AND_SUM).unwrap();
            s.recalculate_with_date(None).unwrap();
            let shown = ["G1", "G2", "G3", "G4", "G5"].map(|name| text_at(&s, name));
            assert_eq!(shown, ["1", "2", "3", "#SPILL!", "x"]);
            assert_eq!(["J4", "J5"].map(|name| text_at(&s, name)), ["1", "2"]);
            assert_eq!(text_at(&s, "A3"), "");
            assert!(s.undo() && s.undo());
            assert_eq!(
                ["A3", "A4"].map(|name| text_at(&s, name)),
                ["a Total", "Grand Total"]
            );
        }

        let all = [("A1", "Group"), ("A2", "=FILTER(D11:D13,D11:D13<>\"\")")];
        // Only the last one is a label.
        let some = [
            ("A1", "Group"),
            ("A2", "=FILTER(D11:D12,D11:D12<>\"\")"),
            ("A4", "Grand Total"),
        ];
        for labels in [&all[..], &some] {
            for mut s in in_each_mode(|| make(labels), "A2") {
                let (before, steps) = (s.snapshot(), history(&s));
                let error = s.remove_subtotals(0, KEY_AND_SUM).unwrap_err();
                assert!(error.to_string().contains("outline or summary"), "{error}");
                let (old, new) = (&before.sheets[0], &s.wb.sheets[0]);
                assert!(old.cells == new.cells);
                assert_eq!(new.outline_depths(), [2, 0]);
                assert_eq!(history(&s), steps);
                work_out(&mut s);
                assert_eq!(text_at(&s, "A3"), "a Total");
                assert_eq!(["B3", "B4"].map(|name| text_at(&s, name)), ["10", "10"]);
            }
        }
    }

    #[test]
    fn a_later_calculation_takes_no_room_from_a_header() {
        for formula in ["=SEQUENCE(ROW(A4)-1)", "=SEQUENCE(ROW(A4)*2-5)"] {
            let mut s = above_table(formula);
            s.wb.calculation.mode = Mode::Manual;
            table_refused(&mut s, |s| set_table(s, true, false));
            assert!(s.can_undo() && s.can_redo() && !s.wb.needs_calculation);
            s.recalculate_with_date(None).unwrap();
            assert_eq!(results(&s), ["1", "2", "3", ""]);
            assert_eq!(s.wb.sheets[0].tables[0].range, area("E4:F5"));
        }

        // H1 has no room either way, which nobody has calculated yet.
        let mut s = above_table("=SEQUENCE(ROW(A3))");
        s.wb.calculation.mode = Mode::Manual;
        type_in(&mut s, &[("H1", "=SEQUENCE(2)"), ("H2", "x")]);
        let shown = text_at(&s, "H1");
        assert_ne!(shown, "#SPILL!");
        set_table(&mut s, true, false).unwrap();
        let name = text_at(&s, "E4");
        assert!(!name.is_empty());
        assert_eq!(s.wb.sheets[0].tables[0].range, area("E4:F6"));
        // The edit itself calculates nothing that can be seen.
        assert!(s.wb.needs_calculation);
        assert_eq!(text_at(&s, "H1"), shown);
        s.recalculate_with_date(None).unwrap();
        assert_eq!(results(&s), ["1", "2", "3", name.as_str()]);
        assert_eq!(text_at(&s, "H1"), "#SPILL!");
    }

    /// A table without a header in E4:F5 with nothing around it, and one more formula.
    fn near_table(name: &str, formula: &str, mode: Mode) -> EditSession {
        let mut s = EditSession::new_blank(false);
        type_in(&mut s, &[("F4", "5"), ("F5", "5"), (name, formula)]);
        create_with(&mut s, "E4:F5", false, false).unwrap();
        type_in(&mut s, &[]);
        s.wb.calculation.mode = mode;
        s
    }

    #[test]
    fn a_table_row_that_gives_a_formula_more_results_leaves_them_room() {
        for mode in [Mode::Manual, Mode::Automatic] {
            // The header in F3 makes one more result, which would go where the other one is.
            let mut s = near_table("E1", "=SEQUENCE(2+COUNTA(F3))", mode);
            assert_eq!(results(&s), ["1", "2", "", ""]);
            table_refused(&mut s, |s| set_table(s, true, false));
            assert!(s.can_undo() && s.can_redo());
            s.recalculate_with_date(None).unwrap();
            assert_eq!(results(&s), ["1", "2", "", ""]);

            // The same with a total in F6.
            let across = |s: &EditSession| ["D6", "E6", "F6"].map(|name| text_at(s, name));
            let mut s = near_table("D6", "=SEQUENCE(1,1+COUNTA(F6))", mode);
            assert_eq!(across(&s), ["1", "", ""]);
            table_refused(&mut s, |s| set_table(s, false, true));
            s.recalculate_with_date(None).unwrap();
            assert_eq!(across(&s), ["1", "", ""]);

            // One more result has room here.
            let mut s = near_table("E1", "=SEQUENCE(1+COUNTA(F3))", mode);
            set_table(&mut s, true, false).unwrap();
            assert_eq!(s.wb.sheets[0].tables[0].range, area("E3:F5"));
            let name = text_at(&s, "E3");
            let second = if mode == Mode::Manual { "" } else { "2" };
            assert_eq!(results(&s)[..3], ["1", second, name.as_str()]);
            s.recalculate_with_date(None).unwrap();
            assert_eq!(results(&s)[..3], ["1", "2", name.as_str()]);
        }
    }

    fn format_with_header(s: &mut EditSession, name: &str) -> Result<()> {
        format_range(s, area(name))
    }

    fn format_range(s: &mut EditSession, range: MergedRange) -> Result<()> {
        let setup = TableSetup {
            name: String::new(),
            header_row: true,
            total_row: false,
            banded_rows: true,
            banded_columns: false,
            first_column: false,
            last_column: false,
            style: None,
            total_label: "Total".into(),
        };
        s.format_as_table(0, range, &setup).map(drop)
    }

    /// The same cells, selected from each of the four corners.
    fn from_each_corner(name: &str) -> [MergedRange; 4] {
        let at = area(name);
        let ((top, bottom), (left, right)) =
            ((at.start_row, at.end_row), (at.start_col, at.end_col));
        let corners = [
            (top, left, bottom, right),
            (bottom, left, top, right),
            (top, right, bottom, left),
            (bottom, right, top, left),
        ];
        corners.map(|(start_row, start_col, end_row, end_col)| MergedRange {
            start_row,
            start_col,
            end_row,
            end_col,
        })
    }

    #[test]
    fn a_table_is_the_same_from_each_corner_of_a_selection() {
        let book = |formula: &str, mode: Mode| {
            let mut s = EditSession::new_blank(false);
            let inputs = [
                ("F3", "Size"),
                ("F4", "1"),
                ("F5", "2"),
                ("E4", "7"),
                ("E5", "=F5*10"),
                ("H1", "=SUBTOTAL(2,F4:F5)"),
                ("E1", formula),
            ];
            type_in(&mut s, &inputs);
            let shown = ["1".to_string()].into_iter().collect();
            s.filter_values(0, area("F3:F5"), 5, shown).unwrap();
            type_in(&mut s, &[]);
            s.wb.calculation.mode = mode;
            s
        };
        for mode in [Mode::Manual, Mode::Automatic] {
            for range in from_each_corner("E3:F5") {
                let mut s = book("=SEQUENCE(H1)", mode);
                let before = s.snapshot();
                format_range(&mut s, range).unwrap();
                let check = |s: &EditSession| {
                    let sheet = &s.wb.sheets[0];
                    assert_eq!(sheet.tables[0].range, area("E3:F5"), "{range:?}");
                    assert!(sheet.auto_filter.is_none());
                    assert!(!text_at(s, "E3").is_empty());
                    assert_eq!(text_at(s, "F3"), "Size");
                    let formula = sheet.get_cell(4, 4).unwrap().formula.as_deref();
                    assert_eq!(formula, Some("F5*10"));
                };
                check(&s);
                assert!(s.undo());
                assert!(s.wb.sheets[0].cells == before.sheets[0].cells);
                assert!(s.wb.sheets[0].auto_filter.is_some() && s.wb.sheets[0].tables.is_empty());
                assert!(s.redo());
                s.recalculate_with_date(None).unwrap();
                check(&s);
                assert_eq!(text_at(&s, "E5"), "20");
                assert_eq!(results(&s)[..2], ["1", "2"]);

                // The results that come back with the filtered row have no room.
                let mut s = book("=SEQUENCE(1+H1)", mode);
                table_refused(&mut s, |s| format_range(s, range));
                assert!(s.can_undo() && s.can_redo());
                let sheet = &s.wb.sheets[0];
                assert!(sheet.auto_filter.is_some() && sheet.filtered_out(4));
                s.recalculate_with_date(None).unwrap();
                assert_eq!(results(&s), ["1", "2", "", "7"]);
            }

            // Either corner can be outside, and the filter stays as well.
            let inside = (2, 4);
            for outside in [(MAX_EXCEL_ROWS, 5), (4, MAX_EXCEL_COLS)] {
                for (start, end) in [(inside, outside), (outside, inside)] {
                    let range = MergedRange {
                        start_row: start.0,
                        start_col: start.1,
                        end_row: end.0,
                        end_col: end.1,
                    };
                    let mut s = book("=SEQUENCE(H1)", mode);
                    refused(&mut s, "exceed Excel grid bounds", |s| {
                        format_range(s, range)
                    });
                }
            }
            // A header alone is no table in any direction.
            for range in from_each_corner("E3:F3") {
                let mut s = book("=SEQUENCE(H1)", mode);
                refused(&mut s, TABLE_ROWS_MESSAGE, |s| format_range(s, range));
            }
        }
    }

    #[test]
    fn a_table_in_place_of_a_filter_leaves_formulas_their_room() {
        // Without the filter, H1 counts two rows, and E1 has one more result.
        let book = |formula: &str, mode: Mode| {
            let mut s = EditSession::new_blank(false);
            let inputs = [
                ("F3", "Size"),
                ("F4", "1"),
                ("F5", "2"),
                ("H1", "=SUBTOTAL(2,F4:F5)"),
                ("E1", formula),
            ];
            type_in(&mut s, &inputs);
            let shown = ["1".to_string()].into_iter().collect();
            s.filter_values(0, area("F3:F5"), 5, shown).unwrap();
            type_in(&mut s, &[]);
            assert!(s.wb.sheets[0].filtered_out(4));
            assert_eq!(text_at(&s, "H1"), "1");
            s.wb.calculation.mode = mode;
            s
        };
        for mode in [Mode::Manual, Mode::Automatic] {
            let mut s = book("=SEQUENCE(1+H1)", mode);
            assert_eq!(results(&s), ["1", "2", "", ""]);
            table_refused(&mut s, |s| format_with_header(s, "E3:F5"));
            assert!(s.can_undo() && s.can_redo());
            let sheet = &s.wb.sheets[0];
            assert!(sheet.auto_filter.is_some() && sheet.filtered_out(4));
            s.recalculate_with_date(None).unwrap();
            assert_eq!(results(&s), ["1", "2", "", ""]);

            // One less, and the table takes the place of the filter.
            let mut s = book("=SEQUENCE(H1)", mode);
            assert_eq!(results(&s), ["1", "", "", ""]);
            format_with_header(&mut s, "E3:F5").unwrap();
            let sheet = &s.wb.sheets[0];
            assert!(sheet.auto_filter.is_none() && !sheet.filtered_out(4));
            assert_eq!(sheet.tables[0].range, area("E3:F5"));
            s.recalculate_with_date(None).unwrap();
            assert_eq!(results(&s)[..2], ["1", "2"]);
        }
    }

    #[test]
    fn a_header_of_a_selected_range_leaves_formulas_their_room() {
        let header = |on| TableOptionsPatch {
            header_row: Some(on),
            ..Default::default()
        };
        let inputs = [("F4", "5"), ("F5", "5"), ("E1", "=SEQUENCE(2+COUNTA(F3))")];
        for mode in [Mode::Manual, Mode::Automatic] {
            let mut s = EditSession::new_blank(false);
            type_in(&mut s, &inputs);
            s.wb.calculation.mode = mode;
            table_refused(&mut s, |s| create_with(s, "E3:F5", true, false));
            table_refused(&mut s, |s| format_with_header(s, "E3:F5"));
            assert!(s.can_undo() && s.can_redo());
            // Without a header, nothing is written in F3.
            create_with(&mut s, "E3:F5", false, false).unwrap();
            type_in(&mut s, &[]);
            let id = s.wb.sheets[0].tables[0].id;
            table_refused(&mut s, |s| s.update_table_options(0, id, &header(true)));
            assert!(s.can_undo() && s.can_redo());
            s.recalculate_with_date(None).unwrap();
            assert_eq!(results(&s), ["1", "2", "", ""]);

            // One less, and the header has its place.
            s.set_cell_input(0, 0, 4, "=SEQUENCE(1+COUNTA(F3))")
                .unwrap();
            s.update_table_options(0, id, &header(true)).unwrap();
            s.recalculate_with_date(None).unwrap();
            assert_eq!(results(&s)[..2], ["1", "2"]);
            assert!(!text_at(&s, "E3").is_empty());

            // A total row makes the table longer, which a formula can count.
            let mut s = EditSession::new_blank(false);
            type_in(&mut s, &[("F3", "5"), ("F4", "5")]);
            create_with(&mut s, "E3:F4", false, false).unwrap();
            let (id, name) = {
                let table = &s.wb.sheets[0].tables[0];
                (table.id, table.display_name.clone())
            };
            let formula = format!("=SEQUENCE(ROWS({name}[#All]))");
            type_in(&mut s, &[("E1", formula.as_str())]);
            assert_eq!(results(&s)[..2], ["1", "2"]);
            s.wb.calculation.mode = mode;
            let total = TableOptionsPatch {
                total_row: Some(true),
                ..Default::default()
            };
            table_refused(&mut s, |s| s.update_table_options(0, id, &total));
            assert!(s.can_undo() && s.can_redo());
        }
    }

    #[test]
    fn an_error_among_results_hides_no_formula_that_loses_its_room() {
        // H1 has no room, and its error is the first result of E1 or the only one of J1.
        let others = [("H1", "=SEQUENCE(2)"), ("H2", "x"), ("H3", "7")];
        for mode in [Mode::Manual, Mode::Automatic] {
            let formula = "=FILTER(H1:H3,(ROW(H1:H3)<3)+(F3<>\"\"))";
            let mut s = near_table("E1", formula, Mode::Automatic);
            type_in(&mut s, &others);
            s.wb.calculation.mode = mode;
            let before = ["#SPILL!", "x", "", ""];
            assert_eq!(results(&s), before);
            table_refused(&mut s, |s| set_table(s, true, false));
            s.recalculate_with_date(None).unwrap();
            assert_eq!(results(&s), before);

            let formula = "=FILTER(H1:H3,ROW(H1:H3)=3-2*(F3<>\"\"))";
            let mut s = near_table("J1", formula, Mode::Automatic);
            type_in(&mut s, &others);
            s.wb.calculation.mode = mode;
            assert_eq!(text_at(&s, "J1"), "7");
            set_table(&mut s, true, false).unwrap();
            s.recalculate_with_date(None).unwrap();
            assert_eq!(text_at(&s, "J1"), "#SPILL!");
            assert_eq!(s.wb.sheets[0].tables[0].range, area("E3:F5"));
        }
    }

    /// `{=A5:A7*2}` or another older array formula in these cells, which show 2, 4 and 6.
    fn with_array(formula: &str, name: &str, mode: Mode) -> EditSession {
        let mut s = EditSession::new_blank(false);
        type_in(
            &mut s,
            &[("A5", "1"), ("A6", "2"), ("A7", "3"), ("F4", "5")],
        );
        let range = area(name);
        let places = (range.start_row..=range.end_row)
            .flat_map(|row| (range.start_col..=range.end_col).map(move |col| (row, col)));
        for (n, (row, col)) in places.enumerate() {
            s.wb.sheets[0].set_cell(row, col, cell(2. * (n + 1) as f64));
        }
        let first = s.wb.sheets[0].get_cell_mut(range.start_row, range.start_col);
        let first = first.unwrap();
        first.formula = Some(formula.into());
        first.array_range = Some(range);
        s.wb.calculation.mode = mode;
        s
    }

    #[test]
    fn a_total_row_takes_no_part_of_an_array_formula() {
        let array = |s: &EditSession, name: &str| {
            let at = area(name);
            let cell = s.wb.sheets[0].get_cell(at.start_row, at.start_col);
            cell.and_then(|cell| cell.fixed_array())
        };
        for mode in [Mode::Manual, Mode::Automatic] {
            let mut s = with_array("A5:A7*2", "E5:E7", mode);
            table_refused(&mut s, |s| create_with(s, "E3:F5", true, true));

            // The total gets a row of its own above it.
            create_with(&mut s, "E3:F4", true, false).unwrap();
            let id = s.wb.sheets[0].tables[0].id;
            let total = TableOptionsPatch {
                total_row: Some(true),
                ..Default::default()
            };
            table_refused(&mut s, |s| s.update_table_options(0, id, &total));
            set_table(&mut s, true, true).unwrap();
            s.recalculate_with_date(None).unwrap();
            let shown = ["E5", "E6", "E7", "E8"].map(|name| text_at(&s, name));
            assert_eq!(shown, ["Total", "2", "4", "6"]);
            assert_eq!(array(&s, "E6"), Some(area("E6:E8")));

            // A file can have a total row like that already. It does not go in parts.
            let mut s = with_array("A5:A7*2", "E5:E7", mode);
            create_with(&mut s, "E3:F4", true, false).unwrap();
            type_in(&mut s, &[]);
            let table = &mut s.wb.sheets[0].tables[0];
            table.range = area("E3:F5");
            table.total_row = true;
            let (before, steps) = (s.snapshot(), history(&s));
            let error = set_table(&mut s, true, false).unwrap_err().to_string();
            assert!(error.contains(PART_OF_ARRAY_MESSAGE), "{error}");
            let (old, new) = (&before.sheets[0], &s.wb.sheets[0]);
            assert!(old.cells == new.cells && old.tables == new.tables);
            assert_eq!(history(&s), steps);

            // One that would be in the row as a whole does not become totals either.
            let mut s = with_array("A5:B5*2", "E5:F5", mode);
            create_with(&mut s, "E3:F4", true, false).unwrap();
            let id = s.wb.sheets[0].tables[0].id;
            table_refused(&mut s, |s| s.update_table_options(0, id, &total));
            assert_eq!(array(&s, "E5"), Some(area("E5:F5")));
            set_table(&mut s, true, true).unwrap();
            assert_eq!(text_at(&s, "E5"), "Total");
            assert_eq!(array(&s, "E6"), Some(area("E6:F6")));

            // One of a file that is in the row as a whole goes with it. No new table has one.
            let mut s = with_array("A5:B5*2", "E5:F5", mode);
            table_refused(&mut s, |s| create_with(s, "E3:F5", true, true));
            create_with(&mut s, "E3:F4", true, false).unwrap();
            let table = &mut s.wb.sheets[0].tables[0];
            table.range = area("E3:F5");
            table.total_row = true;
            assert_eq!(array(&s, "E5"), Some(area("E5:F5")));
            set_table(&mut s, true, false).unwrap();
            assert_eq!(["E5", "F5"].map(|name| text_at(&s, name)), ["", ""]);
        }
    }

    #[test]
    fn a_total_of_an_error_is_no_formula_without_room() {
        for mode in [Mode::Manual, Mode::Automatic] {
            // F4 wants F5, and both are numbers of the table.
            let mut s = near_table("H1", "=SEQUENCE(2)", mode);
            let mut error = s.wb.sheets[0].get_cell(0, 7).unwrap().clone();
            error.array_range = None;
            error.value = CellValue::Error(CellError::Spill);
            s.wb.sheets[0].set_cell(3, 5, error);
            set_table(&mut s, false, true).unwrap();
            s.recalculate_with_date(None).unwrap();
            assert_eq!(text_at(&s, "E6"), "Total");
            assert_eq!(["F4", "F6"].map(|name| text_at(&s, name)), ["#SPILL!"; 2]);
            assert_eq!(blocked(&s.wb.sheets[0]), [(3, 5)]);
        }
    }

    /// More inputs, and again a step to undo and one to do again.
    fn type_in(s: &mut EditSession, inputs: &[(&str, &str)]) {
        for (name, raw) in inputs.iter().chain(&[("Z30", "x"), ("Z31", "y")]) {
            let at = area(name);
            s.set_cell_input(0, at.start_row, at.start_col, raw)
                .unwrap();
        }
        assert!(s.undo());
    }

    #[test]
    fn a_formula_that_gets_room_hides_no_other_that_loses_it() {
        let mut s = above_table("=SEQUENCE(ROW(A4)*2-5)");
        type_in(&mut s, &[("H1", "=SEQUENCE(4)"), ("H4", "x")]);
        assert_eq!(blocked(&s.wb.sheets[0]), [(0, 7)]);
        // The new row alone: H1 has room, E1 has none, and there is still one error.
        let mut other = EditSession::from_workbook(s.workbook().clone());
        other.insert_rows(0, 3, 1).unwrap();
        assert_eq!(blocked(&other.wb.sheets[0]), [(0, 4)]);
        assert_eq!(text_at(&other, "H4"), "4");

        table_refused(&mut s, |s| set_table(s, true, false));
        assert!(s.can_undo() && s.can_redo());
        s.recalculate_with_date(None).unwrap();
        assert_eq!(results(&s), ["1", "2", "3", ""]);
        assert_eq!(["H1", "H4"].map(|name| text_at(&s, name)), ["#SPILL!", "x"]);
    }

    #[test]
    fn errors_that_were_there_move_with_their_formulas() {
        // One error stays above the new row, and one goes down with it.
        let mut s = above_table("=SEQUENCE(ROW(A3))");
        let errors = [
            ("H1", "=SEQUENCE(2)"),
            ("H2", "x"),
            ("H6", "=SEQUENCE(2)"),
            ("H7", "x"),
        ];
        type_in(&mut s, &errors);
        assert_eq!(blocked(&s.wb.sheets[0]), [(0, 7), (5, 7)]);
        set_table(&mut s, true, false).unwrap();
        assert_eq!(blocked(&s.wb.sheets[0]), [(0, 7), (6, 7)]);
        assert_eq!(s.wb.sheets[0].tables[0].range, area("E4:F6"));
        assert_eq!(results(&s)[..3], ["1", "2", "3"]);
        assert!(s.undo());
        assert_eq!(blocked(&s.wb.sheets[0]), [(0, 7), (5, 7)]);

        // Only the cells under the table go down.
        let mut s = above_table("=SEQUENCE(3)");
        let errors = [
            ("E7", "=SEQUENCE(2)"),
            ("E8", "x"),
            ("H6", "=SEQUENCE(2)"),
            ("H7", "x"),
        ];
        type_in(&mut s, &errors);
        // Right under the table, which would grow if somebody typed it.
        s.wb.sheets[0].set_cell(5, 5, cell(9.));
        assert_eq!(blocked(&s.wb.sheets[0]), [(5, 7), (6, 4)]);
        set_table(&mut s, false, true).unwrap();
        assert_eq!(["E6", "F7"].map(|name| text_at(&s, name)), ["Total", "9"]);
        assert_eq!(blocked(&s.wb.sheets[0]), [(5, 7), (7, 4)]);
    }

    /// A paste of 1 to 600 in P1:P600 that waits for an answer, because the long texts there
    /// do not fit in the history. P3 is empty, so a new row 4 splits nothing.
    fn waiting_paste(formula: &str) -> EditSession {
        let mut s = above_table(formula);
        for row in (0..600).filter(|&row| row != 2) {
            let text = CellValue::text("x".repeat(30_000));
            let cell = Cell {
                value: text,
                ..Cell::default()
            };
            s.wb.sheets[0].set_cell(row, 15, cell);
        }
        let lines: Vec<String> = (1..=600).map(|n| n.to_string()).collect();
        let clip = Clip::from_text(&lines.join("\n")).unwrap();
        let error = s.paste(0, area("P1"), &clip, PasteMode::Values);
        let error = error.map(drop).unwrap_err();
        assert!(matches!(error, JadawelError::SecurityLimit(why) if why == UNDO_WARNING));
        assert!(s.pending_range.is_some());
        assert!(text_at(&s, "P600").starts_with('x'));
        s
    }

    #[test]
    fn a_refused_table_row_leaves_a_waiting_paste() {
        let mut s = waiting_paste("=SEQUENCE(ROW(A4)-1)");
        let (revision, next) = (s.revision, s.next_revision);
        table_refused(&mut s, |s| set_table(s, true, false));
        // The row went in and out again. No number of a state is used twice.
        let issued = s.next_revision;
        assert!(s.revision == revision && issued > next);
        assert!(text_at(&s, "P600").starts_with('x'));

        assert!(s.confirm_range_edit(true).unwrap());
        assert!(s.revision >= issued);
        for (name, value) in [("P1", "1"), ("P3", "3"), ("P4", "4"), ("P600", "600")] {
            assert_eq!(text_at(&s, name), value);
        }
        assert_eq!(results(&s), ["1", "2", "3", ""]);
        assert_eq!(s.wb.sheets[0].tables[0].range, area("E4:F5"));
        assert!(!s.confirm_range_edit(true).unwrap());

        // After an edit that went through, the paste is for another state.
        let mut s = waiting_paste("=SEQUENCE(3)");
        set_table(&mut s, true, false).unwrap();
        assert!(!s.confirm_range_edit(true).unwrap());
        assert!(text_at(&s, "P601").starts_with('x'));
    }

    #[test]
    fn results_that_are_taken_back_do_not_stop_a_move() {
        let mut s = book(Mode::Automatic);
        s.wb.sheets[0].cells.remove(&(0, 0));
        assert!(s.results_to_keep(0).is_empty());
        shift(&mut s, (0, "B2"), (0, "E2")).unwrap();
        assert_eq!(column(&s, 0, 4), ["#SPILL!", "50", "", ""]);
        assert!(s.undo());
        assert_eq!(results(&s), ["1", "2", "3", ""]);
        shift(&mut s, (0, "E1"), (0, "H1")).unwrap();
        assert_eq!(results(&s), ["", "", "", ""]);
        assert_eq!(column(&s, 0, 7), ["1", "2", "3"]);

        // A hidden sheet before this one uses up the room.
        let mut s = book(Mode::Automatic);
        let mut shown = s.wb.sheets[0].clone();
        shown.name = "Shown".into();
        shown.cells.remove(&(0, 0));
        s.wb.sheets.push(shown);
        let hidden = &mut s.wb.sheets[0];
        hidden.visibility = Some("hidden".into());
        for row in 0..3 {
            hidden.cells.remove(&(row, 4));
        }
        refused(&mut s, INPUT_SPILL_MESSAGE, |s| {
            shift(s, (1, "B2"), (1, "E2"))
        });
        refused(&mut s, MOVE_RESULTS_MESSAGE, |s| {
            shift(s, (1, "E1"), (1, "H1"))
        });
        refused(&mut s, INPUT_SPILL_MESSAGE, |s| {
            shift(s, (0, "B2"), (1, "E2"))
        });
    }

    #[test]
    fn a_hidden_sheet_uses_up_its_part_of_the_room() {
        let mut s = book(Mode::Automatic);
        let mut shown = s.wb.sheets[0].clone();
        shown.name = "Shown".into();
        shown.cells.remove(&(0, 0));
        s.wb.sheets.push(shown);
        let hidden = &mut s.wb.sheets[0];
        hidden.visibility = Some("hidden".into());
        for row in 0..3 {
            hidden.cells.remove(&(row, 4));
        }
        let options = FindOptions {
            formulas: true,
            ..Default::default()
        };
        let report = s.replace("(3)", "(2)", options, ReplaceIn::Workbook);
        assert_eq!(report.unwrap().cells, 1);
        let text = |sheet: usize, row, col| {
            let cell = s.wb.sheets[sheet].get_cell(row, col);
            cell.map_or(String::new(), |cell| cell.value.to_plain_string())
        };
        assert_eq!([0, 1, 2].map(|row| text(1, row, 4)), ["1", "2", ""]);
        assert_eq!(text(0, 2, 0), "3");
    }

    #[test]
    fn formats_and_notes_of_old_results_stay() {
        for mut s in books() {
            let bold = s.wb.add_style(CellStyle {
                quote_prefix: true,
                ..Default::default()
            });
            let sheet = &mut s.wb.sheets[0];
            sheet.columns.entry(4).or_default().default_style_id = Some(bold);
            // E2 has no format on purpose, and E3 has the one of the column.
            sheet.get_cell_mut(2, 4).unwrap().style_id = bold;
            sheet.comments.insert((1, 4), "note".into());
            s.set_cell_input(0, 0, 4, "42").unwrap();
            let sheet = &s.wb.sheets[0];
            let style = |row| format::base_style(&s.wb, sheet, row, 4);
            assert_eq!((style(1), style(2)), (0, bold));
            assert_eq!(&*sheet.comments[&(1, 4)], "note");
            assert_eq!(results(&s), ["42", "", "", ""]);
        }
    }

    #[test]
    fn a_host_and_a_sum_learn_what_changed() {
        for mut s in books() {
            let sum = Cell {
                formula: Some("SUM(E1:E3)".into()),
                ..cell(6.)
            };
            let sheet = &mut s.wb.sheets[0];
            sheet.set_cell(0, 6, sum);
            let style = s.wb.add_style(CellStyle {
                unlocked: true,
                ..Default::default()
            });
            s.wb.sheets[0].get_cell_mut(1, 4).unwrap().style_id = style;
            s.watch_commits();
            s.set_cell_input(0, 0, 4, "42").unwrap();
            assert_eq!(s.take_commit(), Commit::Cells(vec![(0, 0, 4)]));
            refused(&mut s, "", |s| s.set_cell_input(9, 0, 4, "1").map(drop));
            assert_eq!(s.take_commit(), Commit::None);
            work_out(&mut s);
            let sum = |s: &EditSession| s.wb.sheets[0].get_cell(0, 6).unwrap().value.clone();
            assert_eq!(sum(&s), CellValue::Number(42.));
        }
    }

    /// More text in the results than the history can have, with a step to undo and one to do
    /// again.
    fn too_large() -> EditSession {
        let mut s = book(Mode::Manual);
        s.wb.limits = limits(10_000);
        let sheet = &mut s.wb.sheets[0];
        let area = MergedRange::clamped(0, 4, 600, 4);
        sheet.get_cell_mut(0, 4).unwrap().array_range = Some(area);
        for row in 1..=600 {
            let text = format!("{row}{}", "x".repeat(30_000));
            let cell = Cell {
                value: CellValue::text(text),
                ..Cell::default()
            };
            sheet.set_cell(row, 4, cell);
        }
        s.set_cell_input(0, 0, 8, "one").unwrap();
        s.set_cell_input(0, 0, 8, "two").unwrap();
        assert!(s.undo());
        assert_eq!((s.undo_stack.len(), s.redo_stack.len()), (1, 1));
        s
    }

    #[test]
    fn results_that_undo_could_not_keep_do_not_cost_the_history() {
        let mut s = too_large();
        s.watch_commits();
        let why = "too large to undo";
        let edit: Edit = |s| s.set_cell_input(0, 0, 4, "42").map(drop);
        refused(&mut s, why, edit);
        // An edit that waits for an answer.
        let (before, steps) = (s.snapshot(), history(&s));
        let error = s.clear_range(0, 0, 4, 0, 4).unwrap_err();
        assert!(matches!(error, JadawelError::SecurityLimit(why) if why == UNDO_WARNING));
        assert!(s.pending_range.is_some());
        let now = history(&s);
        assert_eq!(
            (now.0, now.1, now.2, now.3),
            (steps.0, steps.1, steps.2, steps.3)
        );
        let text = |s: &EditSession| s.wb.sheets[0].get_cell(600, 4).is_some();
        assert!(text(&s));
        drop(before);
        refused(&mut s, why, edit);
        refused(&mut s, why, |s| {
            let options = FindOptions {
                formulas: true,
                ..Default::default()
            };
            let place = ReplaceIn::Cell(0, 0, 4);
            s.replace("(3)", "(2)", options, place).map(drop)
        });
        assert_eq!(s.take_commit(), Commit::None);
        // It still waits for the same answer.
        assert!(s.confirm_range_edit(true).unwrap());
        assert!(!text(&s));
        assert_eq!(results(&s), ["", "", "", ""]);
        // Without an edit that waits, undo and redo still work.
        let mut s = too_large();
        refused(&mut s, why, edit);
        let shown = |s: &EditSession| {
            let cell = s.wb.sheets[0].get_cell(0, 8);
            cell.map(|cell| cell.value.to_plain_string())
        };
        assert!(s.redo());
        assert_eq!(shown(&s).as_deref(), Some("two"));
        assert!(s.undo() && s.undo());
        assert_eq!(shown(&s), None);
        assert!(text(&s));
    }

    #[test]
    fn many_formulas_are_replaced_at_once() {
        let rows = 20_000;
        let mut s = EditSession::new_blank(false);
        s.wb.calculation.mode = Mode::Manual;
        let sheet = &mut s.wb.sheets[0];
        for row in 0..rows {
            let formula = Cell {
                formula: Some("SEQUENCE(2)".into()),
                spill: Some(Arc::default()),
                array_range: Some(MergedRange::clamped(row * 2, 0, row * 2 + 1, 0)),
                ..cell(1.)
            };
            sheet.set_cell(row * 2, 0, formula);
            sheet.set_cell(row * 2 + 1, 0, cell(2.));
        }
        // Another formula claims the last one, too.
        let last = rows * 2 - 2;
        let other = Cell {
            formula: Some("SEQUENCE(1)".into()),
            spill: Some(Arc::default()),
            array_range: Some(MergedRange::clamped(last - 1, 0, last, 1)),
            ..cell(1.)
        };
        sheet.set_cell(last - 1, 0, other);
        // The one before it has lost its result to that.
        sheet.cells.remove(&(last - 2, 0));
        let options = FindOptions {
            formulas: true,
            ..Default::default()
        };
        let report = s.replace("=SEQUENCE(2)", "42", options, ReplaceIn::Sheet(0));
        let report = report.unwrap();
        assert_eq!((report.cells, report.left), (rows as usize - 2, 1));
        let sheet = &s.wb.sheets[0];
        assert_eq!(sheet.get_cell(0, 0).unwrap().value, CellValue::Number(42.));
        assert!(sheet.get_cell(1, 0).is_none());
        assert!(sheet.get_cell(last, 0).unwrap().formula.is_some());
        assert!(sheet.get_cell(last + 1, 0).is_some());
    }

    #[test]
    fn cells_are_found_in_areas_that_overlap() {
        let mut areas = Vec::new();
        for n in 0..25 {
            let (row, col) = (n * 3 % 14, n * 7 % 12);
            areas.push(MergedRange::clamped(row, col, row + n % 3, col + n % 4));
        }
        let mut covered = Coverage::of(&areas);
        for row in 0..18 {
            for col in 0..17 {
                let wanted = areas.iter().filter(|area| area.contains(row, col));
                assert_eq!(covered.count(row, col), wanted.count(), "{row} {col}");
            }
        }
    }
}
