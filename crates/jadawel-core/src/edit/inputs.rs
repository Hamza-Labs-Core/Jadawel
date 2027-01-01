// SPDX-License-Identifier: MPL-2.0
//! What somebody types in cells: one at a time, or many places at once as one edit.
use super::cell_change::CellChange;
use super::*;

/// Shown when two of the inputs are for the same cell.
pub const INPUT_TWICE_MESSAGE: &str = "Each cell can only be filled once at a time.";
/// Shown when column names of a table would not stay as they are typed.
pub const INPUT_HEADER_MESSAGE: &str =
    "Each column of a table needs a name of its own. Nothing was changed.";
/// Returned as a security limit when undo or redo of the inputs would not fit in the history.
/// Unlike [`UNDO_WARNING`], nothing waits for an answer.
pub const INPUT_HISTORY_MESSAGE: &str =
    "These cells are too large to undo in one step. Fill fewer cells at a time.";

/// What is typed in one cell, for [`EditSession::set_cell_inputs_on`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellInput<'a> {
    pub row: u32,
    pub col: u32,
    /// The same text that [`EditSession::set_cell_input`] takes.
    pub raw: &'a str,
}

/// An input for a cell that is no table header, with what was found out about the cell.
pub(super) struct Typed<'a> {
    pub raw: &'a str,
    /// The formula in it, as the file has it.
    pub formula: Option<&'a str>,
    /// The style that the cell has so far.
    pub style: usize,
    /// Without a cell, the style of the row or column would show again.
    pub inherits: bool,
}

/// Styles that inputs needed already. Looking for one goes through all of the workbook.
#[derive(Default)]
pub(super) struct InputStyles {
    quoted: HashMap<(usize, bool), usize>,
    formats: HashMap<(usize, String), usize>,
}

impl InputStyles {
    fn quoted(&mut self, wb: &mut Workbook, style: usize, quote_prefix: bool) -> usize {
        if wb.style(style).quote_prefix == quote_prefix {
            return style;
        }
        *self.quoted.entry((style, quote_prefix)).or_insert_with(|| {
            let mut next = wb.style(style).clone();
            next.quote_prefix = quote_prefix;
            intern_style_in(wb, next)
        })
    }

    fn with_format(&mut self, wb: &mut Workbook, style: usize, format: String) -> usize {
        let key = (style, format);
        if let Some(&known) = self.formats.get(&key) {
            return known;
        }
        let id = with_format(wb, style, &key.1);
        self.formats.insert(key, id);
        id
    }
}

/// Put an input in its cell. `true` if that took the cell away, and the sheet may end earlier.
pub(super) fn write(
    wb: &mut Workbook,
    (sheet, row, col): CellCoord,
    input: &Typed<'_>,
    styles: &mut InputStyles,
) -> bool {
    let quoted = input.raw.strip_prefix('\'');
    let mut style_id = styles.quoted(wb, input.style, quoted.is_some());
    let mut cell = Cell::default();
    if input.raw.is_empty() {
        if style_id == 0 && !input.inherits {
            wb.sheets[sheet].cells.remove(&(row, col));
            return true;
        }
    } else if let Some(text) = quoted {
        // Excel leading-apostrophe text prefix: force literal text, set OOXML
        // `quotePrefix="1"` on the cell style, and hide the leading `'` in display.
        cell.value = CellValue::text(text);
    } else if let Some(formula) = input.formula {
        let spills = gives_block(wb, (sheet, row, col), formula);
        cell.formula = Some(Arc::from(formula));
        cell.spill = spills.then(Arc::default);
    } else {
        let (value, format) = crate::typing::typed(wb, style_id, input.raw);
        cell.value = value;
        if let Some(format) = format {
            style_id = styles.with_format(wb, style_id, format);
        }
    }
    cell.style_id = style_id;
    wb.sheets[sheet].set_cell(row, col, cell);
    false
}

/// The array formulas and results of several cells on a sheet. No table grows over them.
struct Blocks(Vec<((u32, u32), MergedRange)>);

impl Blocks {
    fn of(sheet: &Sheet) -> Self {
        let blocks = sheet.cells.busy().filter_map(|(&at, cell)| {
            let area = cell.array_range?;
            let is_one = (area.start_row, area.start_col) == (area.end_row, area.end_col);
            (!is_one).then_some((at, area))
        });
        Self(blocks.collect())
    }

    /// Whether one of them, as it was then, is in the range.
    fn touched(&self, range: MergedRange) -> bool {
        self.0
            .iter()
            .any(|(_, area)| ranges_intersect(*area, range))
    }

    /// The same for those that are still on the sheet.
    fn touch(&self, sheet: &Sheet, range: MergedRange) -> bool {
        self.0.iter().any(|&((row, col), area)| {
            let now = || sheet.get_cell(row, col).and_then(|cell| cell.array_range);
            ranges_intersect(area, range) && now() == Some(area)
        })
    }
}

/// The style for the first cell of a new row in a table, which is read like the ones above it.
pub(super) fn style_above(wb: &Workbook, at: CellCoord, table: Option<usize>) -> Option<usize> {
    let (sheet, row, col) = at;
    let sheet = &wb.sheets[sheet];
    table
        .filter(|&table| !sheet.tables[table].is_header_row(row - 1))
        .and_then(|_| sheet.get_cell(row - 1, col))
        .map(|cell| cell.style_id)
        .filter(|&id| id < wb.styles.len())
}

/// About how many bytes the history counts for a step.
fn step_bytes(state: &UndoState) -> usize {
    match state {
        UndoState::Full(wb) => approx_workbook_bytes(wb),
        UndoState::Cells(change) => change.size(),
        UndoState::Rows(change) => change.size(),
        UndoState::AppendPivot(_) => 0,
    }
}

fn history_full() -> JadawelError {
    JadawelError::SecurityLimit(INPUT_HISTORY_MESSAGE.into())
}

impl EditSession {
    /// The formula in an input, as the file has it. A cell for text keeps what is typed,
    /// unless it has a formula already.
    pub(super) fn formula_in(
        &self,
        (sheet, row, col): CellCoord,
        style: usize,
        raw: &str,
    ) -> Result<Option<String>> {
        let formula = raw.strip_prefix('=').map(str::trim).filter(|formula| {
            !formula.is_empty()
                && (self.wb.format_code_for(style) != Some("@")
                    || self.wb.sheets[sheet]
                        .get_cell(row, col)
                        .is_some_and(|cell| cell.formula.is_some()))
        });
        let Some(formula) = formula else {
            return Ok(None);
        };
        let formula = self.wb.region.typed_formula(formula)?;
        let formula = crate::formula::sheet_range::with_quotes(&formula, |name| {
            format_sheet_qualifier(name).starts_with('\'')
        });
        check_formula_length(&formula)?;
        Ok(Some(formula.to_string()))
    }

    /// Type in many cells of a sheet as one edit: one calculation with this day for `TODAY()`,
    /// one new revision and one undo step.
    ///
    /// Each input is read as [`Self::set_cell_input`] reads it, in the order given: numbers,
    /// dates and formulas, text after an apostrophe, and nothing for an empty cell. Exactly
    /// the cells that are named change, also in rows that a filter hides, and a table grows
    /// over what is typed right below it. A host that does not trust a text starts it with an
    /// apostrophe.
    ///
    /// Everything stays as it was after an error: the cells and their results, the revision,
    /// the last report, undo and redo. There is nothing to confirm either, and an edit that
    /// waited for [`Self::confirm_range_edit`] is dropped. Besides what one input alone is
    /// refused for, such as a locked cell or a pivot table, this refuses
    /// - more than [`MAX_RANGE_EDIT_CELLS`] inputs, or two for the same cell,
    /// - a cell that a merged one covers, as [`PASTE_MERGE_MESSAGE`],
    /// - a part of an array formula. All of its cells together can be replaced,
    /// - table headers that would get another name than the typed one, because it is empty or
    ///   another column has it. Columns can swap their names. New formulas in the same call
    ///   see the new names,
    /// - what undo or redo could not keep, as [`INPUT_HISTORY_MESSAGE`]. The oldest steps make
    ///   room first, as for any edit. Inside [`Self::as_one_step`] only that step counts.
    ///
    /// As for a single input, a calculation that ran out of time is no error. The report says
    /// so. Without inputs nothing happens, and the last report comes back.
    pub fn set_cell_inputs_on(
        &mut self,
        sheet_idx: usize,
        inputs: &[CellInput<'_>],
        date: CivilDate,
    ) -> Result<RecalcReport> {
        // A host must not confirm an older edit when this one is refused.
        self.pending_range = None;
        self.check_inputs(sheet_idx, inputs)?;
        let Some(last) = inputs.last() else {
            return Ok(self.recalc.clone());
        };
        let before = self.snapshot();
        let prev_date = self.civil_date.replace(date);
        let result = self.enter_inputs(sheet_idx, inputs);
        self.civil_date = prev_date;
        match &result {
            Ok(_) => {
                self.indic_seed = last
                    .raw
                    .contains(['٠', '١', '٢', '٣', '٤', '٥', '٦', '٧', '٨', '٩'])
                    .then_some((self.revision, (sheet_idx, last.row, last.col)));
            }
            Err(_) => {
                tracing::debug!(cells = inputs.len(), "took back inputs that were refused");
                self.wb = CurrentBook(before);
            }
        }
        result
    }

    /// Whether the cells may change at all. Nothing is read or changed yet.
    fn check_inputs(&self, sheet_idx: usize, inputs: &[CellInput<'_>]) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, 0, 0)?;
        if inputs.len() > MAX_RANGE_EDIT_CELLS {
            return Err(JadawelError::SecurityLimit(
                "inputs exceed maximum cell count".into(),
            ));
        }
        let sheet = &self.wb.sheets[sheet_idx];
        let merges = size::Merges::new(sheet.merged_cells.clone());
        let is_guarded = sheet.protected || self.wb.pivot_ranges(sheet).next().is_some();
        let mut places = HashSet::with_capacity(inputs.len());
        let mut bytes = 0usize;
        for &CellInput { row, col, raw } in inputs {
            self.check_coords(sheet_idx, row, col)?;
            check_text_length(raw)?;
            if !places.insert((row, col)) {
                return Err(JadawelError::MalformedContent(INPUT_TWICE_MESSAGE.into()));
            }
            if merges.at(row, col).is_some_and(|m| !m.is_anchor(row, col)) {
                return Err(JadawelError::MalformedContent(PASTE_MERGE_MESSAGE.into()));
            }
            if is_guarded {
                self.check_unlocked(sheet, MergedRange::clamped(row, col, row, col))?;
            }
            bytes = bytes.saturating_add(raw.len());
        }
        if bytes > MAX_HISTORY_BYTES {
            return Err(history_full());
        }
        for (_, cell) in sheet.cells.busy() {
            let Some(array) = cell.fixed_array().filter(|_| cell.formula.is_some()) else {
                continue;
            };
            let rows = u64::from(array.end_row - array.start_row) + 1;
            let size = rows * (u64::from(array.end_col - array.start_col) + 1);
            let filled = if size <= places.len() as u64 {
                let cells = (array.start_row..=array.end_row)
                    .flat_map(|row| (array.start_col..=array.end_col).map(move |col| (row, col)));
                cells.filter(|at| places.contains(at)).count()
            } else {
                let inputs = inputs.iter();
                inputs.filter(|at| array.contains(at.row, at.col)).count()
            };
            if filled > 0 && (filled as u64) < size {
                return Err(JadawelError::MalformedContent(PART_OF_ARRAY_MESSAGE.into()));
            }
        }
        Ok(())
    }

    /// The edit itself. The caller puts the workbook back after an error, and nothing else
    /// has changed then.
    fn enter_inputs(&mut self, sheet_idx: usize, inputs: &[CellInput<'_>]) -> Result<RecalcReport> {
        let formats = self.wb.styles.len();
        self.note_inputs();
        // The copy shares all cells but those of the pages that this edit changes.
        let old = self.wb.clone();
        let totals = totals::Totals::of(&self.wb);
        let shown_blocks = Blocks::of(&self.wb.sheets[sheet_idx]);
        if !self.deferred() {
            spill::retract(&mut self.wb);
        }
        let blocks = Blocks::of(&self.wb.sheets[sheet_idx]);

        let headers = self.enter_headers(sheet_idx, inputs, &old)?;
        let in_cells = || inputs.iter().filter(|i| !headers.contains(&(i.row, i.col)));
        let mut styles = InputStyles::default();
        let mut is_shorter = false;
        for &CellInput { row, col, raw } in in_cells() {
            let at = (sheet_idx, row, col);
            let sheet = &self.wb.sheets[sheet_idx];
            // A result of a formula may have been in the cell until now.
            let is_known = sheet.get_cell(row, col).is_some();
            let book: &Workbook = if is_known { &self.wb } else { &old };
            let style = format::base_style(book, &book.sheets[sheet_idx], row, col);
            let formula = self.formula_in(at, style, raw)?;
            let above = (style == 0 && !raw.is_empty())
                .then(|| table_to_extend_unless(sheet, row, col, |r| shown_blocks.touched(r)))
                .and_then(|table| style_above(&self.wb, at, table));
            let input = Typed {
                raw,
                formula: formula.as_deref(),
                style: above.unwrap_or(style),
                inherits: sheet.empty_style(row, col).is_some(),
            };
            is_shorter |= write(&mut self.wb, at, &input, &mut styles);
            if raw.is_empty() {
                continue;
            }
            let sheet = &mut self.wb.sheets[sheet_idx];
            let grows = table_to_extend_unless(sheet, row, col, |r| blocks.touch(sheet, r));
            if let Some(table) = grows {
                extend_table(&mut sheet.tables[table], row);
                tables::dress_row(&mut self.wb, sheet_idx, row);
                // Each new row can have many more cells than were typed.
                self.check_cell_count()?;
            }
        }
        if is_shorter {
            recompute_sheet_extents(&mut self.wb.sheets[sheet_idx]);
        }
        totals.follow(&mut self.wb);
        self.check_cell_count()?;
        if approx_workbook_bytes(&self.wb) > MAX_HISTORY_BYTES {
            // Say no to arrays that fill too many cells before anything is worked out.
            let now = ArrayBudgetProjection::None;
            preflight_projected_array_budget(
                &self.wb,
                &self.eval_limits,
                self.clock.as_ref(),
                now,
            )?;
        }
        if !self.drawings_fit() {
            return Err(drawings_too_large());
        }
        let report = self.recalculate()?;
        self.check_cell_count()?;

        let sheet = &self.wb.sheets[sheet_idx];
        let follows = |&(row, col): &(u32, u32)| {
            let wraps = sheet.get_cell(row, col).is_some_and(|cell| {
                let a = self.wb.style(cell.style_id).alignment;
                a.wrap_text || a.text_rotation != 0
            });
            wraps || sheet.rows.get(&row).is_some_and(|spec| spec.fitted)
        };
        let places = || in_cells().map(|i| (i.row, i.col));
        let rows: BTreeSet<u32> = places().filter(follows).map(|(row, _)| row).collect();
        self.refit_each(sheet_idx, rows);
        self.widen_numbers(sheet_idx, places());
        self.check_formats(formats)?;

        // Nothing fails from here on.
        let (state, gone) = self.step_that_fits(old).ok_or_else(history_full)?;
        let approx_bytes = step_bytes(&state);
        for entry in self
            .redo_stack
            .drain(..)
            .chain(self.undo_stack.drain(..gone))
        {
            self.history_bytes = self.history_bytes.saturating_sub(entry.approx_bytes);
        }
        self.history_bytes = self.history_bytes.saturating_add(approx_bytes);
        self.undo_stack.push_back(UndoEntry {
            state,
            recalc: std::mem::replace(&mut self.recalc, report.clone()),
            revision: self.revision,
            approx_bytes,
        });
        self.revision = self.next_state(true);
        self.wb.pack_cells();
        Ok(report)
    }

    /// Put the inputs for table headers in place, all of them at once, and name the columns
    /// after them. Their places come back.
    fn enter_headers(
        &mut self,
        sheet_idx: usize,
        inputs: &[CellInput<'_>],
        old: &Workbook,
    ) -> Result<HashSet<(u32, u32)>> {
        let tables = self.wb.sheets[sheet_idx].tables.iter();
        let rows: Vec<MergedRange> = tables
            .filter(|table| table.header_row)
            .map(|table| MergedRange {
                end_row: table.range.start_row,
                ..table.range
            })
            .collect();
        let inputs = inputs.iter();
        let typed: BTreeMap<(u32, u32), &str> = inputs
            .filter(|i| rows.iter().any(|header| header.contains(i.row, i.col)))
            .map(|i| ((i.row, i.col), i.raw.strip_prefix('\'').unwrap_or(i.raw)))
            .collect();
        let refused = || JadawelError::MalformedContent(INPUT_HEADER_MESSAGE.into());
        if typed.values().any(|text| text.trim().is_empty()) {
            return Err(refused());
        }
        let mut styles = InputStyles::default();
        for (&(row, col), &text) in &typed {
            let style = format::base_style(old, &old.sheets[sheet_idx], row, col);
            let cell = Cell {
                value: CellValue::text(text),
                style_id: styles.quoted(&mut self.wb, style, false),
                ..Cell::default()
            };
            self.wb.sheets[sheet_idx].set_cell(row, col, cell);
        }
        let places: Vec<_> = typed.keys().copied().collect();
        paste::rename_table_headers(&mut self.wb, sheet_idx, &places);
        let sheet = &self.wb.sheets[sheet_idx];
        let is_kept = |(&(row, col), &text): (&(u32, u32), &&str)| {
            let cell = sheet.get_cell(row, col);
            matches!(cell.map(|cell| &cell.value), Some(CellValue::Text(now)) if **now == *text)
        };
        if !typed.iter().all(is_kept) {
            return Err(refused());
        }
        Ok(places.into_iter().collect())
    }

    fn check_cell_count(&self) -> Result<()> {
        if self.total_cells() > self.wb.max_cells() {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".into(),
            ));
        }
        Ok(())
    }

    /// The step that leads back to `old`, and how many of the oldest steps have to go for it.
    /// Undo turns a step into one for redo, which keeps the new cells instead of the old
    /// ones. Both fit, or there is none.
    fn step_that_fits(&mut self, old: Workbook) -> Option<(UndoState, usize)> {
        let change = CellChange::within(old.clone(), &self.wb, MAX_HISTORY_BYTES);
        let change = change.map(|change| UndoState::Cells(Box::new(change)));
        // All of a small workbook can take less than many results that changed.
        let whole = UndoState::Full(Box::new(old));
        let mut best: Option<(UndoState, usize)> = None;
        for mut state in change.into_iter().chain([whole]) {
            let Some(gone) = self.steps_in_the_way(&mut state) else {
                continue;
            };
            if best.as_ref().is_none_or(|(_, fewest)| gone < *fewest) {
                best = Some((state, gone));
            }
        }
        best
    }

    /// How many of the oldest undo steps leave no room for this new one, before or after it
    /// is undone. `None` if there is no room even without them. Redo ends with a new step.
    fn steps_in_the_way(&mut self, state: &mut UndoState) -> Option<usize> {
        let redo: usize = self.redo_stack.iter().map(|entry| entry.approx_bytes).sum();
        let mut bytes = self.history_bytes.saturating_sub(redo);
        let mut gone = (self.undo_stack.len() + 1).saturating_sub(MAX_UNDO_STEPS);
        for entry in self.undo_stack.iter().take(gone) {
            bytes = bytes.saturating_sub(entry.approx_bytes);
        }
        let mut fits = true;
        // Undone, and then done again.
        for _ in 0..2 {
            let own = step_bytes(state);
            while fits {
                let kept = self.undo_stack.iter().skip(gone).map(|entry| &entry.state);
                let books = kept.chain([&*state]).filter_map(UndoState::book);
                let shared = self.retained_parts(books);
                if bytes.saturating_add(own).saturating_add(shared) <= MAX_HISTORY_BYTES {
                    break;
                }
                match self.undo_stack.get(gone) {
                    Some(entry) => {
                        bytes = bytes.saturating_sub(entry.approx_bytes);
                        gone += 1;
                    }
                    None => fits = false,
                }
            }
            self.swap_state(state);
        }
        fits.then_some(gone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day() -> CivilDate {
        CivilDate::new(2026, 6, 15).unwrap()
    }

    fn column(texts: &[String], col: u32) -> Vec<CellInput<'_>> {
        let cells = (0..).zip(texts);
        cells
            .map(|(row, raw)| CellInput { row, col, raw })
            .collect()
    }

    fn calculations(run: impl FnOnce()) -> usize {
        CALCULATIONS.with(|count| count.set(0));
        run();
        CALCULATIONS.with(|count| count.get())
    }

    /// Everything that an edit may not touch when it is refused.
    fn state(s: &EditSession) -> (Arc<Workbook>, [u64; 2], [usize; 4]) {
        let steps = [s.undo_stack.len(), s.redo_stack.len()];
        let report = s.recalc.evaluated_cells;
        (
            s.snapshot(),
            [s.revision, s.next_revision],
            [steps[0], steps[1], s.history_bytes, report],
        )
    }

    fn assert_same(s: &EditSession, before: &(Arc<Workbook>, [u64; 2], [usize; 4])) {
        let now = state(s);
        assert!(Arc::ptr_eq(&now.0, &before.0));
        assert_eq!((now.1, now.2), (before.1, before.2));
        assert!(s.pending_range.is_none() && s.civil_date.is_none());
    }

    /// Each number has a formula beside it, and one adds them all up.
    fn formulas(rows: u32) -> EditSession {
        let mut wb = EditSession::new_blank(false).workbook().clone();
        let formula = |text: String| Cell {
            formula: Some(Arc::from(text)),
            ..Cell::default()
        };
        for row in 0..rows {
            wb.sheets[0].set_cell(row, 1, formula(format!("A{}*2", row + 1)));
        }
        wb.sheets[0].set_cell(0, 2, formula(format!("SUM(B1:B{rows})")));
        EditSession::from_workbook(wb)
    }

    #[test]
    fn thousands_of_inputs_are_worked_out_once() {
        let rows = 3000;
        let mut s = formulas(rows);
        let texts: Vec<String> = (1..=rows).map(|n| n.to_string()).collect();
        let total = |s: &EditSession| s.wb.sheets[0].get_cell(0, 2).unwrap().value.clone();
        let before = total(&s);
        let count = calculations(|| {
            let report = s.set_cell_inputs_on(0, &column(&texts, 0), day()).unwrap();
            assert!(!report.incomplete());
        });
        assert_eq!(count, 1);
        assert_eq!((s.revision(), s.undo_stack.len()), (1, 1));
        let sum = CellValue::Number(f64::from(rows * (rows + 1)));
        assert_eq!(total(&s), sum);
        let count = calculations(|| {
            assert!(s.undo());
            assert_eq!(total(&s), before);
            assert!(s.wb.sheets[0].get_cell(rows - 1, 0).is_none());
            assert_eq!(s.revision(), 0);
            assert!(s.redo());
            assert_eq!(total(&s), sum);
            assert_eq!(s.revision(), 1);
        });
        assert_eq!(count, 0);
    }

    #[test]
    fn a_late_error_takes_everything_back() {
        let mut s = formulas(2000);
        s.set_cell_input(0, 0, 5, "one").unwrap();
        s.set_cell_input(0, 0, 5, "two").unwrap();
        assert!(s.undo());
        let before = state(&s);
        let mut texts: Vec<String> = (0..2000).map(|n| n.to_string()).collect();
        // Before anything is worked out.
        texts.push(format!("={}1", "1+".repeat(MAX_FORMULA_CHARS)));
        let count = calculations(|| {
            let result = s.set_cell_inputs_on(0, &column(&texts, 0), day());
            assert!(matches!(result, Err(JadawelError::MalformedContent(_))));
        });
        assert_eq!(count, 0);
        assert_same(&s, &before);
        // And by the calculation itself.
        texts.pop();
        let no_day = CivilDate {
            year: 2026,
            month: 13,
            day: 1,
        };
        let count = calculations(|| {
            let result = s.set_cell_inputs_on(0, &column(&texts, 0), no_day);
            assert!(matches!(result, Err(JadawelError::InvalidClock(_))));
        });
        assert_eq!(count, 1);
        assert_same(&s, &before);
        assert!(s.redo());
        let text = |s: &EditSession| s.wb.sheets[0].get_cell(0, 5).map(|c| c.value.clone());
        assert_eq!(text(&s), Some(CellValue::text("two")));
        assert!(s.undo() && s.undo());
        assert_eq!(text(&s), None);
    }

    #[test]
    fn inputs_that_redo_could_not_keep_are_refused_and_wait_for_nothing() {
        let mut s = EditSession::new_blank(false);
        s.set_cell_input(0, 0, 5, "one").unwrap();
        s.set_cell_input(0, 0, 5, "two").unwrap();
        assert!(s.undo());
        let before = state(&s);
        // The cells are empty, so undo needs next to nothing. The texts alone would fit, but
        // not with what comes with each cell. One more does not fit at all.
        let most = MAX_HISTORY_BYTES / MAX_CELL_TEXT_CHARS;
        for (count, calculated) in [(most, 1), (most + 1, 0)] {
            let texts = vec!["x".repeat(MAX_CELL_TEXT_CHARS); count];
            let count = calculations(|| {
                let result = s.set_cell_inputs_on(0, &column(&texts, 0), day());
                assert!(
                    matches!(result, Err(JadawelError::SecurityLimit(why)) if why == INPUT_HISTORY_MESSAGE)
                );
            });
            assert_eq!(count, calculated);
            assert_same(&s, &before);
            assert!(!s.confirm_range_edit(true).unwrap());
            assert_same(&s, &before);
        }
        assert!(s.redo());
        let cell = s.wb.sheets[0].get_cell(0, 5).unwrap();
        assert_eq!(cell.value, CellValue::text("two"));
    }

    #[test]
    fn the_oldest_steps_make_room_for_redo() {
        let mut wb = EditSession::new_blank(false).workbook().clone();
        let mut other = Sheet::new("Other");
        let long = "x".repeat(MAX_CELL_TEXT_CHARS);
        for row in 0..160 {
            let cell = Cell {
                value: CellValue::text(&*long),
                ..Cell::default()
            };
            other.set_cell(row, 0, cell);
        }
        wb.sheets.push(other);
        let mut s = EditSession::from_workbook(wb);
        // Each of these steps keeps about a third of what the history can hold.
        for text in ["1", "2", "3"] {
            s.set_cell_input(0, 0, 5, text).unwrap();
        }
        assert_eq!(s.undo_stack.len(), 3);
        // Undo of this one is small, and redo is not.
        let texts = vec![long; 100];
        s.set_cell_inputs_on(0, &column(&texts, 0), day()).unwrap();
        assert_eq!(s.undo_stack.len(), 3);
        for _ in 0..2 {
            assert!(s.undo());
            assert!(s.wb.sheets[0].get_cell(99, 0).is_none());
            assert_eq!((s.undo_stack.len(), s.redo_stack.len()), (2, 1));
            assert!(s.history_bytes + s.history_shared_bytes() <= MAX_HISTORY_BYTES);
            assert!(s.redo());
            assert!(s.wb.sheets[0].get_cell(99, 0).is_some());
            assert_eq!((s.undo_stack.len(), s.redo_stack.len()), (3, 0));
        }
        // The steps before it still work too.
        assert!(s.undo() && s.undo() && s.undo() && !s.undo());
        let cell = s.wb.sheets[0].get_cell(0, 5).unwrap();
        assert_eq!(cell.value, CellValue::Number(1.));
        assert!(s.redo() && s.redo() && s.redo() && !s.redo());
        assert!(s.wb.sheets[0].get_cell(99, 0).is_some());
    }

    #[test]
    fn a_full_list_of_steps_loses_only_its_oldest() {
        let mut s = EditSession::new_blank(false);
        for n in 0..MAX_UNDO_STEPS {
            s.set_cell_input(0, 0, 5, &n.to_string()).unwrap();
        }
        assert_eq!(s.undo_stack.len(), MAX_UNDO_STEPS);
        let texts = ["7".to_owned(), "8".to_owned()];
        s.set_cell_inputs_on(0, &column(&texts, 0), day()).unwrap();
        assert_eq!(s.undo_stack.len(), MAX_UNDO_STEPS);
        assert!(s.undo());
        assert!(s.wb.sheets[0].get_cell(1, 0).is_none());
        assert!(s.redo());
        assert!(s.wb.sheets[0].get_cell(1, 0).is_some());
        let sum: usize = s.undo_stack.iter().map(|entry| entry.approx_bytes).sum();
        assert_eq!(s.history_bytes, sum);
    }
}
