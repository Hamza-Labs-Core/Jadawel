// SPDX-License-Identifier: MPL-2.0
//! Make slicers and timelines, choose their items or their days, and connect them with pivot
//! tables. Each edit is one step for all pivot tables together, and nothing changes when one of
//! their sheets does not allow it.
use super::{EditSession, SheetPermission};
use crate::model::{MergedRange, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use crate::slicer::{share_data, Slicer, SlicerTarget, MAX_SLICERS};
use crate::timeline::{Dates, TimelineLevel};
use crate::{JadawelError, Result};
use std::collections::BTreeSet;

/// Said when a slicer cannot be made or changed here.
pub const SLICER_MESSAGE: &str =
    "A slicer needs a PivotTable that can be changed, and one of its fields.";

/// Said when a field has something else than dates.
pub const TIMELINE_MESSAGE: &str = "A timeline needs a field with dates only.";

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
        self.add_card(index, (row, col), field, None)
    }

    /// The same with the days of a date field, by months.
    pub fn add_timeline(&mut self, index: usize, row: u32, col: u32, field: usize) -> Result<u32> {
        let dates = Dates {
            level: TimelineLevel::Months,
            range: None,
        };
        self.add_card(index, (row, col), field, Some(dates))
    }

    /// Whether every sheet lets people change its pivot tables.
    pub(super) fn check_pivot_sheets(&self, sheets: impl IntoIterator<Item = usize>) -> Result<()> {
        let sheets: BTreeSet<usize> = sheets.into_iter().collect();
        for sheet in sheets {
            self.check_permission(sheet, SheetPermission::PivotTables)?;
        }
        Ok(())
    }

    fn add_card(
        &mut self,
        index: usize,
        (row, col): (u32, u32),
        field: usize,
        dates: Option<Dates>,
    ) -> Result<u32> {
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
        let source = source.ok_or_else(bad)?;
        if dates.is_some() && !crate::timeline::has_dates(&self.wb, source, pivot.range, column) {
            return Err(JadawelError::MalformedContent(TIMELINE_MESSAGE.into()));
        }
        // A field has one card that says what its filter is.
        let mut own = pivot.slicers.iter().filter_map(|id| self.wb.slicer(*id));
        if own.any(|(_, own)| own.field == column && (dates.is_some() || own.dates.is_some())) {
            return Err(bad());
        }
        let caption = source.get_cell(pivot.range.start_row, column);
        let caption = caption.ok_or_else(bad)?.value.to_plain_string();
        // It stands beside the report, below those that are there.
        let above = 14 * self.wb.sheets[index].slicers.len() as u32;
        let anchor = (
            (pivot.output.start_row + above).min(MAX_EXCEL_ROWS - 14),
            (pivot.output.end_col + 2).min(MAX_EXCEL_COLS - 3),
        );
        let id = self.wb.free_slicer();
        let read = self.wb.read_slicers.iter().map(|(_, name)| name.clone());
        let mut taken: Vec<String> = read.collect();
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
            dates,
            marks: None,
        });
        if let Some(pivot) = sheet.summaries.get_mut(&key) {
            pivot.slicers.push(id);
            touch(pivot);
        }
        tracing::debug!(
            slicer_targets = 1,
            is_timeline = dates.is_some(),
            "made a slicer"
        );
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
        let (card, slicer) = self.wb.slicer(id).ok_or_else(bad)?;
        let field = slicer.field;
        let wanted: Option<Vec<Place>> = targets
            .iter()
            .map(|(sheet, (r, c))| self.pivot_place(*sheet, *r, *c))
            .collect();
        let wanted = wanted.filter(|all| !all.is_empty()).ok_or_else(bad)?;
        let old = self.wb.sliced_by(id);
        // Those that it leaves change too.
        let sheets = wanted.iter().chain(&old).map(|(at, _)| *at);
        self.check_pivot_sheets(sheets.chain([card]))?;
        let (at, key) = *old.first().ok_or_else(bad)?;
        let first = &self.wb.sheets[at].summaries[&key];
        let chosen = first.filters.get(field).cloned().unwrap_or_default();
        for (at, key) in &wanted {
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
        let targets = self.wb.sliced_by(id);
        let (_, slicer) = self.wb.slicer(id).ok_or_else(bad)?;
        // The items of a timeline are its dates, which nobody chooses one by one.
        if slicer.dates.is_some() && !items.is_empty() {
            return Err(bad());
        }
        self.choose(id, items, None)?;
        tracing::debug!(
            slicer_targets = targets.len(),
            items = items.len(),
            "chose items of a slicer"
        );
        Ok(())
    }

    /// Filter all connected pivot tables by these items. A timeline also gets the days that
    /// they are of.
    fn choose(&mut self, id: u32, items: &[String], dates: Option<Dates>) -> Result<()> {
        self.ensure_editable()?;
        let (card, slicer) = self.wb.slicer(id).ok_or_else(bad)?;
        let field = slicer.field;
        let dates = dates.or(slicer.dates.map(|own| Dates { range: None, ..own }));
        let targets = self.wb.sliced_by(id);
        if targets.is_empty() {
            return Err(bad());
        }
        self.check_pivot_sheets(targets.iter().map(|(at, _)| *at).chain([card]))?;
        let has_items = |(at, key): &Place| {
            let own = self.wb.sheets[*at].summaries[key].filters.get(field);
            own.map_or(&[][..], Vec::as_slice) == items
        };
        if slicer.dates == dates && targets.iter().all(has_items) {
            return Ok(());
        }
        self.as_one_step(|edit| {
            edit.push_undo_checkpoint();
            // Before the reports, which look at the days again.
            if let Some(own) = edit.card(id) {
                own.changed = true;
                own.dates = dates;
            }
            for place in &targets {
                edit.filter_pivot(*place, field, items)?;
            }
            Ok(())
        })
    }

    fn card(&mut self, id: u32) -> Option<&mut Slicer> {
        let mut all = self.wb.sheets.iter_mut().flat_map(|s| &mut s.slicers);
        all.find(|own| own.id == id)
    }

    /// Choose the days from the first of these periods to the last. They count the items of the
    /// card of the timeline from zero.
    pub fn choose_timeline(&mut self, id: u32, first: usize, last: usize) -> Result<()> {
        let (first, last) = (first.min(last), first.max(last));
        let (_, slicer) = self.wb.slicer(id).ok_or_else(bad)?;
        let mut dates = slicer.dates.ok_or_else(bad)?;
        let (at, key) = *self.wb.sliced_by(id).first().ok_or_else(bad)?;
        let pivot = &self.wb.sheets[at].summaries[&key];
        let source = self.wb.sheets.iter().find(|s| s.name == pivot.source);
        let source = source.ok_or_else(bad)?;
        let rows = pivot.range.start_row + 1..=pivot.range.end_row;
        let values = rows.filter_map(|r| source.get_cell(r, slicer.field));
        let values = values.map(|cell| &cell.value);
        let all = crate::timeline::periods(values, dates.level, self.wb.date_1904);
        let (Some(from), Some(to)) = (all.get(first), all.get(last)) else {
            return Err(bad());
        };
        let range = (*from, dates.level.last(*to));
        dates.range = Some(range);
        let items = crate::timeline::names_between(
            source,
            pivot.range,
            slicer.field,
            range,
            self.wb.date_1904,
        );
        self.choose(id, &items, Some(dates))?;
        tracing::debug!(
            periods = last - first + 1,
            items = items.len(),
            "chose the days of a timeline"
        );
        Ok(())
    }

    /// Show a timeline by years, quarters, months or days. The days that are chosen stay.
    pub fn set_timeline_level(&mut self, id: u32, level: TimelineLevel) -> Result<()> {
        self.ensure_editable()?;
        let (at, slicer) = self.wb.slicer(id).ok_or_else(bad)?;
        let dates = slicer.dates.ok_or_else(bad)?;
        self.check_pivot_sheets([at])?;
        if dates.level == level {
            return Ok(());
        }
        self.push_undo_checkpoint();
        if let Some(own) = self.card(id) {
            own.dates = Some(Dates { level, ..dates });
            own.changed = true;
        }
        Ok(())
    }

    /// Change a report that slicers filter. What it leaves out now is also what they choose and
    /// what their other reports leave out.
    pub(super) fn pivot_with_slicers(
        &mut self,
        index: usize,
        area: MergedRange,
        command: &str,
        rtl: bool,
    ) -> Result<usize> {
        let place = self.pivot_place(index, area.start_row, area.start_col);
        let old = place.and_then(|(at, key)| self.wb.sheets[at].summaries.get(&key));
        let old = old.filter(|own| command.starts_with("edit ") && !own.slicers.is_empty());
        let (Some(place), Some(old)) = (place, old) else {
            return self.pivot_with_mates(index, area, command, rtl);
        };
        let (ids, before) = (old.slicers.clone(), old.filters.clone());
        self.as_one_step(|edit| {
            let done = edit.pivot_with_mates(index, area, command, rtl)?;
            for id in ids {
                let Some((_, slicer)) = edit.wb.slicer(id) else {
                    continue;
                };
                let (field, mut dates) = (slicer.field, slicer.dates);
                let Some(own) = edit.wb.sheets[place.0].summaries.get(&place.1) else {
                    continue;
                };
                let items = own.filters.get(field).cloned().unwrap_or_default();
                if before.get(field).map_or(&[][..], Vec::as_slice) == items {
                    continue;
                }
                // Somebody chose other dates than those of the days that it has.
                if let Some(dates) = &mut dates {
                    let days = edit.wb.days_of(own, field);
                    if days.is_none_or(|days| days != items) {
                        dates.range = None;
                    }
                }
                edit.choose(id, &items, dates)?;
            }
            Ok(done)
        })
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
        if let Some(own) = self.card(id) {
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
        let targets = self.wb.sliced_by(id);
        self.check_pivot_sheets(targets.iter().map(|(at, _)| *at).chain([at]))?;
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
            if pivot.filters.get(field).is_some_and(Vec::is_empty) {
                pivot.filters.remove(field);
            }
        }
    }

    fn filter_pivot(&mut self, (sheet, key): Place, field: u32, items: &[String]) -> Result<()> {
        let pivot = self.wb.sheets[sheet].summaries.get(&key).ok_or_else(bad)?;
        let old = pivot.filters.get(field);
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
        self.pivot_with_mates(sheet, cell, &command, rtl)?;
        Ok(())
    }
}

/// The file has to be written again for this one.
fn touch(pivot: &mut crate::model::PivotSummary) {
    if let Some(origin) = &mut pivot.origin {
        origin.dirty = true;
    }
}
