// SPDX-License-Identifier: MPL-2.0
//! What somebody types in cells: one at a time, or many places at once as one edit.
use super::cell_change::CellChange;
use super::*;
use crate::table_looks::Painted;

/// Shown when two of the inputs are for the same cell.
pub const INPUT_TWICE_MESSAGE: &str = "Each cell can only be filled once at a time.";
/// Shown when something is typed, pasted or filled in over a result of a formula in another
/// cell that stays there for now, because the workbook is only calculated on request or the
/// results are too many to work out again. A later calculation could put the result back.
pub const INPUT_SPILL_MESSAGE: &str =
    "These cells show results of one formula. Change that formula first.";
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

#[cfg(test)]
thread_local! {
    /// How often a test had everything around a table looked at.
    static LOOKS_AROUND: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The tables of a sheet that grow while inputs go in. What is around a table is only looked
/// at once, however many rows it gets.
struct Growth {
    /// The tables by the row right below them and their first column.
    below: BTreeMap<(u32, u32), usize>,
    /// The first row that a table cannot have.
    ends: HashMap<usize, u32>,
    /// Array formulas and pivot tables. No table grows over them.
    blocks: Vec<MergedRange>,
    /// The tables whose filter has to be written again.
    filters: BTreeSet<usize>,
    styles: Painted,
}

impl Growth {
    /// `replaced` are the cells that get an input. An array formula among them goes away.
    fn of(wb: &Workbook, sheet: &Sheet, replaced: &HashSet<(u32, u32)>) -> Self {
        let tables = sheet.tables.iter().enumerate();
        let below = tables
            .filter(|(_, table)| !table.total_row)
            .map(|(i, table)| ((table.range.end_row + 1, table.range.start_col), i));
        let arrays = sheet.cells.busy().filter_map(|(at, cell)| {
            let area = cell.array_range.filter(|_| !replaced.contains(at))?;
            let is_one = (area.start_row, area.start_col) == (area.end_row, area.end_col);
            (!is_one).then_some(area)
        });
        Self {
            below: below.collect(),
            ends: HashMap::new(),
            blocks: arrays.chain(wb.pivot_ranges(sheet)).collect(),
            filters: BTreeSet::new(),
            styles: Painted::new(),
        }
    }

    /// The table that gets this row when something is typed in the cell.
    fn table_for(&mut self, sheet: &Sheet, row: u32, col: u32) -> Option<usize> {
        let (&(next, _), &table) = self.below.range(..=(row, col)).next_back()?;
        if next != row || col > sheet.tables[table].range.end_col {
            return None;
        }
        let blocks = &self.blocks;
        let end = self.ends.entry(table).or_insert_with(|| {
            #[cfg(test)]
            LOOKS_AROUND.with(|count| count.set(count.get() + 1));
            let own = sheet.tables[table].range;
            let others = sheet.tables.iter().enumerate();
            let others = others.filter(|(i, _)| *i != table).map(|(_, t)| t.range);
            others
                .chain(sheet.merged_cells.iter().copied())
                .chain(blocks.iter().copied())
                .filter(|area| {
                    area.end_row > own.end_row
                        && area.start_col <= own.end_col
                        && area.end_col >= own.start_col
                })
                .map(|area| area.start_row.max(own.end_row + 1))
                .min()
                .unwrap_or(MAX_EXCEL_ROWS)
        });
        (row < *end).then_some(table)
    }

    fn grow(&mut self, wb: &mut Workbook, sheet: usize, table: usize, row: u32) {
        let own = &mut wb.sheets[sheet].tables[table];
        if stretch_table(own, row) {
            self.filters.insert(table);
        }
        let first_col = own.range.start_col;
        self.below.remove(&(row, first_col));
        self.below.insert((row + 1, first_col), table);
        tables::dress_row(wb, sheet, table, row, &mut self.styles);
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

/// How many of the places are in each of the areas. An area can be as large as a damaged
/// file says and nothing goes through its cells.
pub(super) fn count_in(places: &HashSet<(u32, u32)>, areas: &[MergedRange]) -> Vec<usize> {
    let mut found = vec![0; areas.len()];
    if areas.is_empty() {
        return found;
    }
    let mut places: Vec<(u32, u32)> = places.iter().copied().collect();
    places.sort_unstable();
    let mut cols: Vec<u32> = places.iter().map(|&(_, col)| col).collect();
    cols.sort_unstable();
    cols.dedup();
    let before_col = |end: u32| cols.partition_point(|&col| col < end);
    // From the top down. What is above an area goes off what is above its end.
    let mut edges: Vec<(u32, usize, bool)> = Vec::with_capacity(areas.len() * 2);
    for (i, area) in areas.iter().enumerate() {
        edges.push((area.start_row, i, false));
        edges.push((area.end_row.saturating_add(1), i, true));
    }
    edges.sort_unstable();
    // A Fenwick tree with the number of places in each column so far.
    let mut tree = vec![0usize; cols.len()];
    let mut places = places.into_iter().peekable();
    for (row, i, is_end) in edges {
        while let Some((_, col)) = places.next_if(|place| place.0 < row) {
            let mut at = before_col(col);
            while let Some(count) = tree.get_mut(at) {
                *count += 1;
                at |= at + 1;
            }
        }
        let before = |end: usize| {
            let (mut at, mut sum) = (end, 0);
            while at > 0 {
                sum += tree[at - 1];
                at &= at - 1;
            }
            sum
        };
        let area = areas[i];
        let above =
            before(before_col(area.end_col.saturating_add(1))) - before(before_col(area.start_col));
        found[i] = if is_end { above - found[i] } else { above };
    }
    found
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
    /// The table that gets this row when something is typed in the cell. Results that are
    /// taken back first are not in the way, and neither is an array formula that the input
    /// replaces. Locked cells and pivot tables are, because all of the new row changes.
    pub(super) fn table_for_input(&self, index: usize, row: u32, col: u32) -> Option<usize> {
        let sheet = &self.wb.sheets[index];
        table_to_extend_unless(sheet, row, col, |area| {
            let blocks = |at: (u32, u32), array: MergedRange| {
                let is_one = (array.start_row, array.start_col) == (array.end_row, array.end_col);
                at != (row, col) && !is_one && ranges_intersect(array, area)
            };
            let fixed = |(&at, cell): (&(u32, u32), &Cell)| {
                let is_fixed = cell.formula.is_none() || cell.spill.is_none();
                let array = cell.array_range.filter(|_| is_fixed);
                array.is_some_and(|array| blocks(at, array))
            };
            let results = spill::staying(&self.wb, index, self.deferred());
            self.check_unlocked(sheet, area).is_err()
                || sheet.cells.busy().any(fixed)
                || results.iter().any(|&(at, array)| blocks(at, array))
        })
    }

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
    /// over what is typed right below it. The new row then looks like the one above, but no
    /// table grows over a pivot table or a locked cell of a protected sheet. A host that does
    /// not trust a text starts it with an apostrophe.
    ///
    /// Everything stays as it was after an error: the cells and their results, the revision,
    /// the last report, undo and redo. Nothing of it waits for [`Self::confirm_range_edit`].
    /// An older edit that does still waits, as it does without any inputs, so a host only
    /// confirms after [`UNDO_WARNING`]. Besides what one input alone is refused for, such as a
    /// locked cell or a pivot table, this refuses
    /// - more than [`MAX_RANGE_EDIT_CELLS`] inputs, or two for the same cell,
    /// - a cell that a merged one covers, as [`PASTE_MERGE_MESSAGE`],
    /// - a part of an array formula. All of its cells together can be replaced,
    /// - the same for results that a formula filled in, as [`INPUT_SPILL_MESSAGE`], if they are
    ///   not taken back for this edit: the workbook is only calculated on request, or they are
    ///   too many to work out again,
    /// - table headers that would get another name than the typed one, because it is empty or
    ///   another column has it, and those that are too long, as [`TABLE_NAME_MESSAGE`].
    ///   Columns can swap their names. New formulas in the same call see the new names. The
    ///   links of the headers stay,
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
        let places = self.check_inputs(sheet_idx, inputs)?;
        let Some(last) = inputs.last() else {
            return Ok(self.recalc.clone());
        };
        let before = self.snapshot();
        let prev_date = self.civil_date.replace(date);
        let result = self.enter_inputs(sheet_idx, inputs, &places);
        self.civil_date = prev_date;
        match &result {
            Ok(_) => {
                self.pending_range = None;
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

    /// Whether the cells may change at all. Nothing is read or changed yet. Their places come
    /// back.
    fn check_inputs(
        &self,
        sheet_idx: usize,
        inputs: &[CellInput<'_>],
    ) -> Result<HashSet<(u32, u32)>> {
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
        let fixed = sheet.cells.busy().filter_map(|(_, cell)| {
            let array = cell.fixed_array().filter(|_| cell.formula.is_some())?;
            Some((array, PART_OF_ARRAY_MESSAGE))
        });
        // Other results are taken back before the inputs go in. Here nobody could tell an
        // input from a result later.
        let results = self.results_to_keep(sheet_idx);
        let results = results.iter().map(|&(_, area)| (area, INPUT_SPILL_MESSAGE));
        let (arrays, messages): (Vec<_>, Vec<_>) = fixed.chain(results).unzip();
        let found = count_in(&places, &arrays);
        for ((array, message), filled) in arrays.iter().zip(messages).zip(found) {
            let rows = u64::from(array.end_row - array.start_row) + 1;
            let size = rows * (u64::from(array.end_col - array.start_col) + 1);
            if filled > 0 && (filled as u64) < size {
                return Err(JadawelError::MalformedContent(message.into()));
            }
        }
        Ok(places)
    }

    /// The edit itself. The caller puts the workbook back after an error, and nothing else
    /// has changed then.
    fn enter_inputs(
        &mut self,
        sheet_idx: usize,
        inputs: &[CellInput<'_>],
        places: &HashSet<(u32, u32)>,
    ) -> Result<RecalcReport> {
        let formats = self.wb.styles.len();
        self.note_inputs();
        // The copy shares all cells but those of the pages that this edit changes.
        let old = self.wb.clone();
        let totals = totals::Totals::of(&self.wb);
        if !self.deferred() {
            spill::retract(&mut self.wb);
        }
        let mut growth = Growth::of(&self.wb, &self.wb.sheets[sheet_idx], places);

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
            // The same answer for how the input is read and for whether the table grows.
            let table = (!raw.is_empty())
                .then(|| growth.table_for(sheet, row, col))
                .flatten()
                .filter(|&table| self.may_get_row(sheet, table, row));
            let above = (style == 0)
                .then(|| style_above(&self.wb, at, table))
                .flatten();
            let input = Typed {
                raw,
                formula: formula.as_deref(),
                style: above.unwrap_or(style),
                inherits: sheet.empty_style(row, col).is_some(),
            };
            is_shorter |= write(&mut self.wb, at, &input, &mut styles);
            if let Some(table) = table {
                growth.grow(&mut self.wb, sheet_idx, table, row);
                // Each new row can have many more cells than were typed.
                self.check_cell_count()?;
            }
        }
        for &table in &growth.filters {
            write_filter_range(&mut self.wb.sheets[sheet_idx].tables[table]);
        }
        if is_shorter {
            recompute_sheet_extents(&mut self.wb.sheets[sheet_idx]);
        }
        totals.follow(&mut self.wb);
        paste::check_new_names(&old, &self.wb)?;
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

    /// Whether a table may take this row in. That also changes cells that nobody typed in.
    fn may_get_row(&self, sheet: &Sheet, table: usize, row: u32) -> bool {
        let area = MergedRange {
            start_row: row,
            end_row: row,
            ..sheet.tables[table].range
        };
        !sheet.protected || self.check_unlocked(sheet, area).is_ok()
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
        // By their first cell. No two tables share one.
        let rows: BTreeMap<(u32, u32), u32> = tables
            .filter(|table| table.header_row)
            .map(|table| table.range)
            .map(|area| ((area.start_row, area.start_col), area.end_col))
            .collect();
        let is_header = |row: u32, col: u32| {
            let before = rows.range(..=(row, col)).next_back();
            before.is_some_and(|(at, &last)| at.0 == row && col <= last)
        };
        let typed: BTreeMap<(u32, u32), &str> = inputs
            .iter()
            .filter(|i| is_header(i.row, i.col))
            .map(|i| ((i.row, i.col), i.raw.strip_prefix('\'').unwrap_or(i.raw)))
            .collect();
        let refused = || JadawelError::MalformedContent(INPUT_HEADER_MESSAGE.into());
        if typed.values().any(|text| text.trim().is_empty()) {
            return Err(refused());
        }
        let is_long = |text: &&str| text.encode_utf16().count() > crate::table::MAX_COLUMN_NAME;
        if typed.values().any(is_long) {
            return Err(JadawelError::MalformedContent(TABLE_NAME_MESSAGE.into()));
        }
        for text in typed.values() {
            tables::check_letters(text)?;
        }
        let before = &old.sheets[sheet_idx];
        let named = typed.iter().map(|(&(row, col), &text)| {
            let old = before.get_cell(row, col);
            let cell = Cell {
                value: CellValue::text(text),
                hyperlink: old.and_then(|old| old.hyperlink.clone()),
                ..Cell::default()
            };
            ((row, col), cell)
        });
        let sheet = &self.wb.sheets[sheet_idx];
        // Here only a number after a name that is taken can make it too long.
        let headers = paste::NewHeaders::plan(sheet, &named.collect()).map_err(|_| refused())?;
        let mut styles = InputStyles::default();
        for &(row, col) in typed.keys() {
            let style = format::base_style(old, before, row, col);
            let cell = Cell {
                style_id: styles.quoted(&mut self.wb, style, false),
                ..Cell::default()
            };
            self.wb.sheets[sheet_idx].set_cell(row, col, cell);
        }
        headers.put(&mut self.wb, sheet_idx);
        let sheet = &self.wb.sheets[sheet_idx];
        let is_kept = |(&(row, col), &text): (&(u32, u32), &&str)| {
            let cell = sheet.get_cell(row, col);
            matches!(cell.map(|cell| &cell.value), Some(CellValue::Text(now)) if **now == *text)
        };
        if !typed.iter().all(is_kept) {
            return Err(refused());
        }
        Ok(typed.into_keys().collect())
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

    /// Two columns with one row, and a filter that came from a file.
    fn imported_table() -> EditSession {
        let mut s = EditSession::new_blank(false);
        for (row, col, raw) in [(0, 0, "a"), (0, 1, "b"), (1, 0, "1"), (1, 1, "10%")] {
            s.set_cell_input(0, row, col, raw).unwrap();
        }
        s.create_table(0, 0, 0, 1, 1, TableCreateOptions::default())
            .unwrap();
        let table = &mut s.wb.sheets[0].tables[0];
        table.style_id = Some("Jadawel Teal Columns".into());
        let mut filter = TableAutoFilter::simple(table.range);
        filter.raw_element_xml = Some(r#"<autoFilter ref="A1:B2"/>"#.into());
        table.autofilter = Some(filter);
        s
    }

    fn end(s: &EditSession) -> u32 {
        s.wb.sheets[0].tables[0].range.end_row
    }

    #[test]
    fn a_long_table_looks_around_and_writes_its_filter_once() {
        let mut s = imported_table();
        for row in 0..2000 {
            let merge = MergedRange::clamped(row, 10, row, 11);
            s.wb.sheets[0].merged_cells.push(merge);
        }
        let texts: Vec<String> = (0..3000).map(|n| n.to_string()).collect();
        let inputs: Vec<_> = (2..)
            .zip(&texts)
            .map(|(row, raw)| CellInput { row, col: 0, raw })
            .collect();
        LOOKS_AROUND.with(|count| count.set(0));
        crate::table_xml::REMAPS.with(|count| count.set(0));
        let count = calculations(|| {
            s.set_cell_inputs_on(0, &inputs, day()).unwrap();
        });
        assert_eq!(count, 1);
        assert_eq!(LOOKS_AROUND.with(|count| count.get()), 1);
        assert_eq!(crate::table_xml::REMAPS.with(|count| count.get()), 1);
        assert_eq!(end(&s), 3001);
        let filter = s.wb.sheets[0].tables[0].autofilter.as_ref().unwrap();
        assert_eq!(filter.range.end_row, 3001);
        let xml = filter.raw_element_xml.as_deref();
        assert_eq!(xml, Some(r#"<autoFilter ref="A1:B3002"/>"#));
        // The cells beside them look like the first row, and have the colour of their column.
        let cell = s.wb.sheets[0].get_cell(3001, 1).unwrap();
        let style = s.wb.style(cell.style_id);
        assert!(cell.value.is_empty() && style.fill.background.is_some());
        assert_eq!(s.wb.format_code_for(cell.style_id), Some("0%"));
        assert!(s.undo());
        assert_eq!(end(&s), 1);
        assert!(s.redo());
        assert_eq!(end(&s), 3001);
    }

    #[test]
    fn a_table_stops_above_a_pivot_table() {
        let mut s = imported_table();
        let source = MergedRange::clamped(0, 0, 1, 1);
        let report = s
            .create_pivot(0, source, "rows=1 values=2:sum", false)
            .unwrap();
        // The same report, but below the table and under its second column only.
        let mut summary = s.wb.sheets[report]
            .summaries
            .values()
            .next()
            .unwrap()
            .clone();
        summary.output = MergedRange::clamped(4, 1, 6, 2);
        // It came from a file and was changed since. Others are ordinary cells.
        summary.origin = Some(crate::model::PivotOrigin {
            table: String::new(),
            cache: String::new(),
            name: String::new(),
            protected: summary.output,
            timelines: Vec::new(),
            dirty: true,
        });
        s.wb.sheets[0].summaries.insert((4, 1), summary);
        assert!(s.set_cell_input(0, 4, 1, "1").is_err());
        let texts = ["1", "2", "3", "4"].map(str::to_owned);
        let inputs: Vec<_> = (2..)
            .zip(&texts)
            .map(|(row, raw)| CellInput { row, col: 0, raw })
            .collect();
        s.set_cell_inputs_on(0, &inputs, day()).unwrap();
        assert_eq!(end(&s), 3);
        let sheet = &s.wb.sheets[0];
        assert!(sheet.get_cell(3, 1).is_some() && sheet.get_cell(4, 1).is_none());
        assert_eq!(sheet.get_cell(5, 0).unwrap().value, CellValue::Number(4.));
    }

    /// `=SEQUENCE(3)` at the top of some columns as a file has it: how many of the results
    /// have a cell, and the last row that the file claims for them.
    fn claimed(spills: &[(u32, u32, u32)], budget: usize) -> EditSession {
        let mut s = EditSession::new_blank(false);
        let sheet = &mut s.wb.sheets[0];
        for &(col, rows, last) in spills {
            for row in 0..rows {
                let is_first = row == 0;
                let cell = Cell {
                    value: CellValue::Number(f64::from(row + 1)),
                    formula: is_first.then(|| Arc::from("SEQUENCE(3)")),
                    spill: is_first.then(Arc::default),
                    array_range: is_first.then(|| MergedRange::clamped(0, col, last, col)),
                    ..Cell::default()
                };
                sheet.set_cell(row, col, cell);
            }
        }
        s.wb.limits = limits(budget);
        s
    }

    fn limits(max_materialized_cells: usize) -> Arc<SecurityLimits> {
        Arc::new(SecurityLimits {
            max_materialized_cells,
            ..SecurityLimits::default()
        })
    }

    /// Put 50 in A2, in each of the ways to do that.
    fn ways_to_fill_a2(s: &mut EditSession) -> [Result<()>; 3] {
        let input = CellInput {
            row: 1,
            col: 0,
            raw: "50",
        };
        let clip = crate::clipboard::Clip::from_text("50").unwrap();
        let area = MergedRange::clamped(1, 0, 1, 0);
        [
            s.set_cell_inputs_on(0, &[input], day()).map(drop),
            s.set_cell_input(0, 1, 0, "50").map(drop),
            s.paste(0, area, &clip, PasteMode::Values).map(drop),
        ]
    }

    fn a2(s: &EditSession) -> CellValue {
        s.wb.sheets[0].get_cell(1, 0).unwrap().value.clone()
    }

    #[test]
    fn results_that_a_higher_limit_takes_back_are_not_typed_over() {
        use crate::calculation::Mode;
        for mode in [Mode::Manual, Mode::Automatic] {
            let mut s = claimed(&[(0, 2, 2)], 2);
            s.wb.calculation.mode = mode;
            let before = state(&s);
            for result in ways_to_fill_a2(&mut s) {
                let error = result.unwrap_err().to_string();
                assert!(error.contains(INPUT_SPILL_MESSAGE), "{mode:?}: {error}");
            }
            assert_same(&s, &before);
            s.set_workbook_limits(&limits(5));
            s.recalculate_with_date(Some(day())).unwrap();
            assert_eq!(a2(&s), CellValue::Number(2.), "{mode:?}");
            if mode == Mode::Automatic {
                // Now they can be taken back first, and what is typed stays.
                for result in ways_to_fill_a2(&mut s) {
                    result.unwrap();
                }
                s.recalculate_with_date(Some(day())).unwrap();
                assert_eq!(a2(&s), CellValue::Number(50.));
            }
        }
    }

    #[test]
    fn results_that_deleted_rows_make_small_are_not_typed_over() {
        use crate::calculation::Mode;
        for mode in [Mode::Manual, Mode::Automatic] {
            // One cell more than is ever taken back.
            let last = MAX_RANGE_EDIT_CELLS as u32;
            let mut s = claimed(&[(0, 2, last)], MAX_RANGE_EDIT_CELLS * 2);
            s.wb.calculation.mode = mode;
            s.watch_commits();
            let before = state(&s);
            for result in ways_to_fill_a2(&mut s) {
                let error = result.unwrap_err().to_string();
                assert!(error.contains(INPUT_SPILL_MESSAGE), "{mode:?}: {error}");
            }
            assert_same(&s, &before);
            // A cell beside them takes its input, and that is all that changed.
            s.set_cell_input(0, 1, 1, "50").unwrap();
            let commit = s.take_commit();
            assert_eq!(commit, Commit::Cells(vec![(0, 1, 1)]), "{mode:?}");
            // Three rows are left of them, which the next calculation takes back.
            s.delete_rows(0, 3, last - 2).unwrap();
            s.recalculate_with_date(Some(day())).unwrap();
            assert_eq!(a2(&s), CellValue::Number(2.), "{mode:?}");
            let sheet = &s.wb.sheets[0];
            let beside = sheet.get_cell(1, 1).unwrap().value.clone();
            assert_eq!(beside, CellValue::Number(50.));
            // This one was never there before.
            let last = sheet.get_cell(2, 0).map(|cell| cell.value.clone());
            assert_eq!(last, Some(CellValue::Number(3.)), "{mode:?}");
        }
    }

    #[test]
    fn names_on_the_way_to_others_stay_short() {
        let mut s = EditSession::new_blank(false);
        let marks = "\u{E000}".repeat(5000);
        let sheet = &mut s.wb.sheets[0];
        let formulas = [
            format!("LEN(\"{marks}\")"),
            // Three names that are taken. The apostrophe in the second one says nothing.
            "SUM(Sales[\u{E000}1],Sales[\u{E000}1'2],Sales[\u{E000}3])".into(),
            format!("Sales[\u{E000}{}]", "9".repeat(50)),
        ];
        for (row, formula) in (0..).zip(formulas) {
            let cell = Cell {
                formula: Some(formula.into()),
                ..Cell::default()
            };
            sheet.set_cell(row, 0, cell);
        }
        let gone = ["\u{E000}2", "a"];
        let names = paste::unused_names(&s.wb, gone.into_iter(), 9);
        let numbers = [4, 5, 6, 7, 8, 9, 10, 11, 13];
        assert_eq!(names, numbers.map(|n| format!("\u{E000}{n}")));
    }

    #[test]
    fn places_are_counted_in_areas_of_any_size() {
        let places: HashSet<_> = (0..40).map(|n| (n * 7 % 13, n * 5 % 11)).collect();
        let mut areas = vec![MergedRange::clamped(0, 0, u32::MAX - 1, u32::MAX - 1)];
        for n in 0..60 {
            let (row, col) = (n * 3 % 14, n * 7 % 12);
            areas.push(MergedRange::clamped(row, col, row + n % 5, col + n % 4));
        }
        let found = count_in(&places, &areas);
        for (area, found) in areas.iter().zip(found) {
            let inside = places.iter().filter(|at| area.contains(at.0, at.1));
            assert_eq!(found, inside.count(), "{area:?}");
        }
        assert_eq!(count_in(&HashSet::new(), &areas), vec![0; areas.len()]);
    }

    #[test]
    fn results_without_room_to_take_them_back_are_not_typed_over() {
        // Five cells of the six, and room for no more.
        let mut s = claimed(&[(0, 2, 2), (2, 3, 2)], 5);
        // Only the first one fits in what may be taken back.
        let at = |row, col, raw| CellInput { row, col, raw };
        let staying = s.results_to_keep(0);
        assert_eq!(staying, [((0, 2), MergedRange::clamped(0, 2, 2, 2))]);
        let before = state(&s);
        let refused = |result: Result<()>| {
            let error = result.unwrap_err().to_string();
            assert!(error.contains(INPUT_SPILL_MESSAGE), "{error}");
        };
        for raw in ["50", "=1", ""] {
            let inputs = [at(0, 0, ""), at(1, 2, raw)];
            refused(s.set_cell_inputs_on(0, &inputs, day()).map(drop));
            assert_same(&s, &before);
            refused(s.set_cell_input(0, 1, 2, raw).map(drop));
            assert_same(&s, &before);
        }
        let clip = crate::clipboard::Clip::from_text("50").unwrap();
        let area = MergedRange::clamped(1, 2, 1, 2);
        refused(s.paste(0, area, &clip, PasteMode::Values).map(drop));
        assert_same(&s, &before);
        // All of them together can go, and what is typed stays.
        let inputs = [at(0, 0, ""), at(0, 2, "7"), at(1, 2, "50"), at(2, 2, "9")];
        s.set_cell_inputs_on(0, &inputs, day()).unwrap();
        s.recalculate_with_date(Some(day())).unwrap();
        let cells = &s.wb.sheets[0].cells;
        let numbers: Vec<_> = (0..3).map(|row| cells[&(row, 2)].value.clone()).collect();
        assert_eq!(numbers, [7., 50., 9.].map(CellValue::Number));
    }

    #[test]
    fn a_swap_of_names_keeps_what_charts_and_shapes_refer_to() {
        let mut s = EditSession::new_blank(false);
        for (row, col, raw) in [(0, 0, "a"), (0, 1, "b"), (1, 0, "1"), (1, 1, "2")] {
            s.set_cell_input(0, row, col, raw).unwrap();
        }
        let options = TableCreateOptions {
            name: Some("Sales".into()),
            ..Default::default()
        };
        s.create_table(0, 0, 0, 1, 1, options).unwrap();
        // Columns that are gone, with the names that a swap could use on its way.
        let (first, second) = ("Sales[\u{E000}0]", "Sales[\u{E000}\u{E000}1]");
        let mut chart = crate::model::ChartModel::default();
        chart.series.push(crate::model::ChartSeries {
            categories_formula: Some(first.into()),
            values_formula: Some("Sales[a]".into()),
            ..Default::default()
        });
        let sheet = &mut s.wb.sheets[0];
        sheet.charts.push(chart);
        // Apostrophes that a name does not need say nothing, so this is three in a row.
        let escaped = "SUM(Sales[\u{E000}'\u{E000}'\u{E000}0])";
        let cell = Cell {
            formula: Some(escaped.into()),
            ..Cell::default()
        };
        sheet.set_cell(5, 5, cell);
        // A file can write the same character as a number.
        let shape = second.replace('\u{E000}', "&#xE000;");
        let xml = format!(r#"<d><sp textlink="{shape}"/><sp textlink="Sales[b]"/></d>"#);
        sheet.drawing_parts = Some(Arc::new(crate::model::DrawingParts {
            xml: xml.as_str().into(),
            ..Default::default()
        }));
        let inputs = [
            CellInput {
                row: 0,
                col: 0,
                raw: "b",
            },
            CellInput {
                row: 0,
                col: 1,
                raw: "a",
            },
        ];
        s.set_cell_inputs_on(0, &inputs, day()).unwrap();
        let sheet = &s.wb.sheets[0];
        let series = &sheet.charts[0].series[0];
        assert_eq!(series.categories_formula.as_deref(), Some(first));
        assert_eq!(series.values_formula.as_deref(), Some("Sales[b]"));
        let cell = sheet.get_cell(5, 5).unwrap();
        assert_eq!(cell.formula.as_deref(), Some(escaped));
        let drawing = sheet.drawing_parts.as_ref().unwrap();
        assert_eq!(&*drawing.xml, xml.replace("Sales[b]", "Sales[a]"));
    }

    #[test]
    fn what_a_file_said_about_a_table_counts_in_the_history() {
        let mut s = imported_table();
        s.start_over();
        // Each step has its own copy, and two of them fit.
        let part = crate::table::TableRawPart {
            xml: String::new(),
            part_path: None,
            rel_id: None,
            rel_target: None,
            rels_xml: None,
            related_parts: vec![("part".into(), vec![0; 6 * 1024 * 1024])],
            related_content_types: Vec::new(),
        };
        s.wb.sheets[0].tables[0].raw_part = Some(part);
        let texts = ["1".to_owned(), "2".to_owned()];
        for _ in 0..3 {
            s.set_cell_inputs_on(0, &column(&texts, 5), day()).unwrap();
            assert!(s.history_bytes + s.history_shared_bytes() <= MAX_HISTORY_BYTES);
        }
        assert_eq!(s.undo_stack.len(), 2);
        assert!(s.undo() && s.can_redo() && s.redo());
    }

    #[test]
    fn an_edit_that_waits_for_an_answer_outlives_what_changes_nothing() {
        let staged = || {
            let mut s = EditSession::new_blank(false);
            let cell = Cell {
                value: CellValue::text("x".repeat(MAX_HISTORY_BYTES + 1)),
                ..Cell::default()
            };
            s.wb.sheets[0].set_cell(0, 0, cell);
            let clip = crate::clipboard::Clip::from_text("new").unwrap();
            let area = MergedRange::clamped(0, 0, 0, 0);
            let result = s.paste(0, area, &clip, PasteMode::Values);
            assert!(matches!(result, Err(JadawelError::SecurityLimit(why)) if why == UNDO_WARNING));
            assert!(s.pending_range.is_some());
            s
        };
        let input = CellInput {
            row: 5,
            col: 5,
            raw: "1",
        };
        let no_day = CivilDate {
            year: 2026,
            month: 13,
            day: 1,
        };
        let mut s = staged();
        s.set_cell_inputs_on(0, &[], day()).unwrap();
        // Before anything changes, and when it was worked out.
        assert!(s.set_cell_inputs_on(0, &[input, input], day()).is_err());
        assert!(s.set_cell_inputs_on(0, &[input], no_day).is_err());
        assert!(s.confirm_range_edit(true).unwrap());
        let sheet = &s.wb.sheets[0];
        assert_eq!(sheet.get_cell(0, 0).unwrap().value, CellValue::text("new"));
        assert!(sheet.get_cell(5, 5).is_none());
        // It was made for a workbook without this.
        let mut s = staged();
        s.set_cell_inputs_on(0, &[input], day()).unwrap();
        assert!(!s.confirm_range_edit(true).unwrap());
        assert!(s.wb.sheets[0].get_cell(5, 5).is_some());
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
