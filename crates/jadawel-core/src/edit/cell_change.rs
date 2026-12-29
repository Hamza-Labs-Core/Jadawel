// SPDX-License-Identifier: MPL-2.0
//! One undo step of a workbook that is too large to be kept whole: only the cells that
//! changed, and everything that is not a cell.
use super::*;

type Record = ((u32, u32), Option<Saved>);
type Changed = Vec<Record>;
type Input<'a> = (&'a CellValue, Option<&'a str>);

// Keep a blank destination or a plain value inline. Only a cell with
// additional state needs storage for a full Cell, in either direction.
#[derive(Debug, Clone)]
enum Saved {
    Plain(CellValue, usize),
    Full(Box<Cell>),
}

impl Saved {
    fn pack(cell: Cell) -> Self {
        if cell.formula.is_none()
            && cell.hyperlink.is_none()
            && cell.array_range.is_none()
            && cell.spill.is_none()
            && cell.picture.is_none()
            && !cell.worked_out.0
            && cell.inputs.0 == 0
        {
            Self::Plain(cell.value, cell.style_id)
        } else {
            Self::Full(Box::new(cell))
        }
    }

    fn unpack(self) -> Cell {
        match self {
            Self::Plain(value, style_id) => Cell {
                value,
                style_id,
                ..Cell::default()
            },
            Self::Full(cell) => *cell,
        }
    }

    fn input(&self) -> Input<'_> {
        match self {
            Self::Plain(value, _) => (value, None),
            Self::Full(cell) => (&cell.value, cell.formula.as_deref()),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct CellChange {
    /// The other state of the workbook, without its cells.
    pub(super) shell: Workbook,
    /// By sheet, the cells of the other state that are different.
    cells: Vec<Changed>,
}

/// The cells of `old` that `new` does not have like that, and `None` for the new ones.
fn changed(old: &Sheet, new: &Sheet) -> Changed {
    let gone = old
        .cells
        .iter()
        .filter(|(at, cell)| new.cells.get(*at) != Some(*cell));
    let mut out: Changed = gone
        .map(|(&at, cell)| (at, Some(Saved::pack(cell.clone()))))
        .collect();
    let added = new.cells.keys().filter(|at| !old.cells.contains_key(*at));
    out.extend(added.map(|&at| (at, None)));
    out
}

impl CellChange {
    /// Save only cells owned by a report. The caller has ruled out dependent formulas.
    pub(super) fn report(
        wb: &mut Workbook,
        index: usize,
        at: impl IntoIterator<Item = (u32, u32)>,
    ) -> Self {
        let mut cells = vec![Vec::new(); wb.sheets.len()];
        let sheet = &wb.sheets[index];
        cells[index] = at
            .into_iter()
            .map(|key| (key, sheet.cells.get(&key).cloned().map(Saved::pack)))
            .collect();
        let maps: Vec<_> = wb
            .sheets
            .iter_mut()
            .map(|s| std::mem::take(&mut s.cells))
            .collect();
        let shell = wb.clone();
        for (s, map) in wb.sheets.iter_mut().zip(maps) {
            s.cells = map;
        }
        Self { shell, cells }
    }

    /// What leads from `new` back to `old`. Both have the same sheets.
    pub(super) fn between(mut old: Workbook, new: &Workbook) -> Self {
        let sheets = old.sheets.iter().zip(&new.sheets);
        let cells = sheets.map(|(old, new)| changed(old, new)).collect();
        for sheet in &mut old.sheets {
            sheet.cells.clear();
        }
        Self { shell: old, cells }
    }

    /// Put the other state in place, and keep this one.
    pub(super) fn swap(&mut self, wb: &mut Workbook) {
        for (i, changed) in self.cells.iter_mut().enumerate() {
            let mut cells = std::mem::take(&mut wb.sheets[i].cells);
            for (at, cell) in changed {
                let other = match cell.take() {
                    Some(cell) => cells.insert(*at, cell.unpack()),
                    None => cells.remove(at),
                };
                *cell = other.map(Saved::pack);
            }
            self.shell.sheets[i].cells = cells;
        }
        std::mem::swap(wb, &mut self.shell);
    }

    pub(super) fn size(&self) -> usize {
        let retained = |cell: &Saved| {
            let (value, formula) = cell.input();
            let extra = match cell {
                Saved::Plain(..) => 0,
                Saved::Full(_) => std::mem::size_of::<Cell>(),
            };
            let value = match value {
                CellValue::Text(text) => text.len(),
                CellValue::RichText(runs) => runs.iter().map(|run| 64 + run.text.len()).sum(),
                _ => 0,
            };
            extra + value + formula.map_or(0, str::len)
        };
        let cells = self.cells.iter().flatten().map(|(_, cell)| {
            let own = std::mem::size_of::<Record>();
            own + cell.as_ref().map_or(0, retained)
        });
        approx_workbook_bytes(&self.shell).saturating_add(cells.sum())
    }
}

/// Returned as a security limit when the proposed change cannot be retained.
pub const UNDO_WARNING: &str = "This edit cannot be undone and will clear undo history.";

pub(super) struct Pending {
    change: CellChange,
    report: RecalcReport,
    revision: u64,
    next_revision: u64,
}

// Keep the original cells that a range operation or recalculation can write.
// Temporarily detach the maps so cloning the metadata never clones their contents.
fn capture(wb: &mut Workbook, targets: &[(usize, MergedRange)]) -> Workbook {
    let maps: Vec<_> = wb
        .sheets
        .iter_mut()
        .map(|s| std::mem::take(&mut s.cells))
        .collect();
    let mut old = wb.clone();
    for (i, cells) in maps.into_iter().enumerate() {
        let page = &mut wb.sheets[i];
        page.cells = cells;
        let saved = &mut old.sheets[i];
        for area in page
            .cells
            .values()
            .filter_map(|cell| cell.array_range)
            .filter(|area| area.start_row <= area.end_row && area.start_col <= area.end_col)
        {
            for (&at, cell) in page
                .cells
                .range((area.start_row, area.start_col)..=(area.end_row, area.end_col))
            {
                if area.contains(at.0, at.1) {
                    saved.cells.insert(at, cell.clone());
                }
            }
        }
        let targeted = targets.iter().any(|(sheet, _)| *sheet == i);
        for (&at, cell) in &page.cells {
            if cell.formula.is_some()
                || cell.hyperlink.is_some()
                || cell.spill.is_some()
                || targets
                    .iter()
                    .any(|(sheet, area)| *sheet == i && area.contains(at.0, at.1))
                || (targeted
                    && page.tables.iter().any(|t| {
                        t.range.start_row <= at.0
                            && t.range.start_col <= at.1
                            && at.1 <= t.range.end_col
                    }))
                || cell.value.is_empty()
            {
                saved.cells.insert(at, cell.clone());
            }
        }
    }
    old
}

impl CellChange {
    // Untouched cells are absent from the sparse snapshot. Only a previously
    // absent key needs a tombstone, including results of a newly spilled array.
    fn finish(mut shell: Workbook, wb: &Workbook, keys: Vec<Vec<(u32, u32)>>) -> Self {
        let mut cells = Vec::new();
        for ((old, new), keys) in shell.sheets.iter_mut().zip(&wb.sheets).zip(keys) {
            let mut edits: Changed = std::mem::take(&mut old.cells)
                .into_iter()
                .filter(|(at, cell)| new.cells.get(at) != Some(cell))
                .map(|(at, cell)| (at, Some(Saved::pack(cell))))
                .collect();
            let mut previous = keys.into_iter().peekable();
            for &at in new.cells.keys() {
                while previous.peek().is_some_and(|key| *key < at) {
                    previous.next();
                }
                if previous.peek() != Some(&at) {
                    edits.push((at, None));
                }
            }
            edits.shrink_to_fit();
            cells.push(edits);
        }
        Self { shell, cells }
    }

    pub(super) fn originals(
        &self,
        sheet: usize,
    ) -> impl Iterator<Item = ((u32, u32), Option<Input<'_>>)> {
        self.cells
            .get(sheet)
            .into_iter()
            .flatten()
            .map(|(at, cell)| (*at, cell.as_ref().map(Saved::input)))
    }
}

impl EditSession {
    /// Accept the exact staged range edit, or discard it. A later edit invalidates it.
    pub fn confirm_range_edit(&mut self, accept: bool) -> bool {
        let Some(mut pending) = self.pending_range.take() else {
            return false;
        };
        if !accept
            || pending.revision != self.revision
            || pending.next_revision != self.next_revision
        {
            return false;
        }
        pending.change.swap(&mut self.wb);
        self.recalc = pending.report;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.history_bytes = 0;
        self.revision = self.alloc_revision();
        true
    }

    /// A floating picture never changes cells or formula results. Use the same reversible
    /// shell as a range edit, even on a sheet whose cells exceed the history budget.
    pub(crate) fn change_pictures(
        &mut self,
        index: usize,
        apply: impl FnOnce(&mut Sheet),
    ) -> Result<()> {
        let maps: Vec<_> = self
            .wb
            .sheets
            .iter_mut()
            .map(|s| std::mem::take(&mut s.cells))
            .collect();
        let mut change = CellChange {
            shell: self.wb.clone(),
            cells: vec![Vec::new(); maps.len()],
        };
        apply(&mut self.wb.sheets[index]);
        // Check both directions, including the media that only redo would retain.
        let approx_bytes = change.size();
        let before = self
            .retained_parts(std::iter::once(&change.shell))
            .saturating_add(approx_bytes);
        std::mem::swap(&mut *self.wb, &mut change.shell);
        let after = self
            .retained_parts(std::iter::once(&change.shell))
            .saturating_add(change.size());
        let fits = before.max(after) <= MAX_HISTORY_BYTES;
        if fits {
            std::mem::swap(&mut *self.wb, &mut change.shell);
        }
        for (sheet, map) in self.wb.sheets.iter_mut().zip(maps) {
            sheet.cells = map;
        }
        if !fits {
            return Err(drawings_too_large());
        }
        for ev in self.redo_stack.drain(..) {
            self.history_bytes = self.history_bytes.saturating_sub(ev.approx_bytes);
        }
        self.history_bytes += approx_bytes;
        self.undo_stack.push_back(UndoEntry {
            state: UndoState::Cells(Box::new(change)),
            recalc: self.recalc.clone(),
            revision: self.revision,
            approx_bytes,
        });
        self.revision = self.alloc_revision();
        self.trim_history();
        Ok(())
    }

    pub(super) fn edit_cells(
        &mut self,
        targets: &[(usize, MergedRange)],
        proj: ArrayBudgetProjection,
        mutate: impl FnOnce(&mut Workbook),
    ) -> Result<RecalcReport> {
        self.pending_range = None;
        if approx_workbook_bytes(&self.wb) > MAX_HISTORY_BYTES {
            preflight_projected_array_budget(
                &self.wb,
                &self.eval_limits,
                self.clock.as_ref(),
                proj,
            )?;
        }
        let keys = self
            .wb
            .sheets
            .iter()
            .map(|sheet| sheet.cells.keys().copied().collect())
            .collect();
        let old = capture(&mut self.wb, targets);
        self.note_inputs();
        let totals = totals::Totals::of(&self.wb);
        if !self.deferred() {
            spill::retract(&mut self.wb);
        }
        mutate(&mut self.wb);
        totals.follow(&mut self.wb);
        let result = if self.drawings_fit() {
            self.recalculate()
        } else {
            Err(drawings_too_large())
        };
        let mut change = CellChange::finish(old, &self.wb, keys);
        let report = match result {
            Ok(report) if self.total_cells() <= MAX_EDIT_WORKBOOK_CELLS => report,
            Ok(_) => {
                change.swap(&mut self.wb);
                return Err(JadawelError::SecurityLimit(
                    "recalculation exceeded session cell budget".into(),
                ));
            }
            Err(error) => {
                change.swap(&mut self.wb);
                return Err(error);
            }
        };
        let approx_bytes = change.size();
        if !self.trial
            && approx_bytes.saturating_add(self.retained_parts(std::iter::once(&change.shell)))
                > MAX_HISTORY_BYTES
        {
            change.swap(&mut self.wb);
            self.pending_range = Some(Box::new(Pending {
                change,
                report,
                revision: self.revision,
                next_revision: self.next_revision,
            }));
            return Err(JadawelError::SecurityLimit(UNDO_WARNING.into()));
        }
        for ev in self.redo_stack.drain(..) {
            self.history_bytes = self.history_bytes.saturating_sub(ev.approx_bytes);
        }
        self.history_bytes += approx_bytes;
        self.undo_stack.push_back(UndoEntry {
            state: UndoState::Cells(Box::new(change)),
            recalc: self.recalc.clone(),
            revision: self.revision,
            approx_bytes,
        });
        if !self.trial {
            self.trim_history();
        }
        self.recalc = report.clone();
        self.revision = self.alloc_revision();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::Clip;

    #[test]
    fn paste_one_byte_on_either_side_of_the_limit() {
        let clip = Clip::from_text("new").unwrap();
        let at = MergedRange::clamped(0, 0, 0, 0);
        for bytes in [MAX_HISTORY_BYTES - 1, MAX_HISTORY_BYTES + 1] {
            let mut s = EditSession::new_blank(false);
            s.set_cell_input(0, 1, 0, "previous").unwrap();
            let mut shell = s.wb.clone();
            shell.sheets[0].cells.clear();
            let overhead = approx_workbook_bytes(&shell) + std::mem::size_of::<Record>();
            s.wb.sheets[0].set_cell(
                0,
                0,
                Cell {
                    value: CellValue::text("x".repeat(bytes - overhead)),
                    ..Cell::default()
                },
            );
            let revision = s.revision();
            let result = s.paste(0, at, &clip, PasteMode::Values);
            if bytes < MAX_HISTORY_BYTES {
                result.unwrap();
                assert_eq!(s.history_bytes, bytes);
                assert!(s.undo());
            } else {
                assert!(
                    matches!(result,Err(JadawelError::SecurityLimit(message)) if message==UNDO_WARNING)
                );
                assert!(s.can_undo());
                assert!(!s.confirm_range_edit(false));
                assert!(!s.confirm_range_edit(true));
            }
            assert_eq!(s.revision(), revision);
            assert_eq!(
                s.wb.sheets[0].cells[&(0, 0)].value.to_plain_string().len(),
                bytes - overhead
            );
            if bytes > MAX_HISTORY_BYTES {
                assert!(s.paste(0, at, &clip, PasteMode::Values).is_err());
                assert!(s.confirm_range_edit(true));
                assert!(!s.can_undo() && !s.can_redo());
                assert_eq!(s.wb.sheets[0].cells[&(0, 0)].value, CellValue::text("new"));
            }
        }
    }

    #[test]
    fn a_hundred_thousand_pasted_cells_can_be_undone_and_redone() {
        let mut s = EditSession::new_blank(false);
        s.wb.sheets[0].set_cell(
            0,
            1,
            Cell {
                value: CellValue::text("x".repeat(MAX_HISTORY_BYTES)),
                ..Cell::default()
            },
        );
        let clip = Clip::from_text("3").unwrap();
        s.paste(
            0,
            MergedRange::clamped(0, 0, 99_999, 0),
            &clip,
            PasteMode::Values,
        )
        .unwrap();
        assert_eq!(s.wb.sheets[0].cells.len(), 100_001);
        assert!(s.undo());
        assert_eq!(s.wb.sheets[0].cells.len(), 1);
        assert!(s.redo());
        assert_eq!(s.wb.sheets[0].cells.len(), 100_001);
    }
}
