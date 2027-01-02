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
            && !cell.worked_out.1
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

/// About how many bytes one cell of a change takes.
fn record_size(cell: Option<&Saved>) -> usize {
    let retained = |cell: &Saved| {
        let (value, formula) = cell.input();
        let extra = match cell {
            Saved::Plain(..) => 0,
            Saved::Full(cell) => {
                let link = cell.hyperlink.as_ref().map_or(0, |link| link.bytes());
                std::mem::size_of::<Cell>() + link
            }
        };
        let value = match value {
            CellValue::Text(text) => text.len(),
            CellValue::RichText(runs) => runs.iter().map(|run| 64 + run.text.len()).sum(),
            _ => 0,
        };
        extra + value + formula.map_or(0, str::len)
    };
    std::mem::size_of::<Record>() + cell.map_or(0, retained)
}

/// The cells of `old` that `new` does not have like that, and `None` for the new ones. This
/// only looks at the pages that the two do not share. There are none if they take more bytes
/// than are `left`.
fn changed(old: &Sheet, new: &Sheet, left: &mut usize) -> Option<Changed> {
    let gone = (old.cells.apart(&new.cells))
        .filter(|(at, cell)| new.cells.get(at) != Some(&**cell))
        .map(|(&at, cell)| (at, Some(cell)));
    let added = (new.cells.apart(&old.cells))
        .filter(|(at, _)| !old.cells.contains_key(at))
        .map(|(&at, _)| (at, None));
    let mut out = Changed::new();
    for (at, cell) in gone.chain(added) {
        let cell = cell.map(|cell| Saved::pack(cell.into_owned()));
        *left = left.checked_sub(record_size(cell.as_ref()))?;
        out.push((at, cell));
    }
    out.shrink_to_fit();
    Some(out)
}

/// A workbook without its cells.
fn shell_of(mut wb: Workbook) -> Workbook {
    for sheet in &mut wb.sheets {
        sheet.cells.clear();
    }
    wb
}

impl CellChange {
    /// Save only cells owned by a report. The caller has ruled out dependent formulas.
    pub(super) fn report(
        wb: &Workbook,
        index: usize,
        at: impl IntoIterator<Item = (u32, u32)>,
    ) -> Self {
        let mut cells = vec![Vec::new(); wb.sheets.len()];
        let sheet = &wb.sheets[index];
        cells[index] = at
            .into_iter()
            .map(|key| (key, sheet.cells.get(&key).cloned().map(Saved::pack)))
            .collect();
        Self {
            shell: shell_of(wb.clone()),
            cells,
        }
    }

    /// What leads from `new` back to `old`. Both have the same sheets.
    pub(super) fn between(old: Workbook, new: &Workbook) -> Self {
        Self::within(old, new, usize::MAX).expect("everything fits")
    }

    /// The same, unless its cells take more bytes than this.
    pub(super) fn within(old: Workbook, new: &Workbook, mut most: usize) -> Option<Self> {
        let sheets = old.sheets.iter().zip(&new.sheets);
        let cells = sheets.map(|(old, new)| changed(old, new, &mut most));
        Some(Self {
            cells: cells.collect::<Option<_>>()?,
            shell: shell_of(old),
        })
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
        // How large the workbook may become is no part of an edit.
        let limits = wb.limits.clone();
        std::mem::swap(wb, &mut self.shell);
        wb.limits = limits;
    }

    pub(super) fn size(&self) -> usize {
        let cells = self.cells.iter().flatten();
        let cells = cells.map(|(_, cell)| record_size(cell.as_ref()));
        approx_workbook_bytes(&self.shell).saturating_add(cells.sum())
    }
}

/// Returned as a security limit when the proposed change cannot be retained.
pub const UNDO_WARNING: &str = "This edit cannot be undone and will clear undo history.";

pub(super) struct Pending {
    change: CellChange,
    /// How many the workbook has after the edit.
    cells: usize,
    report: RecalcReport,
    revision: u64,
    next_revision: u64,
}

impl Pending {
    /// Whether nothing happened since the edit that waits.
    pub(super) fn is_current(&self, edit: &EditSession) -> bool {
        self.revision == edit.revision && self.next_revision == edit.next_revision
    }

    /// The same after edits that were all taken back.
    pub(super) fn follow(&mut self, edit: &EditSession) {
        self.next_revision = edit.next_revision;
    }
}

impl CellChange {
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
    /// Accept the exact staged range edit, or discard it. A later edit invalidates it. It is an
    /// error if the workbook may not have so many cells any more, and the edit is discarded.
    pub fn confirm_range_edit(&mut self, accept: bool) -> Result<bool> {
        let Some(mut pending) = self.pending_range.take() else {
            return Ok(false);
        };
        if !accept || !pending.is_current(self) {
            return Ok(false);
        }
        self.ensure_editable()?;
        if pending.cells > self.wb.max_cells() {
            tracing::debug!(
                cells = pending.cells,
                most = self.wb.max_cells(),
                "refused an edit that was made with other limits"
            );
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".into(),
            ));
        }
        pending.change.swap(&mut self.wb);
        self.recalc = pending.report;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.history_bytes = 0;
        self.revision = self.alloc_revision();
        self.wb.pack_cells();
        Ok(true)
    }

    /// A floating picture never changes cells or formula results. Use the same reversible
    /// shell as a range edit, even on a sheet whose cells exceed the history budget.
    pub(crate) fn change_pictures(
        &mut self,
        index: usize,
        apply: impl FnOnce(&mut Sheet),
    ) -> Result<()> {
        let mut change = CellChange {
            shell: shell_of(self.wb.clone()),
            cells: vec![Vec::new(); self.wb.sheets.len()],
        };
        apply(&mut self.wb.sheets[index]);
        // Check both directions, including the media that only redo would retain.
        let approx_bytes = change.size();
        let before = self
            .retained_parts(std::iter::once(&change.shell))
            .saturating_add(approx_bytes);
        change.swap(&mut self.wb);
        let after = self
            .retained_parts(std::iter::once(&change.shell))
            .saturating_add(change.size());
        let fits = before.max(after) <= MAX_HISTORY_BYTES;
        if !fits {
            return Err(drawings_too_large());
        }
        change.swap(&mut self.wb);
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
        self.note_inputs();
        // The copy shares all cells but those of the pages that this edit changes.
        let old = self.wb.clone();
        let totals = totals::Totals::of(&self.wb);
        if !self.deferred() {
            spill::retract(&mut self.wb);
        }
        mutate(&mut self.wb);
        totals.follow(&mut self.wb);
        let result = match paste::check_new_names(&old, &self.wb) {
            Ok(()) if self.drawings_fit() => self.recalculate(),
            Ok(()) => Err(drawings_too_large()),
            Err(error) => Err(error),
        };
        let report = match result {
            Ok(report) if self.total_cells() <= self.wb.max_cells() => report,
            Ok(_) => {
                *self.wb = old;
                return Err(JadawelError::SecurityLimit(
                    "recalculation exceeded session cell budget".into(),
                ));
            }
            Err(error) => {
                *self.wb = old;
                return Err(error);
            }
        };
        let mut change = CellChange::between(old, &self.wb);
        let approx_bytes = change.size();
        if !self.trial
            && approx_bytes.saturating_add(self.retained_parts(std::iter::once(&change.shell)))
                > MAX_HISTORY_BYTES
        {
            let cells = self.total_cells();
            change.swap(&mut self.wb);
            self.pending_range = Some(Box::new(Pending {
                change,
                cells,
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
        self.revision = self.next_state(true);
        self.wb.pack_cells();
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
                assert!(!s.confirm_range_edit(false).unwrap());
                assert!(!s.confirm_range_edit(true).unwrap());
            }
            assert_eq!(s.revision(), revision);
            assert_eq!(
                s.wb.sheets[0].cells[&(0, 0)].value.to_plain_string().len(),
                bytes - overhead
            );
            if bytes > MAX_HISTORY_BYTES {
                assert!(s.paste(0, at, &clip, PasteMode::Values).is_err());
                assert!(s.confirm_range_edit(true).unwrap());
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
