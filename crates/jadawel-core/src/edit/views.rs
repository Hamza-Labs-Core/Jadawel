// SPDX-License-Identifier: MPL-2.0
//! Named views of the workbook: store how it looks now, go back to that, and delete it.
use super::*;
use crate::custom_view::{new_guid, CustomView, MAX_CUSTOM_VIEWS};

/// Shown when a view cannot have this name.
pub const VIEW_NAME_MESSAGE: &str = "Give the view a name of its own, with up to 100 characters.";
/// Shown when a view would have too many separate hidden rows or columns.
pub const VIEW_SIZE_MESSAGE: &str =
    "There are too many separate hidden rows or columns for a view.";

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
        let name = name.trim();
        let is_long = name.encode_utf16().count() > 100;
        if name.is_empty() || is_long || name.chars().any(char::is_control) {
            return Err(JadawelError::MalformedContent(VIEW_NAME_MESSAGE.into()));
        }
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
            return Err(JadawelError::MalformedContent("Invalid view".into()));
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
            return Err(JadawelError::MalformedContent("Invalid view".into()));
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
}
