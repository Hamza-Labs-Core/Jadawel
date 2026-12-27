// SPDX-License-Identifier: MPL-2.0
//! Rules that say what may be typed: add, change and remove them, look whether an edit keeps
//! to them, and pick a value from a list.
use super::copy_rules::Landing;
use super::rules::{first_cell, parts};
use super::*;
use crate::keep::Family;
use crate::rules::{refuse, AREAS_MESSAGE, CLEAR_MESSAGE, FORMULA_MESSAGE, RULE_GONE_MESSAGE};
use crate::validation::{
    copied, depends_on_place, moved, Copied, Draft, EntryInfo, EntryList, EntryRule, EntryTest,
    ListItem, Misfit, Misfits, Picked, SheetEntries, OTHER_ENTRY_MESSAGE,
};

/// So many cells that do not fit are found at once.
pub const MAX_MISFITS: usize = 5_000;

/// The rules of copied cells.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct CopiedEntries(Vec<Copied>);

impl CopiedEntries {
    pub(super) fn transpose(&mut self) {
        for rule in &mut self.0 {
            for part in &mut rule.parts {
                super::paste::transpose_range(part);
            }
        }
    }
    /// `place` gives the part of an area that is copied, where it is in the copy.
    pub fn placed(
        wb: &Workbook,
        sheet: usize,
        place: impl Fn(&MergedRange) -> Option<MergedRange>,
    ) -> Self {
        let xml = crate::keep::sheet_with(wb, sheet, Family::Entries);
        Self(xml.map_or_else(Vec::new, |xml| copied(&xml, place)))
    }
}

/// The new rules of a sheet.
pub(super) struct NewEntries {
    xml: Option<String>,
    /// Rules that could not go along.
    pub left: usize,
}

impl NewEntries {
    pub fn put(self, wb: &mut Workbook, sheet: usize) {
        if let Some(xml) = self.xml {
            crate::keep::set_of(wb, sheet, xml, Family::Entries);
        }
    }
}

/// Range operations allowed during validation. Only reversible edits are exposed.
pub struct EntryTrial<'a> {
    owner: &'a mut EditSession,
    session: Box<EditSession>,
}

impl Drop for EntryTrial<'_> {
    fn drop(&mut self) {
        while let Some(entry) = self.session.undo_stack.pop_back() {
            let UndoState::Cells(mut change) = entry.state else {
                unreachable!()
            };
            change.swap(&mut self.session.wb);
        }
        std::mem::swap(&mut self.owner.wb, &mut self.session.wb);
    }
}

impl EntryTrial<'_> {
    pub fn paste(
        &mut self,
        sheet: usize,
        area: MergedRange,
        clip: &crate::clipboard::Clip,
        mode: PasteMode,
    ) -> Result<PasteReport> {
        self.session.paste(sheet, area, clip, mode)
    }

    pub fn paste_special(
        &mut self,
        sheet: usize,
        area: MergedRange,
        clip: &crate::clipboard::Clip,
        options: PasteOptions,
    ) -> Result<PasteReport> {
        self.session.paste_special(sheet, area, clip, options)
    }

    pub fn fill_series(
        &mut self,
        sheet: usize,
        area: MergedRange,
        spec: &series::Series<'_>,
    ) -> Result<RecalcReport> {
        self.session.fill_series(sheet, area, spec)
    }

    pub fn fill_range(
        &mut self,
        sheet: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
        direction: FillDirection,
    ) -> Result<RecalcReport> {
        self.session.fill_range(sheet, r1, c1, r2, c2, direction)
    }

    pub fn set_cell_input(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        raw: &str,
    ) -> Result<RecalcReport> {
        self.session.set_cell_input(sheet, row, col, raw)
    }
}

impl EditSession {
    fn local_time(&self) -> Option<NaiveDateTime> {
        match (self.civil_date, self.eval_time) {
            (Some(date), _) => date.to_naive_datetime(),
            (None, Some(now)) => Some(now),
            (None, None) => self.clock.local_datetime().ok(),
        }
    }

    /// The rules of a sheet that say what may be typed.
    pub fn entry_rules(&mut self, sheet: usize) -> Option<Arc<SheetEntries>> {
        if let Some((revision, index, entries)) = &self.shown_entries {
            if (*revision, *index) == (self.revision, sheet) {
                return Some(Arc::clone(entries));
            }
        }
        let before = self.shown_entries.take().map(|(_, _, entries)| entries);
        let entries = SheetEntries::of(&self.wb, sheet, before)?;
        self.shown_entries = Some((self.revision, sheet, Arc::clone(&entries)));
        Some(entries)
    }

    /// The items of the list in a cell, if it has one.
    pub fn entry_list(&mut self, sheet: usize, row: u32, col: u32) -> Option<EntryList> {
        let now = self.local_time();
        self.entry_rules(sheet)?.list(&self.wb, (row, col), now)
    }

    /// The cells in these areas whose value does not fit.
    pub fn misfits(&mut self, sheet: usize, areas: &[MergedRange]) -> Misfits {
        let now = self.local_time();
        let entries = self
            .entry_rules(sheet)
            .filter(|entries| !entries.is_empty());
        entries.map_or_else(Misfits::default, |entries| {
            entries.misfits(&self.wb, areas, now, MAX_MISFITS, None)
        })
    }

    // Lend the maps to a session with private history. Drop restores the original
    // cells even on early return, without touching the owner's redo or caches.
    fn trial(&mut self) -> EntryTrial<'_> {
        let mut session = Box::new(Self::new_blank(false));
        session.trial = true;
        session.recalc = self.recalc.clone();
        session.eval_limits = self.eval_limits.clone();
        (session.eval_time, session.civil_date) = (self.eval_time, self.civil_date);
        session.clock = Arc::clone(&self.clock);
        session.measurer = self.measurer.clone();
        std::mem::swap(&mut self.wb, &mut session.wb);
        EntryTrial {
            owner: self,
            session,
        }
    }

    /// Check only newly entered values, leaving the workbook and history unchanged.
    pub fn try_entries(
        &mut self,
        sheet: usize,
        edit: impl FnOnce(&mut EntryTrial<'_>) -> Result<Vec<MergedRange>>,
    ) -> Result<Misfits> {
        let mut trial = self.trial();
        let areas = edit(&mut trial)?;
        let session = &mut trial.session;
        let now = session.local_time();
        let Some(entries) = session.entry_rules(sheet) else {
            return Ok(Misfits::default());
        };
        let mut originals = std::collections::HashMap::new();
        for entry in &session.undo_stack {
            if let UndoState::Cells(change) = &entry.state {
                for (at, cell) in change.originals(sheet) {
                    originals.entry(at).or_insert(cell);
                }
            }
        }
        Ok(
            entries.matching_entries(&session.wb, &areas, now, MAX_MISFITS, false, |at, cell| {
                originals.get(&at).is_some_and(|old| {
                    old.is_none_or(|input| input != (&cell.value, cell.formula.as_deref()))
                })
            }),
        )
    }

    /// Whether what somebody types in a cell fits its rule. Nothing changes yet.
    pub fn check_entry(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        raw: &str,
    ) -> Result<Option<Misfit>> {
        let has_rule = |edit: &mut Self| {
            let entries = edit.entry_rules(sheet);
            entries.is_some_and(|entries| entries.at((row, col)).is_some())
        };
        if raw.is_empty() || !has_rule(self) {
            return Ok(None);
        }
        let mut trial = self.trial();
        trial.set_cell_input(sheet, row, col, raw)?;
        let found = trial
            .session
            .misfits(sheet, &[MergedRange::clamped(row, col, row, col)]);
        Ok(found.cells.first().copied())
    }

    /// Put an item of a list in a cell, with the value that it has in the list.
    pub fn pick_entry(&mut self, sheet: usize, row: u32, col: u32, item: &ListItem) -> Result<()> {
        let Picked::Of(value, code) = &item.value else {
            // An inline list contains labels, even when one starts with an input prefix.
            // Keep ordinary numbers and dates on the usual typing path.
            if item.text.starts_with(['=', '\'']) {
                return self
                    .set_cell_input(sheet, row, col, &format!("'{}", item.text))
                    .map(drop);
            }
            return self.set_cell_input(sheet, row, col, &item.text).map(drop);
        };
        let raw = match value {
            CellValue::Text(_) | CellValue::RichText(_) => {
                let text = value.to_plain_string();
                match self.wb.text_needs_quote_prefix(&text) {
                    true => format!("'{text}"),
                    false => text,
                }
            }
            CellValue::Number(n) => {
                let plain = crate::write::number(*n);
                self.wb.region.signs().of_plain(plain)
            }
            value => value.to_plain_string(),
        };
        self.as_one_step(|edit| {
            edit.set_cell_input(sheet, row, col, &raw)?;
            let page = &edit.wb.sheets[sheet];
            let Some(cell) = page.get_cell(row, col) else {
                return Ok(());
            };
            let wanted = match value {
                CellValue::RichText(_) => CellValue::text(value.to_plain_string()),
                value => value.clone(),
            };
            let style = cell.style_id;
            let is_general = matches!(edit.wb.format_code_for(style), None | Some("General"));
            let code = code.as_deref().filter(|_| is_general);
            let is_text = edit.wb.format_code_for(style) == Some("@");
            if (cell.value == wanted || is_text) && code.is_none() {
                return Ok(());
            }
            edit.run_recalc_transaction(
                ArrayBudgetProjection::SetCell {
                    sheet,
                    row,
                    col,
                    removes_cell: false,
                    adds_cell: false,
                },
                |wb| {
                    let style = match code {
                        Some(code) => with_format(wb, style, code),
                        None => style,
                    };
                    let cell = Cell {
                        value: wanted,
                        style_id: style,
                        ..Cell::default()
                    };
                    wb.sheets[sheet].set_cell(row, col, cell);
                },
            )?;
            edit.widen_for_number(sheet, row, col);
            Ok(())
        })
    }

    fn entry_by_id(&mut self, sheet: usize, id: usize) -> Result<EntryInfo> {
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        let entries = self.entry_rules(sheet);
        let rule = entries.and_then(|entries| {
            let rule = entries.rules().find(|rule| rule.id == id);
            rule.cloned()
        });
        rule.ok_or_else(|| refuse(RULE_GONE_MESSAGE))
    }

    /// Give these cells a rule, instead of the one that they have. Its formulas are written
    /// for the first cell.
    pub fn add_entry_rule(
        &mut self,
        sheet: usize,
        areas: &[MergedRange],
        rule: &EntryRule,
    ) -> Result<()> {
        self.require_unprotected(sheet)?;
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        self.put_entry(sheet, None, areas, first_cell(areas), rule)
    }

    /// Change what a rule says, or its cells. The formulas are still written for the first
    /// cell that the rule had, and follow to the new one.
    pub fn change_entry_rule(
        &mut self,
        sheet: usize,
        id: usize,
        areas: &[MergedRange],
        rule: &EntryRule,
    ) -> Result<()> {
        self.require_unprotected(sheet)?;
        let old = self.entry_by_id(sheet, id)?;
        if old.rule.test == EntryTest::Other {
            return Err(refuse(OTHER_ENTRY_MESSAGE));
        }
        if old.rule == *rule && old.areas == areas {
            return Ok(());
        }
        let from = old.anchor.unwrap_or_else(|| first_cell(&old.areas));
        self.put_entry(sheet, Some(id), areas, from, rule)
    }

    fn put_entry(
        &mut self,
        sheet: usize,
        old: Option<usize>,
        areas: &[MergedRange],
        from: (u32, u32),
        rule: &EntryRule,
    ) -> Result<()> {
        if areas.is_empty() {
            return Err(refuse(AREAS_MESSAGE));
        }
        let mut new = Vec::new();
        for part in parts(areas.to_vec(), depends_on_place(rule)) {
            let rule = moved(rule, from, first_cell(&part));
            new.push((rule.ok_or_else(|| refuse(FORMULA_MESSAGE))?, part));
        }
        let mut draft = Draft(crate::keep::alone_of(&self.wb, sheet, Family::Entries));
        draft.put(&self.wb, sheet, old, &new)?;
        // Each cell has one rule, and it is the new one.
        draft.clear_others(areas)?;
        self.keep_entries(sheet, draft.0);
        Ok(())
    }

    /// Remove rules from all of their cells.
    pub fn remove_entry_rules(&mut self, sheet: usize, ids: &[usize]) -> Result<()> {
        self.require_unprotected(sheet)?;
        for id in ids {
            self.entry_by_id(sheet, *id)?;
        }
        if ids.is_empty() {
            return Ok(());
        }
        let mut draft = Draft(crate::keep::alone_of(&self.wb, sheet, Family::Entries));
        draft.remove(ids)?;
        self.keep_entries(sheet, draft.0);
        Ok(())
    }

    /// Take these cells out of all rules. Returns whether there were any.
    pub fn clear_entry_rules(&mut self, sheet: usize, areas: &[MergedRange]) -> Result<bool> {
        self.require_unprotected(sheet)?;
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        let old = crate::keep::alone_of(&self.wb, sheet, Family::Entries);
        let new = crate::keep::clear_of(&old, areas, &[], Family::Entries);
        let new = new.map_err(|()| refuse(CLEAR_MESSAGE))?;
        if new == old {
            return Ok(false);
        }
        self.keep_entries(sheet, new);
        Ok(true)
    }

    fn keep_entries(&mut self, sheet: usize, xml: String) {
        tracing::debug!("updated data validation rules");
        self.push_undo_checkpoint();
        crate::keep::set_of(&mut self.wb, sheet, xml, Family::Entries);
    }

    /// The rules of a sheet once a copy has landed on it. A copied cell brings its rule. One
    /// without a rule leaves the cell the rule that it has, so that a list is not lost
    /// because somebody pastes on it.
    pub(super) fn plan_entries(
        &self,
        sheet: usize,
        copied: &CopiedEntries,
        landing: &Landing,
    ) -> NewEntries {
        let none = |left| NewEntries { xml: None, left };
        if copied.0.is_empty() {
            return none(0);
        }
        let mut left = 0;
        let mut landed = Vec::new();
        for rule in &copied.0 {
            match landing.areas(&rule.parts) {
                Some(areas) if areas.is_empty() => continue,
                Some(areas) => landed.push((rule, areas)),
                None => left += 1,
            }
        }
        let old = crate::keep::alone_of(&self.wb, sheet, Family::Entries);
        loop {
            let all = landed.iter().flat_map(|(_, areas)| areas);
            let all: Vec<MergedRange> = all.copied().collect();
            let Ok(cleared) = crate::keep::clear_of(&old, &all, &[], Family::Entries) else {
                return none(copied.0.len());
            };
            let mut draft = Draft(cleared);
            let Ok(lost) = draft.land(&landed) else {
                return none(copied.0.len());
            };
            if lost.is_empty() {
                let xml = (draft.0 != old).then_some(draft.0);
                return NewEntries { xml, left };
            }
            // Where a rule cannot go, the cells keep the one that they have.
            let before = landed.len();
            landed.retain(|(rule, _)| !lost.contains(&rule.look));
            left += before - landed.len();
        }
    }

    /// Whether cells of a sheet have rules, or would get some from these copied cells.
    pub fn has_entries(&mut self, sheet: usize, areas: &[MergedRange]) -> bool {
        let entries = self.entry_rules(sheet);
        entries.is_some_and(|entries| entries.touches(areas))
    }
}
