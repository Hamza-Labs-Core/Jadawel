// SPDX-License-Identifier: MPL-2.0
//! What the edits of a session changed, for a host that shares the workbook.
//!
//! Nothing here runs until a host asks for it with [`EditSession::watch_commits`].
use super::*;

/// What a refused edit says while a host holds the edits.
pub const HELD_MESSAGE: &str = "This shared workbook cannot be edited right now.";

/// What changed since the host asked the last time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Commit {
    /// Nothing. This is also so after an edit that failed.
    None,
    /// Only what somebody can type in these cells: their sheet, row and column. Results of
    /// formulas that followed are left out.
    Cells(Vec<(usize, u32, u32)>),
    /// Something else too, such as rows, formats or a table. The cells alone do not tell it.
    Other,
}

#[derive(Clone)]
pub(super) struct Watch {
    /// The workbook that the host knows, and its revision.
    base: Arc<Workbook>,
    revision: u64,
    /// The lowest revision since then. Undo goes back to earlier ones.
    low: u64,
    /// The edits that were no typing in cells.
    others: Vec<u64>,
}

impl EditSession {
    /// Tell a host from here on what the edits change, with [`Self::take_commit`].
    pub fn watch_commits(&mut self) {
        self.watch = Some(Watch {
            base: self.snapshot(),
            revision: self.revision,
            low: self.revision,
            others: Vec::new(),
        });
    }

    /// The changes since [`Self::watch_commits`] or the last call. Undo and redo are changes
    /// like any other. Without a watch nobody can tell what changed.
    pub fn take_commit(&mut self) -> Commit {
        let Some(mut watch) = self.watch.take() else {
            return Commit::Other;
        };
        let commit = if watch.revision == self.revision {
            Commit::None
        } else {
            let low = watch.low.min(self.revision);
            let high = watch.revision.max(self.revision);
            let is_other = (watch.others.iter()).any(|&other| low < other && other <= high);
            match typed_cells(&watch.base, &self.wb).filter(|_| !is_other) {
                Some(cells) if cells.is_empty() => Commit::None,
                Some(cells) => Commit::Cells(cells),
                None => Commit::Other,
            }
        };
        watch.base = self.snapshot();
        watch.revision = self.revision;
        watch.low = self.revision;
        self.watch = Some(watch);
        commit
    }

    /// Refuse every edit, calculation, undo and redo until this is taken back.
    pub fn hold_edits(&mut self, hold: bool) {
        self.held = hold;
    }

    /// Continue with the workbook of another person. That is no edit of this session, and
    /// undo must not take it back, so the history ends here.
    pub fn adopt(&mut self, mut wb: Workbook) {
        let was_dirty = self.is_dirty();
        wb.limits = self.wb.limits.clone();
        wb.region = self.wb.region;
        wb.title = self.wb.title.clone();
        wb.references = (new_reference_state(), new_reference_state());
        self.recalc = RecalcReport {
            old_results: wb.old_results.clone(),
            ..Default::default()
        };
        self.wb = CurrentBook(Arc::new(wb));
        self.end_history();
        self.shown_rules = None;
        self.filter_rules = KnownRules::default();
        self.shown_entries = None;
        self.revision = self.alloc_revision();
        if !was_dirty {
            self.mark_saved();
        }
        if self.watch.is_some() {
            self.watch_commits();
        }
    }

    /// Nobody goes back behind the workbook as it is now, and nothing in it is unsaved. A host
    /// calls this before it shares the workbook: undo of an older edit would share what was
    /// there before.
    pub fn start_over(&mut self) {
        self.end_history();
        self.mark_saved();
        if self.watch.is_some() {
            self.watch_commits();
        }
    }

    fn end_history(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.history_bytes = 0;
        self.pending_range = None;
        self.indic_seed = None;
    }

    /// The number of the next state. `cells` if the edit only typed in cells, as far as its
    /// command can tell.
    pub(super) fn next_state(&mut self, cells: bool) -> u64 {
        let revision = self.next_revision;
        self.next_revision = self.next_revision.saturating_add(1);
        if let Some(watch) = &mut self.watch {
            watch.low = watch.low.min(self.revision);
            if !cells {
                watch.others.push(revision);
            }
        }
        revision
    }
}

/// The cells that results of a formula fill, without the one with the formula.
fn filled(sheet: &Sheet) -> Vec<MergedRange> {
    let claims = spill::claims(sheet).into_iter();
    claims.map(|(_, area)| area).collect()
}

/// The cell, unless it only shows a result of a formula in another one.
fn own<'a>(sheet: &'a Sheet, filled: &[MergedRange], (row, col): (u32, u32)) -> Option<&'a Cell> {
    let is_result = |area: &MergedRange| area.contains(row, col) && !area.is_anchor(row, col);
    let cell = sheet.cells.get(&(row, col))?;
    (!filled.iter().any(is_result)).then_some(cell)
}

fn same_rules(
    old: &Option<Arc<crate::keep::OwnRules>>,
    new: &Option<Arc<crate::keep::OwnRules>>,
) -> bool {
    match (old, new) {
        (None, None) => true,
        (Some(old), Some(new)) => Arc::ptr_eq(old, new),
        _ => false,
    }
}

/// Whether two states of a sheet only differ in cells, and in sizes and charts that follow
/// them.
fn same_around_cells(old: &Sheet, new: &Sheet) -> bool {
    old.name == new.name
        && old.right_to_left == new.right_to_left
        && old.moved == new.moved
        && old.merged_cells == new.merged_cells
        && old.tables == new.tables
        && old.opaque_tables.len() == new.opaque_tables.len()
        && old.comments == new.comments
        && old.threads == new.threads
        && old.controls == new.controls
        && old.auto_filter == new.auto_filter
        && old.filter_hidden_rows == new.filter_hidden_rows
        && old.images.len() == new.images.len()
        && old.charts.len() == new.charts.len()
        && old.sparklines.len() == new.sparklines.len()
        && same_rules(&old.rules, &new.rules)
        && same_rules(&old.entry_rules, &new.entry_rules)
}

/// The cells with another formula or typed value, or `None` if something else is different.
fn typed_cells(old: &Workbook, new: &Workbook) -> Option<Vec<(usize, u32, u32)>> {
    if old.sheets.len() != new.sheets.len()
        || old.references.0 != new.references.0
        || old.steps.len() != new.steps.len()
        || old.defined_names != new.defined_names
    {
        return None;
    }
    let mut cells = Vec::new();
    for (index, (old, new)) in old.sheets.iter().zip(&new.sheets).enumerate() {
        if !same_around_cells(old, new) {
            return None;
        }
        let gone = old.cells.apart(&new.cells).map(|(&at, _)| at);
        let added = (new.cells.apart(&old.cells))
            .map(|(&at, _)| at)
            .filter(|at| !old.cells.contains_key(at));
        let places: Vec<_> = gone.chain(added).collect();
        if places.is_empty() {
            continue;
        }
        let (old_filled, new_filled) = (filled(old), filled(new));
        for at in places {
            let before = own(old, &old_filled, at);
            let after = own(new, &new_filled, at);
            if before.is_none() && after.is_none() {
                continue;
            }
            // A result has the format and the link of its cell, also when it goes away.
            let (old_cell, new_cell) = (old.cells.get(&at), new.cells.get(&at));
            let style = |sheet: &Sheet, cell: Option<&Cell>| match cell {
                Some(cell) => cell.style_id,
                None => sheet.empty_style(at.0, at.1).unwrap_or(0),
            };
            let link = |cell: Option<&Cell>| cell.and_then(|cell| cell.hyperlink.clone());
            let picture = |cell: Option<&Cell>| cell.and_then(|cell| cell.picture.clone());
            let is_array = |cell: Option<&Cell>| cell.is_some_and(|c| c.fixed_array().is_some());
            if before == after {
                continue;
            }
            let formula = |cell: Option<&Cell>| cell.and_then(|cell| cell.formula.clone());
            if style(old, old_cell) != style(new, new_cell)
                || link(old_cell) != link(new_cell)
                || picture(before) != picture(after)
            {
                return None;
            }
            let is_blank = |cell: Option<&Cell>| {
                cell.is_none_or(|cell| cell.value.is_empty() && cell.formula.is_none())
            };
            if is_blank(before) && is_blank(after) {
                continue;
            }
            // The same formula with another result.
            if formula(before).is_some() && formula(before) == formula(after) {
                continue;
            }
            if is_array(before) || is_array(after) {
                return None;
            }
            cells.push((index, at.0, at.1));
        }
    }
    Some(cells)
}
