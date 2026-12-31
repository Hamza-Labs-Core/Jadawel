// SPDX-License-Identifier: MPL-2.0
//! Named views of the workbook: store how it looks now, go back to that, and delete it.
use super::*;
use crate::custom_view::{new_guid, CustomView, MAX_CUSTOM_VIEWS};
use crate::filter::{ColorRule, FilterRule};
use crate::named_view::{Look, NamedSheetView, SheetSort, MAX_SHEET_VIEWS};

/// Shown when a view cannot have this name.
pub const VIEW_NAME_MESSAGE: &str = "Give the view a name of its own, with up to 100 characters.";
/// Shown when a view would have too many separate hidden rows or columns.
pub const VIEW_SIZE_MESSAGE: &str =
    "There are too many separate hidden rows or columns for a view.";

/// Shown for a view from Excel that uses something Jadawel does not know.
pub const SHEET_VIEW_KEPT_MESSAGE: &str =
    "This view has settings that Jadawel keeps but cannot show.";
/// Shown when the rows of a view cannot be sorted or filtered any more.
pub const SHEET_VIEW_TABLE_MESSAGE: &str =
    "The filter of this view is on cells that belong to a table now.";

/// A name of a view as it is stored, if it can have it.
fn view_name(name: &str) -> Result<&str> {
    let name = name.trim();
    let is_long = name.encode_utf16().count() > 100;
    match name.is_empty() || is_long || name.chars().any(char::is_control) {
        true => Err(JadawelError::MalformedContent(VIEW_NAME_MESSAGE.into())),
        false => Ok(name),
    }
}

fn no_view() -> JadawelError {
    JadawelError::MalformedContent("Invalid view".into())
}

/// Where a view leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppliedView {
    pub sheet: usize,
    /// In percent.
    pub zoom: Option<u16>,
}

impl EditSession {
    /// Store how all sheets look now, under a name. A view that has the name already is
    /// replaced. `active` is the open sheet and `zoom` its size in percent.
    pub fn save_custom_view(
        &mut self,
        name: &str,
        active: usize,
        zoom: u16,
        print_settings: bool,
        hidden_lines: bool,
    ) -> Result<usize> {
        self.check_structure()?;
        self.ensure_editable()?;
        self.check_coords(active, 0, 0)?;
        let name = view_name(name)?;
        if hidden_lines && !self.wb.sheets.iter().all(Sheet::fits_a_view) {
            return Err(JadawelError::MalformedContent(VIEW_SIZE_MESSAGE.into()));
        }
        let lower = name.to_lowercase();
        let mut views = self.wb.custom_views.iter();
        let known = views.position(|view| view.name.to_lowercase() == lower);
        if known.is_none() && self.wb.custom_views.len() >= MAX_CUSTOM_VIEWS {
            return Err(JadawelError::SecurityLimit(
                "The workbook has too many views.".into(),
            ));
        }
        self.push_undo_checkpoint();
        let wb = &mut *self.wb;
        let index = known.unwrap_or(wb.custom_views.len());
        match wb.custom_views.get_mut(index) {
            Some(view) => {
                view.name = name.to_owned();
                view.include(print_settings, hidden_lines);
            }
            None => {
                let is_used = |guid: &str| wb.custom_views.iter().any(|view| view.guid == guid);
                let guid = new_guid(&["view", name], is_used);
                let view = CustomView::new(name, guid, print_settings, hidden_lines);
                wb.custom_views.push(view);
            }
        }
        let view = wb.custom_views[index].clone();
        // The other sheets open as large as the file says.
        for (at, sheet) in wb.sheets.iter_mut().enumerate() {
            let own = sheet.opening_view().0.unwrap_or(100);
            sheet.store_view(&view, if at == active { zoom } else { own }, at == active);
        }
        wb.views_changed = true;
        tracing::info!(
            custom_views = wb.custom_views.len(),
            replaced = known.is_some(),
            print_settings,
            hidden_lines,
            "stored a named view"
        );
        Ok(index)
    }

    /// Look as in a view. A sheet that is newer than the view stays as it is.
    pub fn apply_custom_view(&mut self, index: usize) -> Result<AppliedView> {
        self.ensure_editable()?;
        let Some(view) = self.wb.custom_views.get(index).cloned() else {
            return Err(no_view());
        };
        for sheet in 0..self.wb.sheets.len() {
            if !self.wb.sheets[sheet].views.states.contains_key(&view.guid) {
                continue;
            }
            for action in [
                SheetPermission::FormatRows,
                SheetPermission::FormatColumns,
                SheetPermission::AutoFilter,
            ] {
                if view.has_hidden_lines() {
                    self.check_permission(sheet, action)?;
                }
            }
        }
        let locked = self.check_structure().is_err();
        let mut zoom = None;
        let mut active = 0;
        let sheets = self.wb.sheets.len();
        let mut passes: Vec<_> = (0..sheets)
            .map(|_| self.filter_pass(Pass::ON_REQUEST))
            .collect();
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            let shown: Vec<_> = wb.sheets.iter().map(|s| s.visibility.clone()).collect();
            let mut zooms = Vec::new();
            for sheet in &mut wb.sheets {
                zooms.push(sheet.restore_view(&view));
            }
            if locked || !wb.sheets.iter().any(Sheet::is_visible) {
                for (sheet, before) in wb.sheets.iter_mut().zip(shown) {
                    sheet.visibility = before;
                }
            }
            if view.has_hidden_lines() {
                for (index, pass) in passes.drain(..).enumerate() {
                    if wb.sheets[index].views.states.contains_key(&view.guid) {
                        sort_filter::refresh_visibility(wb, index, pass);
                    }
                }
            }
            let mut sheets = wb.sheets.iter();
            let open = sheets.position(|s| s.is_visible() && s.views.open_in.contains(&view.guid));
            let first = || wb.sheets.iter().position(Sheet::is_visible);
            active = open.or_else(first).unwrap_or(0);
            zoom = zooms.get(active).copied().flatten();
        })?;
        tracing::info!(
            custom_views = self.wb.custom_views.len(),
            sheets = self.wb.sheets.len(),
            has_zoom = zoom.is_some(),
            "applied a named view"
        );
        Ok(AppliedView {
            sheet: active,
            zoom,
        })
    }

    /// Delete a view. The sheets stay as they are.
    pub fn delete_custom_view(&mut self, index: usize) -> Result<()> {
        self.check_structure()?;
        self.ensure_editable()?;
        if index >= self.wb.custom_views.len() {
            return Err(no_view());
        }
        self.push_undo_checkpoint();
        let view = self.wb.custom_views.remove(index);
        for sheet in &mut self.wb.sheets {
            sheet.forget_view(&view);
        }
        self.wb.views_changed = true;
        tracing::info!(
            custom_views = self.wb.custom_views.len(),
            "deleted a named view"
        );
        Ok(())
    }

    /// How the rows of a sheet are sorted now, if the workbook says it.
    pub fn sheet_sort(&self, sheet: usize) -> Option<SheetSort> {
        SheetSort::of(&self.wb, self.wb.sheets.get(sheet)?)
    }

    /// Store the order, the filter and the hidden lines of one sheet under a name. A view of
    /// the sheet that has the name already is replaced. Without `sort` it is the order that
    /// the sheet has now. Returns the place of the view.
    pub fn save_sheet_view(
        &mut self,
        sheet: usize,
        name: &str,
        sort: Option<SheetSort>,
    ) -> Result<usize> {
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        let name = view_name(name)?;
        if let Some(sort) = &sort {
            let range = sort.range;
            self.check_coords(sheet, range.end_row, range.end_col)?;
            let columns = range.start_col..=range.end_col;
            let mut levels = sort.levels.iter();
            if range.start_row > range.end_row
                || !(1..=64).contains(&sort.levels.len())
                || !levels.all(|level| columns.contains(&level.key))
            {
                return Err(JadawelError::MalformedContent("Invalid sort level.".into()));
            }
        }
        let own = &self.wb.sheets[sheet];
        if !own.fits_a_view() {
            return Err(JadawelError::MalformedContent(VIEW_SIZE_MESSAGE.into()));
        }
        let Some(look) = Look::of(&self.wb, own, sort) else {
            return Err(JadawelError::MalformedContent(
                super::sort_filter::FILTER_KEPT_MESSAGE.into(),
            ));
        };
        let lower = name.to_lowercase();
        let mut views = own.named_views.iter();
        let known = views.position(|view| view.name.to_lowercase() == lower);
        if known.is_none() && own.named_views.len() >= MAX_SHEET_VIEWS {
            return Err(JadawelError::SecurityLimit(
                "The sheet has too many views.".into(),
            ));
        }
        let is_used = |id: &str| {
            let mut all = self.wb.sheets.iter().flat_map(|sheet| &sheet.named_views);
            all.any(|view| view.id == id)
        };
        let id = new_guid(&["sheet view", &own.name, name], is_used);
        let (filtered, sorted) = (look.filter.is_some(), look.sort.is_some());
        self.push_undo_checkpoint();
        let own = &mut self.wb.sheets[sheet];
        own.named_views_changed = true;
        let index = known.unwrap_or(own.named_views.len());
        match own.named_views.get_mut(index) {
            Some(view) => {
                view.name = name.to_owned();
                view.set_look(look);
            }
            None => own.named_views.push(NamedSheetView::new(name, id, look)),
        }
        tracing::info!(
            sheet_views = own.named_views.len(),
            replaced = known.is_some(),
            filtered,
            sorted,
            "stored a view of a sheet"
        );
        Ok(index)
    }

    /// Sort, filter and hide as in a view of the sheet, as one step.
    pub fn apply_sheet_view(&mut self, sheet: usize, index: usize) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        let own = &self.wb.sheets[sheet];
        let view = own.named_views.get(index).ok_or_else(no_view)?;
        let Some(look) = view.look().cloned() else {
            return Err(JadawelError::MalformedContent(
                SHEET_VIEW_KEPT_MESSAGE.into(),
            ));
        };
        for action in [
            SheetPermission::FormatRows,
            SheetPermission::FormatColumns,
            SheetPermission::AutoFilter,
        ] {
            self.check_permission(sheet, action)?;
        }
        let mut areas = look.filter.iter().map(|filter| filter.range);
        if areas.any(|range| {
            let mut tables = own.tables.iter();
            tables.any(|table| ranges_intersect(table.range, range))
        }) {
            return Err(JadawelError::MalformedContent(
                SHEET_VIEW_TABLE_MESSAGE.into(),
            ));
        }
        let (filtered, sorted) = (look.filter.is_some(), look.sort.is_some());
        self.as_one_step(|edit| {
            edit.push_undo_checkpoint();
            let own = &mut edit.wb.sheets[sheet];
            // The hidden rows are those of the sorted sheet.
            own.show_lines();
            own.auto_filter = None;
            own.filter_parts.filter = None;
            if let Some(sort) = look
                .sort
                .filter(|sort| sort.range.start_row < sort.range.end_row)
            {
                let options = SortOptions {
                    case_sensitive: sort.case_sensitive,
                    ..SortOptions::default()
                };
                edit.custom_sort(sheet, sort.range, options, &sort.levels)?;
            }
            let own = &mut edit.wb.sheets[sheet];
            let spans = |list: Vec<(u32, u32)>| {
                let spans = list.into_iter();
                spans.map(|(first, last)| first..=last).collect()
            };
            own.hide_lines(spans(look.rows), spans(look.cols));
            let Some(mut filter) = look.filter else {
                edit.change_rows(sheet, 0, vec![], true, |_| {})?;
                return Ok(());
            };
            for (column, (color, font)) in look.colors {
                let format = ColorRule::format_for(color, font);
                let format = super::rules::format_id(&mut edit.wb, &format)?;
                let rule = format.map(|format| FilterRule::Color(ColorRule { format, font }));
                filter.columns.extend(rule.map(|rule| (column, rule)));
            }
            let mut rules = filter.columns.values();
            let moves = rules.any(|r| matches!(r, FilterRule::Top(_) | FilterRule::Moving(_)));
            edit.change_filter(sheet, filter, None)?;
            // The numbers and the day can be other ones now. Without numbers the old limits
            // stay.
            if moves && edit.reapply_filter(sheet).is_err() {
                tracing::debug!("kept the limits of the filter of a view");
            }
            Ok(())
        })?;
        tracing::info!(filtered, sorted, "applied a view of a sheet");
        Ok(())
    }

    /// Delete a view of a sheet. The sheet stays as it is.
    pub fn delete_sheet_view(&mut self, sheet: usize, index: usize) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        if index >= self.wb.sheets[sheet].named_views.len() {
            return Err(no_view());
        }
        self.push_undo_checkpoint();
        let own = &mut self.wb.sheets[sheet];
        own.named_views.remove(index);
        own.named_views_changed = true;
        tracing::info!(
            sheet_views = own.named_views.len(),
            "deleted a view of a sheet"
        );
        Ok(())
    }
}
