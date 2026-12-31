// SPDX-License-Identifier: MPL-2.0
//! Make slicers, choose their items and connect them with pivot tables. Each edit is one step
//! for all pivot tables together.
use super::{EditSession, SheetPermission};
use crate::model::{MergedRange, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use crate::slicer::{share_data, Slicer, SlicerTarget, MAX_SLICERS};
use crate::{JadawelError, Result};

/// Said when a slicer cannot be made or changed here.
pub const SLICER_MESSAGE: &str =
    "A slicer needs a PivotTable that can be changed, and one of its fields.";

fn bad() -> JadawelError {
    JadawelError::MalformedContent(SLICER_MESSAGE.into())
}

/// Where a pivot table is: its sheet and the cell that it is known by.
type Place = (usize, (u32, u32));

impl EditSession {
    /// The place of the pivot table at a cell.
    pub(super) fn pivot_place(&self, index: usize, row: u32, col: u32) -> Option<Place> {
        let sheet = self.workbook().sheets.get(index)?;
        let mut all = sheet.summaries.iter();
        let found = all.find(|(key, pivot)| **key == (row, col) || pivot.output.contains(row, col));
        Some((index, *found?.0))
    }

    /// Put a slicer for a field of the pivot table at a cell on its sheet. `field` counts the
    /// columns of the source from zero.
    pub fn add_slicer(&mut self, index: usize, row: u32, col: u32, field: usize) -> Result<u32> {
        self.ensure_editable()?;
        self.check_permission(index, SheetPermission::PivotTables)?;
        let (_, key) = self.pivot_place(index, row, col).ok_or_else(bad)?;
        self.pivot_layout(index, row, col).ok_or_else(bad)?;
        let count: usize = self.wb.sheets.iter().map(|sheet| sheet.slicers.len()).sum();
        let pivot = &self.wb.sheets[index].summaries[&key];
        let column = u32::try_from(field).ok();
        let column = column.and_then(|field| pivot.range.start_col.checked_add(field));
        let column = column.filter(|c| *c <= pivot.range.end_col);
        let column = column.filter(|_| count < MAX_SLICERS).ok_or_else(bad)?;
        let source = self.wb.sheets.iter().find(|s| s.name == pivot.source);
        let caption = source.and_then(|s| s.get_cell(pivot.range.start_row, column));
        let caption = caption.ok_or_else(bad)?.value.to_plain_string();
        // It stands beside the report, below those that are there.
        let above = 14 * self.wb.sheets[index].slicers.len() as u32;
        let anchor = (
            (pivot.output.start_row + above).min(MAX_EXCEL_ROWS - 14),
            (pivot.output.end_col + 2).min(MAX_EXCEL_COLS - 3),
        );
        let id = self.wb.free_slicer();
        let mut taken: Vec<String> = self.wb.read_slicers.clone();
        let all = self.wb.sheets.iter().flat_map(|sheet| &sheet.slicers);
        taken.extend(all.map(|own| own.name.clone()));
        let mut name = caption.clone();
        let mut next = 1;
        while taken.iter().any(|own| own.eq_ignore_ascii_case(&name)) {
            name = format!("{caption} {next}");
            next += 1;
        }
        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[index];
        sheet.slicers.push(Slicer {
            id,
            name,
            caption,
            field: column,
            anchor,
            cache: None,
            changed: true,
        });
        if let Some(pivot) = sheet.summaries.get_mut(&key) {
            pivot.slicers.push(id);
            touch(pivot);
        }
        tracing::debug!(slicer_targets = 1, "made a slicer");
        Ok(id)
    }

    /// The pivot tables that this slicer filters or could filter.
    pub fn slicer_targets(&self, id: u32) -> Vec<SlicerTarget> {
        let wb = self.workbook();
        let connected = wb.sliced_by(id);
        let first = connected.first();
        let first = first.and_then(|(at, key)| wb.sheets[*at].summaries.get(key));
        let Some(first) = first else {
            return Vec::new();
        };
        let mut targets = Vec::new();
        for (sheet, own) in wb.sheets.iter().enumerate() {
            for (key, pivot) in &own.summaries {
                let cell = (pivot.output.start_row, pivot.output.start_col);
                let can_change = self.pivot_layout(sheet, cell.0, cell.1).is_some();
                if !can_change || !share_data(first, pivot) {
                    continue;
                }
                targets.push(SlicerTarget {
                    sheet,
                    cell,
                    name: format!(
                        "{}!{}",
                        own.name,
                        crate::model::format_cell_ref(cell.0, cell.1)
                    ),
                    connected: connected.contains(&(sheet, *key)),
                });
            }
        }
        targets
    }

    /// Connect the slicer with these pivot tables and no others. New ones get its choice.
    pub fn connect_slicer(&mut self, id: u32, targets: &[(usize, (u32, u32))]) -> Result<()> {
        self.ensure_editable()?;
        let field = self.wb.slicer(id).ok_or_else(bad)?.1.field;
        let wanted: Option<Vec<Place>> = targets
            .iter()
            .map(|(sheet, (r, c))| self.pivot_place(*sheet, *r, *c))
            .collect();
        let wanted = wanted.filter(|all| !all.is_empty()).ok_or_else(bad)?;
        let old = self.wb.sliced_by(id);
        let (at, key) = *old.first().ok_or_else(bad)?;
        let first = &self.wb.sheets[at].summaries[&key];
        let chosen = first.filters.get(&field).cloned().unwrap_or_default();
        for (at, key) in &wanted {
            self.check_permission(*at, SheetPermission::PivotTables)?;
            if !share_data(first, &self.wb.sheets[*at].summaries[key]) {
                return Err(bad());
            }
        }
        let count = wanted.len();
        self.as_one_step(|edit| {
            edit.push_undo_checkpoint();
            for (at, sheet) in edit.wb.sheets.iter_mut().enumerate() {
                if let Some(own) = sheet.slicers.iter_mut().find(|own| own.id == id) {
                    own.changed = true;
                }
                for (key, pivot) in &mut sheet.summaries {
                    let was = pivot.slicers.contains(&id);
                    let is = wanted.contains(&(at, *key));
                    if was != is {
                        pivot.slicers.retain(|own| *own != id);
                        if is {
                            pivot.slicers.push(id);
                        }
                        touch(pivot);
                    }
                }
            }
            for place in &wanted {
                if !old.contains(place) {
                    edit.filter_pivot(*place, field, &chosen)?;
                }
            }
            for place in &old {
                if !wanted.contains(place) {
                    edit.forget_empty_filter(*place, field);
                }
            }
            Ok(())
        })?;
        tracing::debug!(slicer_targets = count, "connected a slicer");
        Ok(())
    }

    /// Choose an item. Without `keeps_others` it is the only one, or all are chosen again if it
    /// already was. With it the item is added to the others or taken away from them.
    pub fn toggle_slicer_item(&mut self, id: u32, item: &str, keeps_others: bool) -> Result<()> {
        let cards = self.workbook().slicer_cards();
        let card = cards.iter().find(|card| card.id == id).ok_or_else(bad)?;
        let own = card.items.iter().find(|own| own.name == item);
        let own = own.ok_or_else(bad)?;
        let chosen = card.items.iter().filter(|own| own.selected);
        let chosen: Vec<String> = chosen.map(|own| own.name.clone()).collect();
        let is_only = card.is_filtered && chosen.len() == 1 && own.selected;
        let mut new = match (keeps_others, own.selected) {
            _ if is_only => Vec::new(),
            (false, _) => vec![item.to_owned()],
            (true, true) => chosen.into_iter().filter(|name| name != item).collect(),
            (true, false) => {
                let mut all = chosen;
                all.push(item.to_owned());
                all
            }
        };
        if new.len() == card.items.len() {
            new.clear();
        }
        self.choose_slicer_items(id, &new)
    }

    /// Choose all items again.
    pub fn clear_slicer(&mut self, id: u32) -> Result<()> {
        self.choose_slicer_items(id, &[])
    }

    /// Filter all connected pivot tables. No items at all are all of them.
    pub fn choose_slicer_items(&mut self, id: u32, items: &[String]) -> Result<()> {
        self.ensure_editable()?;
        let field = self.wb.slicer(id).ok_or_else(bad)?.1.field;
        let targets = self.wb.sliced_by(id);
        if targets.is_empty() {
            return Err(bad());
        }
        self.as_one_step(|edit| {
            for place in &targets {
                edit.filter_pivot(*place, field, items)?;
            }
            let mut slicers = edit.wb.sheets.iter_mut().flat_map(|s| &mut s.slicers);
            if let Some(own) = slicers.find(|own| own.id == id) {
                own.changed = true;
            }
            Ok(())
        })?;
        tracing::debug!(
            slicer_targets = targets.len(),
            items = items.len(),
            "chose items of a slicer"
        );
        Ok(())
    }

    /// Give the slicer another title.
    pub fn set_slicer_caption(&mut self, id: u32, caption: &str) -> Result<()> {
        self.ensure_editable()?;
        let caption = caption.trim();
        let (at, _) = self.wb.slicer(id).ok_or_else(bad)?;
        if caption.is_empty() || caption.chars().count() > 255 {
            return Err(bad());
        }
        self.check_permission(at, SheetPermission::PivotTables)?;
        self.push_undo_checkpoint();
        let mut own = self.wb.sheets[at].slicers.iter_mut();
        if let Some(own) = own.find(|own| own.id == id) {
            own.caption = caption.to_owned();
            own.changed = true;
        }
        Ok(())
    }

    /// Remove the card. The pivot tables keep what is chosen as their own filter.
    pub fn delete_slicer(&mut self, id: u32) -> Result<()> {
        self.ensure_editable()?;
        let (at, slicer) = self.wb.slicer(id).ok_or_else(bad)?;
        let field = slicer.field;
        self.check_permission(at, SheetPermission::PivotTables)?;
        let targets = self.wb.sliced_by(id);
        self.push_undo_checkpoint();
        self.wb.sheets[at].slicers.retain(|own| own.id != id);
        for place in &targets {
            let summaries = &mut self.wb.sheets[place.0].summaries;
            if let Some(pivot) = summaries.get_mut(&place.1) {
                pivot.slicers.retain(|own| *own != id);
                touch(pivot);
            }
            self.forget_empty_filter(*place, field);
        }
        tracing::debug!(slicer_targets = targets.len(), "removed a slicer");
        Ok(())
    }

    /// A field that nothing filters any more does not stay above the report.
    fn forget_empty_filter(&mut self, (sheet, key): Place, field: u32) {
        if let Some(pivot) = self.wb.sheets[sheet].summaries.get_mut(&key) {
            if pivot.filters.get(&field).is_some_and(Vec::is_empty) {
                pivot.filters.remove(&field);
            }
        }
    }

    fn filter_pivot(&mut self, (sheet, key): Place, field: u32, items: &[String]) -> Result<()> {
        let pivot = self.wb.sheets[sheet].summaries.get(&key).ok_or_else(bad)?;
        let old = pivot.filters.get(&field);
        if old.map_or(&[][..], Vec::as_slice) == items {
            return Ok(());
        }
        let mut new = pivot.clone();
        new.filters.insert(field, items.to_vec());
        let command = format!("edit {}", new.command());
        let rtl = pivot.is_arabic();
        let cell = pivot.output;
        let cell = MergedRange::clamped(
            cell.start_row,
            cell.start_col,
            cell.start_row,
            cell.start_col,
        );
        self.pivot_layout(sheet, cell.start_row, cell.start_col)
            .ok_or_else(bad)?;
        self.create_pivot(sheet, cell, &command, rtl)?;
        Ok(())
    }
}

/// The file has to be written again for this one.
fn touch(pivot: &mut crate::model::PivotSummary) {
    if let Some(origin) = &mut pivot.origin {
        origin.dirty = true;
    }
}
