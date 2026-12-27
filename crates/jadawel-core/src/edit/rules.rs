// SPDX-License-Identifier: MPL-2.0
//! Add, change, order and remove the formatting rules of a sheet.
use super::*;
use crate::rules::{
    depends_on_place, moved, refuse, sheet_rules, Draft, RuleInfo, RuleSpec, RuleTest,
    AREAS_MESSAGE, CLEAR_MESSAGE, FORMULA_MESSAGE, LOOK_MESSAGE, OTHER_RULE_MESSAGE, PIVOT_MESSAGE,
    RULE_GONE_MESSAGE, TOO_MANY_MESSAGE,
};
use crate::table::DxfStyle;

/// The ranges of a rule as people type them: with commas, semicolons or spaces between them,
/// and a colon in a range. `$` makes no difference.
pub fn read_rule_areas(typed: &str) -> Option<Vec<MergedRange>> {
    let plain: String = (typed.trim().trim_start_matches('=').chars())
        .filter(|c| *c != '$')
        .map(|c| {
            if matches!(c, ',' | ';' | '،' | '؛') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut areas = Vec::new();
    for part in plain.split_whitespace() {
        let ends = |a: &str, b: &str, last: u32| -> Option<(u32, u32)> {
            let read = |text: &str| text.parse::<u32>().ok()?.checked_sub(1);
            let (a, b) = (read(a)?, read(b)?);
            (a.max(b) <= last).then(|| (a.min(b), a.max(b)))
        };
        let area = crate::model::parse_range_ref(part).or_else(|| {
            let (a, b) = part.split_once(':')?;
            if let Some((top, bottom)) = ends(a, b, MAX_EXCEL_ROWS - 1) {
                return Some(MergedRange::clamped(top, 0, bottom, MAX_EXCEL_COLS - 1));
            }
            // Whole columns.
            let col = |text: &str| crate::model::parse_cell_ref(&format!("{text}1"));
            let ((0, a), (0, b)) = (col(a)?, col(b)?) else {
                return None;
            };
            Some(MergedRange::clamped(
                0,
                a.min(b),
                MAX_EXCEL_ROWS - 1,
                a.max(b),
            ))
        })?;
        if area.end_row >= MAX_EXCEL_ROWS || area.end_col >= MAX_EXCEL_COLS {
            return None;
        }
        areas.push(area);
    }
    (!areas.is_empty() && areas.len() <= 1000).then_some(areas)
}

/// The ranges of a rule as they are shown.
pub fn rule_areas_text(areas: &[MergedRange]) -> String {
    let name = |area: &MergedRange| {
        let is_whole = |first: u32, last: u32, all: u32| first == 0 && last + 1 == all;
        if is_whole(area.start_row, area.end_row, MAX_EXCEL_ROWS) {
            let col = |col| {
                crate::write::cell_ref_a1(0, col)
                    .trim_end_matches('1')
                    .to_owned()
            };
            return format!("{}:{}", col(area.start_col), col(area.end_col));
        }
        if is_whole(area.start_col, area.end_col, MAX_EXCEL_COLS) {
            return format!("{}:{}", area.start_row + 1, area.end_row + 1);
        }
        crate::keep::write_areas(std::slice::from_ref(area))
    };
    areas.iter().map(name).collect::<Vec<_>>().join(", ")
}

/// The ranges in parts that have a first cell each, for which formulas can be written.
pub(super) fn parts(mut areas: Vec<MergedRange>, depends: bool) -> Vec<Vec<MergedRange>> {
    areas.sort_by_key(|area| (area.start_row, area.start_col));
    areas.dedup();
    if !depends || crate::keep::anchor(&areas).is_some() {
        return vec![areas];
    }
    areas.into_iter().map(|area| vec![area]).collect()
}

pub(super) fn first_cell(areas: &[MergedRange]) -> (u32, u32) {
    let first = areas.first();
    first.map_or((0, 0), |area| (area.start_row, area.start_col))
}

/// The number of a format in the workbook, which gets it if it does not have it yet.
pub(super) fn format_id(wb: &mut Workbook, format: &DxfStyle) -> Result<Option<usize>> {
    if format.is_empty() {
        return Ok(None);
    }
    let known = wb.dxf_styles.iter().position(|other| other == format);
    if known.is_some() {
        return Ok(known);
    }
    if wb.dxf_styles.len() >= crate::security::SecurityLimits::default().max_dxf_records {
        return Err(refuse(TOO_MANY_MESSAGE));
    }
    wb.dxf_styles.push(format.clone());
    // The two lists go together.
    wb.dxfs.resize(wb.dxf_styles.len(), CellStyle::default());
    Ok(Some(wb.dxf_styles.len() - 1))
}

impl EditSession {
    /// The formatting rules of a sheet, the first one first.
    pub fn format_rules(&self, sheet: usize) -> Vec<RuleInfo> {
        sheet_rules(&self.wb, sheet)
    }

    fn rule_by_id(&self, sheet: usize, id: usize) -> Result<RuleInfo> {
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        let mut rules = self.format_rules(sheet).into_iter();
        let rule = rules.find(|rule| rule.id == id);
        rule.ok_or_else(|| refuse(RULE_GONE_MESSAGE))
    }

    fn check_rule(&self, spec: &RuleSpec) -> Result<()> {
        if spec.test == RuleTest::Other {
            return Err(refuse(OTHER_RULE_MESSAGE));
        }
        if spec.test.has_format() && spec.format.is_empty() && !spec.stop {
            return Err(refuse(LOOK_MESSAGE));
        }
        Ok(())
    }

    /// Give these cells a rule. Its formulas are written for the first cell. It comes before
    /// the other rules of the sheet.
    ///
    /// A filter makes no difference: a rule for some rows only would leave out the others
    /// when they are shown again.
    pub fn add_format_rule(
        &mut self,
        sheet: usize,
        areas: &[MergedRange],
        spec: &RuleSpec,
    ) -> Result<()> {
        self.check_permission(sheet, crate::edit::SheetPermission::FormatCells)?;
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        self.check_rule(spec)?;
        if areas.is_empty() {
            return Err(refuse(AREAS_MESSAGE));
        }
        let draft = Draft(crate::keep::alone(&self.wb, sheet));
        self.put_rule(sheet, draft, areas, first_cell(areas), spec, 1)
    }

    /// Give a copy first priority, preserving the source formula anchor and format.
    pub fn duplicate_format_rule(&mut self, sheet: usize, id: usize) -> Result<()> {
        self.check_permission(sheet, crate::edit::SheetPermission::FormatCells)?;
        let rule = self.rule_by_id(sheet, id)?;
        if rule.is_pivot {
            return Err(refuse(PIVOT_MESSAGE));
        }
        self.check_rule(&rule.spec)?;
        if rule.areas.is_empty() {
            return Err(refuse(AREAS_MESSAGE));
        }
        let from = rule.anchor.unwrap_or_else(|| first_cell(&rule.areas));
        let draft = Draft(crate::keep::alone(&self.wb, sheet));
        self.put_rule(sheet, draft, &rule.areas, from, &rule.spec, 1)
    }

    /// Change what a rule says, or its cells. The formulas in `spec` are still written for
    /// the first cell that the rule had, and follow to the new one.
    pub fn change_format_rule(
        &mut self,
        sheet: usize,
        id: usize,
        areas: &[MergedRange],
        spec: &RuleSpec,
    ) -> Result<()> {
        self.check_permission(sheet, crate::edit::SheetPermission::FormatCells)?;
        let old = self.rule_by_id(sheet, id)?;
        if old.is_pivot {
            return Err(refuse(PIVOT_MESSAGE));
        }
        if old.spec.test == RuleTest::Other {
            return Err(refuse(OTHER_RULE_MESSAGE));
        }
        self.check_rule(spec)?;
        if areas.is_empty() {
            return Err(refuse(AREAS_MESSAGE));
        }
        if old.spec == *spec && old.areas == areas {
            return Ok(());
        }
        let mut draft = Draft(crate::keep::alone(&self.wb, sheet));
        draft.number()?;
        let priority = draft.remove(&[id])?;
        let from = old.anchor.unwrap_or_else(|| first_cell(&old.areas));
        self.put_rule(sheet, draft, areas, from, spec, priority)
    }

    /// Write a rule whose formulas are for the cell `from`.
    fn put_rule(
        &mut self,
        sheet: usize,
        mut draft: Draft,
        areas: &[MergedRange],
        from: (u32, u32),
        spec: &RuleSpec,
        priority: i64,
    ) -> Result<()> {
        // A rule that is refused leaves no format behind.
        let formats = self.wb.dxf_styles.len();
        let result = (|| -> Result<()> {
            let format = match spec.test.has_format() {
                true => format_id(&mut self.wb, &spec.format)?,
                false => None,
            };
            let parts = parts(areas.to_vec(), depends_on_place(&spec.test));
            for part in parts {
                let priority = draft.make_room(priority)?;
                let first = first_cell(&part);
                let test = moved(&spec.test, from, first).ok_or_else(|| refuse(FORMULA_MESSAGE))?;
                let spec = RuleSpec {
                    test,
                    ..spec.clone()
                };
                draft.add(&self.wb, &spec, &part, first, format, priority)?;
            }
            Ok(())
        })();
        let new_formats = self.wb.dxf_styles.split_off(formats);
        self.wb.dxfs.truncate(formats);
        result?;
        self.push_undo_checkpoint();
        self.wb.dxf_styles.extend(new_formats);
        let count = self.wb.dxf_styles.len();
        self.wb.dxfs.resize(count, CellStyle::default());
        crate::keep::set_rules(&mut self.wb, sheet, draft.0);
        Ok(())
    }

    /// Remove a rule from all of its cells.
    pub fn remove_format_rule(&mut self, sheet: usize, id: usize) -> Result<()> {
        self.check_permission(sheet, crate::edit::SheetPermission::FormatCells)?;
        if self.rule_by_id(sheet, id)?.is_pivot {
            return Err(refuse(PIVOT_MESSAGE));
        }
        let mut draft = Draft(crate::keep::alone(&self.wb, sheet));
        draft.remove(&[id])?;
        self.keep_rules(sheet, draft);
        Ok(())
    }

    /// Look at a rule before or after its neighbor. Returns whether it has one there.
    pub fn move_format_rule(&mut self, sheet: usize, id: usize, is_up: bool) -> Result<bool> {
        self.move_format_rule_in(sheet, id, is_up, None)
    }

    /// Swap priorities with the next visible rule. Hidden rules keep their slots.
    pub fn move_format_rule_in(
        &mut self,
        sheet: usize,
        id: usize,
        is_up: bool,
        selection: Option<&[MergedRange]>,
    ) -> Result<bool> {
        self.check_permission(sheet, crate::edit::SheetPermission::FormatCells)?;
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        let mut rules = self.format_rules(sheet);
        if let Some(areas) = selection {
            rules.retain(|rule| rule.intersects(areas));
        }
        let at = rules
            .iter()
            .position(|rule| rule.id == id)
            .ok_or_else(|| refuse(RULE_GONE_MESSAGE))?;
        let neighbor = if is_up {
            at.checked_sub(1)
        } else {
            Some(at + 1)
        };
        let Some(other) = neighbor.and_then(|i| rules.get(i)) else {
            return Ok(false);
        };
        let mut draft = Draft(crate::keep::alone(&self.wb, sheet));
        draft.swap_priorities(id, other.id)?;
        self.keep_rules(sheet, draft);
        Ok(true)
    }

    /// Take these cells out of all rules, except for those of pivot tables. Returns whether
    /// there were any.
    pub fn clear_format_rules(&mut self, sheet: usize, areas: &[MergedRange]) -> Result<bool> {
        self.check_permission(sheet, crate::edit::SheetPermission::FormatCells)?;
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        let old = crate::keep::alone(&self.wb, sheet);
        let new = crate::keep::clear_rules(&old, areas, &[]).map_err(|()| refuse(CLEAR_MESSAGE))?;
        if new == old {
            return Ok(false);
        }
        self.keep_rules(sheet, Draft(new));
        Ok(true)
    }

    /// Remove all rules of a sheet, except for those of pivot tables.
    pub fn clear_sheet_format_rules(&mut self, sheet: usize) -> Result<bool> {
        self.check_permission(sheet, crate::edit::SheetPermission::FormatCells)?;
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        let rules = self.format_rules(sheet).into_iter();
        let ids: Vec<usize> = rules.filter(|r| !r.is_pivot).map(|r| r.id).collect();
        if ids.is_empty() {
            return Ok(false);
        }
        let mut draft = Draft(crate::keep::alone(&self.wb, sheet));
        draft.remove(&ids)?;
        self.keep_rules(sheet, draft);
        Ok(true)
    }

    fn keep_rules(&mut self, sheet: usize, draft: Draft) {
        self.push_undo_checkpoint();
        crate::keep::set_rules(&mut self.wb, sheet, draft.0);
    }
}
