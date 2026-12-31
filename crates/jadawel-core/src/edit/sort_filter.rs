// SPDX-License-Identifier: MPL-2.0
use super::*;
mod custom;
use crate::arabic_order::ArabicOrder;
use crate::filter::{AutoFilter, ColorRule, FilterColors, FilterParts, FilterRule, Pass};
pub use custom::{SortLevel, SortOn, SortOptions};
use std::collections::BTreeSet;

/// Shown when the cells of a formatting rule would not stay together.
pub const SORT_RULES_MESSAGE: &str =
    "A formatting rule covers only some of these rows. Change its cells first.";

/// Shown for the largest numbers or the average of a column without numbers.
pub const FILTER_NUMBERS_MESSAGE: &str = "This column has no numbers.";

/// Shown when a filter from Excel is kept but not understood.
pub const FILTER_KEPT_MESSAGE: &str =
    "This filter uses rules that Jadawel keeps but cannot apply. Clear it to make another one.";

/// Shown when a filter was left alone because there is too much to compare.
pub const FILTER_TIME_MESSAGE: &str =
    "This filter takes too long with so many rows or such long texts. Nothing was changed.";

/// Change the rule of one column in a filter from a file.
fn change_parts(parts: &mut FilterParts, offset: u32, rule: &FilterRule) -> Result<()> {
    if parts.filter.is_some() {
        let changed = parts.with_rule(offset, rule);
        parts.filter = Some(changed.ok_or_else(|| invalid("Cannot safely update this filter."))?);
    }
    Ok(())
}

fn invalid(reason: &str) -> JadawelError {
    JadawelError::MalformedContent(reason.into())
}

impl EditSession {
    /// First row holds column titles. Applying another column refines the same filter.
    pub fn filter_values(
        &mut self,
        index: usize,
        range: MergedRange,
        column: u32,
        values: BTreeSet<String>,
    ) -> Result<()> {
        self.filter_column(index, range, column, FilterRule::Values(values))
    }

    /// The same with any rule. Its limits are those of the numbers and of the day of now.
    pub fn filter_column(
        &mut self,
        index: usize,
        range: MergedRange,
        column: u32,
        rule: FilterRule,
    ) -> Result<()> {
        self.check_permission(index, crate::edit::SheetPermission::AutoFilter)?;
        // Only log fixed categories. Rules can contain cell values and raw file XML.
        let kind = match &rule {
            FilterRule::Values(_) => "values",
            FilterRule::Dates { .. } => "date_groups",
            FilterRule::Conditions { .. } => "conditions",
            FilterRule::Top(_) => "top",
            FilterRule::Moving(rule) if rule.kind.is_average() => "average",
            FilterRule::Moving(_) => "period",
            FilterRule::Color(rule) if rule.font => "font",
            FilterRule::Color(_) => "fill",
            FilterRule::Preserved(_) => "preserved",
        };
        tracing::debug!(target: "jadawel_core::filter", kind, "apply filter");
        let mut rule = rule.settled();
        self.ensure_editable()?;
        self.check_coords(index, range.end_row, range.end_col)?;
        if range.start_row >= range.end_row
            || !(range.start_col..=range.end_col).contains(&column)
            || !rule.is_complete()
        {
            return Err(invalid(
                "Select a header, at least one data row and a filter value.",
            ));
        }
        let sheet = &self.wb.sheets[index];
        if sheet.tables.iter().any(|table| {
            table.range.start_row <= range.end_row
                && table.range.end_row >= range.start_row
                && table.range.start_col <= range.end_col
                && table.range.end_col >= range.start_col
        }) {
            return Err(invalid("Use the table filter for this range."));
        }
        let mut filter = sheet
            .auto_filter
            .clone()
            .unwrap_or_else(|| AutoFilter::new(range));
        if filter.is_preserved() || filter.range != range {
            return Err(invalid("Clear the current filter first."));
        }
        let today = self.now().map(|now| now.date());
        rule.find_limits(&self.wb, sheet, range, column, today);
        if !rule.has_limits() {
            return Err(invalid(FILTER_NUMBERS_MESSAGE));
        }
        let offset = column - range.start_col;
        let mut parts = sheet.filter_parts.clone();
        change_parts(&mut parts, offset, &rule)?;
        filter.columns.insert(offset, rule);
        if (range.end_row - range.start_row) as usize > MAX_RANGE_EDIT_CELLS / filter.columns.len()
        {
            return Err(JadawelError::SecurityLimit(
                "Filter exceeds the range limit.".into(),
            ));
        }
        self.change_filter(index, filter, parts.filter)
    }

    pub(super) fn change_filter(
        &mut self,
        index: usize,
        filter: AutoFilter,
        xml: Option<String>,
    ) -> Result<()> {
        self.change_rows(index, 0, vec![], true, |sheet| {
            sheet.filter_parts.filter = xml;
            sheet.auto_filter = Some(filter);
        })?;
        Ok(())
    }

    /// Show the rows in which a cell, or with `font` its text, has a color.
    pub fn filter_color(
        &mut self,
        index: usize,
        range: MergedRange,
        column: u32,
        color: Color,
        font: bool,
    ) -> Result<()> {
        self.check_permission(index, crate::edit::SheetPermission::AutoFilter)?;
        self.ensure_editable()?;
        let before = self.wb.dxf_styles.len();
        let format = super::rules::format_id(&mut self.wb, &ColorRule::format_for(color, font))?;
        let rule = ColorRule {
            format: format.unwrap_or(before),
            font,
        };
        let result = self.filter_column(index, range, column, FilterRule::Color(rule));
        if result.is_err() {
            self.wb.dxf_styles.truncate(before);
            self.wb.dxfs.truncate(before);
            return result;
        }
        let entry = self.undo_stack.back_mut();
        if let Some(UndoState::Rows(change)) = entry.map(|entry| &mut entry.state) {
            change.formats = Some((before, Vec::new()));
        }
        Ok(())
    }

    /// The colors of the cells and those of the text in a column, without its title.
    pub fn filter_colors(&self, index: usize, range: MergedRange, column: u32) -> FilterColors {
        crate::filter::colors_in(
            &self.wb,
            index,
            range,
            column,
            &mut self.filter_pass(Pass::FOR_LIST),
        )
    }

    /// Look at all rows again, with the numbers, the colors and the day of now.
    pub fn reapply_filter(&mut self, index: usize) -> Result<()> {
        self.check_permission(index, crate::edit::SheetPermission::AutoFilter)?;
        tracing::debug!(target: "jadawel_core::filter", "reapply filter");
        self.ensure_editable()?;
        self.check_coords(index, 0, 0)?;
        let sheet = &self.wb.sheets[index];
        let Some(mut filter) = sheet.auto_filter.clone() else {
            // The filters of tables are on the same rows.
            if sheet.table_filter_active {
                self.change_rows(index, 0, vec![], true, |_| {})?;
            }
            return Ok(());
        };
        if filter.is_preserved() {
            return Err(invalid(FILTER_KEPT_MESSAGE));
        }
        let today = self.now().map(|now| now.date());
        let mut parts = sheet.filter_parts.clone();
        for (&offset, rule) in &mut filter.columns {
            let before = rule.clone();
            let column = filter.range.start_col + offset;
            rule.find_limits(&self.wb, sheet, filter.range, column, today);
            // Keep the previous thresholds and hidden rows together if a
            // column no longer has any numbers to rank or average.
            let numeric = matches!(rule, FilterRule::Top(_))
                || matches!(rule, FilterRule::Moving(period) if period.kind.is_average());
            if numeric && !rule.has_limits() {
                return Err(invalid(FILTER_NUMBERS_MESSAGE));
            }
            if *rule != before {
                change_parts(&mut parts, offset, rule)?;
            }
        }
        self.change_filter(index, filter, parts.filter)
    }

    /// Clear the worksheet filter. A lone table condition (including an
    /// ODS database comparison) can also own the saved hidden rows.
    pub fn clear_filter(&mut self, index: usize) -> Result<()> {
        self.clear_filter_at(index, None)
    }

    /// With no worksheet filter, a cell identifies the table to clear.
    /// A repeated worksheet Clear must leave independent table lists alone.
    pub fn clear_filter_at(&mut self, index: usize, cell: Option<(u32, u32)>) -> Result<()> {
        self.check_permission(index, crate::edit::SheetPermission::AutoFilter)?;
        tracing::debug!(target: "jadawel_core::filter", "clear filter");
        self.ensure_editable()?;
        self.check_coords(index, 0, 0)?;
        if self.wb.sheets[index].auto_filter.is_some() {
            self.change_rows(index, 0, vec![], false, |sheet| {
                sheet.filter_parts.filter = None;
                sheet.auto_filter = None;
            })?;
        } else if self.wb.sheets[index].table_filter_active {
            let sheet = &self.wb.sheets[index];
            let mut active = sheet.tables.iter().enumerate().filter_map(|(i, table)| {
                if cell.is_some_and(|(r, c)| !table.range.contains(r, c)) {
                    return None;
                }
                let rule = table.autofilter.as_ref()?.criteria()?;
                (!rule.columns.is_empty()).then_some((i, rule.has_conditions()))
            });
            let Some((i, has_conditions)) = active.next() else {
                return Ok(());
            };
            // Only custom conditions take ownership of all saved hidden
            // table rows on open. Without a selection, require a single owner.
            if cell.is_none() && (!has_conditions || active.next().is_some()) {
                return Ok(());
            }
            let pass = self.filter_pass(Pass::ON_REQUEST);
            self.edit_cells(ArrayBudgetProjection::None, |wb| {
                let table = &mut wb.sheets[index].tables[i];
                let cleared = table.autofilter.as_mut().and_then(|f| f.clear_criteria());
                table.dirty |= cleared.is_some();
                // Another table may still exclude some of the same rows.
                refresh_visibility(wb, index, pass);
            })?;
        }
        Ok(())
    }

    /// Stable, whole-row permutation. Column bounds are intentionally absent.
    /// Dates (including Hijri-formatted dates) are sorted by their serial value.
    pub fn sort_rows(
        &mut self,
        index: usize,
        first: u32,
        last: u32,
        key: u32,
        descending: bool,
    ) -> Result<RecalcReport> {
        self.check_permission(index, crate::edit::SheetPermission::Sort)?;
        self.ensure_editable()?;
        self.check_coords(index, first, key)?;
        self.check_coords(index, last, key)?;
        if first >= last || (last - first) as usize >= MAX_RANGE_EDIT_CELLS {
            return Err(invalid(
                "Select at least two data rows within the range limit.",
            ));
        }
        let sheet = &self.wb.sheets[index];
        self.check_pivot(
            sheet,
            MergedRange::clamped(first, 0, last, MAX_EXCEL_COLS - 1),
        )?;
        // Whole rows move, including cells outside the sort key.
        if sheet.protected {
            let (left, right) = sheet
                .cells
                .scan_range((first, 0)..=(last, u32::MAX))
                .fold((key, key), |(lo, hi), (&(_, col), _)| {
                    (lo.min(col), hi.max(col))
                });
            self.check_unlocked(sheet, MergedRange::clamped(first, left, last, right))?;
        }
        let overlaps = |range: &MergedRange| range.start_row <= last && range.end_row >= first;
        if sheet.auto_filter.as_ref().is_some_and(|f| {
            overlaps(&f.range)
                && (f.is_preserved() || first != f.range.start_row + 1 || last != f.range.end_row)
        }) {
            return Err(invalid("Clear the current filter first."));
        }
        if sheet.tables.iter().any(|table| {
            overlaps(&table.range)
                && (!table.is_data_row(first)
                    || !table.is_data_row(last)
                    || table
                        .autofilter
                        .as_ref()
                        .is_some_and(|f| f.raw_inner_xml.is_some()))
        }) {
            return Err(invalid(
                "Sorting would move a table header, total or filtered row.",
            ));
        }
        if sheet.merged_cells.iter().any(overlaps)
            || sheet
                .cells
                .busy()
                .any(|(_, c)| c.array_range.as_ref().is_some_and(overlaps))
            || sheet
                .hidden_row_ranges
                .iter()
                .any(|&(a, b)| a <= last && b >= first)
        {
            return Err(invalid(
                "Cannot sort merged cells, array formulas or hidden row runs.",
            ));
        }
        if sheet.cells.busy().any(|(_, c)| c.hyperlink.is_some()) {
            return Err(invalid("Sorting cannot preserve hyperlinks."));
        }
        if !crate::keep::can_sort(&self.wb, index, first, last) {
            return Err(invalid(SORT_RULES_MESSAGE));
        }
        let has_formulas = (first..=last).any(|r| {
            !sheet.skip_row(r, true) && sheet.get_cell(r, key).is_some_and(|c| c.formula.is_some())
        });
        if has_formulas {
            self.note_inputs();
            let report = self.recalculate()?;
            let sh = &self.wb.sheets[index];
            if (first..=last).any(|r| {
                !sh.skip_row(r, true)
                    && sh.get_cell(r, key).is_some_and(|c| {
                        c.formula.is_some()
                            && (!report.evaluated_coords.contains(&(index, r, key))
                                || matches!(c.value, CellValue::Empty | CellValue::Error(_)))
                    })
            }) {
                return Err(invalid(
                    "Cannot sort because a formula result is unavailable.",
                ));
            }
            self.recalc = report;
        }
        let sheet = &self.wb.sheets[index];
        let collator =
            ArabicOrder::new(None).ok_or_else(|| invalid("Arabic collation is unavailable."))?;
        let mut order = (first..=last)
            .filter(|&r| !sheet.skip_row(r, true))
            .map(|row| {
                let key = match sheet.get_cell(row, key).map(|c| &c.value) {
                    None | Some(CellValue::Empty) => Key::Blank,
                    Some(CellValue::Number(n)) => Key::Number(*n),
                    Some(v) => Key::Text(v.to_plain_string()),
                };
                (row, key)
            })
            .collect::<Vec<_>>();
        use std::cmp::Ordering::*;
        order.sort_by(|(_, a), (_, b)| {
            let cmp = match (a, b) {
                (Key::Blank, Key::Blank) => return Equal,
                (Key::Blank, _) => return Greater,
                (_, Key::Blank) => return Less,
                (Key::Number(x), Key::Number(y)) => x.total_cmp(y),
                (Key::Number(_), _) => Less,
                (_, Key::Number(_)) => Greater,
                (Key::Text(x), Key::Text(y)) => collator.compare(x, y),
            };
            if descending {
                cmp.reverse()
            } else {
                cmp
            }
        });
        let mut destinations: Vec<_> = (first..=last).collect();
        let visible = (first..=last).filter(|&r| !sheet.skip_row(r, true));
        for ((old, _), to) in order.into_iter().zip(visible) {
            destinations[(old - first) as usize] = to;
        }
        self.change_rows(index, first, destinations, false, |sheet| {
            sheet.filter_parts.sort = None;
            // Small charts and rules in them belong to rows that move now.
            sheet.filter_parts.extensions = None;
            sheet.filter_parts.remove_nested_sort();
        })
    }

    /// With `whole`, nothing changes when a filter cannot be applied to all rows.
    pub(super) fn change_rows(
        &mut self,
        index: usize,
        first: u32,
        order: Vec<u32>,
        whole: bool,
        apply: impl FnOnce(&mut Sheet),
    ) -> Result<RecalcReport> {
        self.change_lines(index, first, order, whole, None, apply)
    }
    fn change_lines(
        &mut self,
        index: usize,
        first: u32,
        order: Vec<u32>,
        whole: bool,
        bounds: Option<(MergedRange, bool)>,
        apply: impl FnOnce(&mut Sheet),
    ) -> Result<RecalcReport> {
        self.note_inputs();
        let sheet = &mut self.wb.sheets[index];
        let mut change = RowChange::capture(sheet, index, first, &order, bounds);
        if change.size() > MAX_HISTORY_BYTES {
            return Err(invalid("This operation is too large to undo."));
        }
        permute(sheet, first, &order, bounds);
        sheet.moved |= !order.is_empty();
        let name = sheet.name.clone();
        apply(sheet);
        change.steps = self.wb.steps.clone();
        if !order.is_empty() {
            self.wb.record(crate::keep::Step::Sort {
                sheet: name,
                first,
                order: order.clone(),
                bounds,
            });
        }
        if order.is_empty() {
            let pass = self.filter_pass(Pass::ON_REQUEST);
            let problem = refresh_visibility(&mut self.wb, index, pass);
            if let Some(problem) = problem.filter(|_| whole) {
                change.swap(&mut self.wb);
                return Err(invalid(problem));
            }
        }
        let result = self.recalculate();
        let report = match result {
            Ok(r) if self.total_cells() <= self.wb.max_cells() => r,
            other => {
                change.swap(&mut self.wb);
                self.wb.old_results = self.recalc.old_results.clone();
                return Err(other
                    .err()
                    .unwrap_or_else(|| invalid("Recalculation exceeded the cell limit.")));
            }
        };
        for item in self.redo_stack.drain(..) {
            self.history_bytes = self.history_bytes.saturating_sub(item.approx_bytes);
        }
        let approx_bytes = change.size();
        self.history_bytes += approx_bytes;
        self.undo_stack.push_back(UndoEntry {
            state: UndoState::Rows(Box::new(change)),
            revision: self.revision,
            recalc: std::mem::replace(&mut self.recalc, report.clone()),
            approx_bytes,
        });
        self.revision = self.alloc_revision();
        self.trim_history();
        Ok(report)
    }
}

/// Store an inverse row permutation and only the state a row operation can change.
/// Formula text is retained because a relative shift can produce an irreversible #REF!.
#[derive(Debug, Clone)]
pub(super) struct RowChange {
    pub(super) index: usize,
    first: u32,
    order: Vec<u32>,
    bounds: Option<(MergedRange, bool)>,
    formulas: Vec<((u32, u32), std::sync::Arc<str>)>,
    filter: Option<AutoFilter>,
    parts: crate::filter::FilterParts,
    hidden: Vec<u32>,
    moved: bool,
    steps: Vec<std::sync::Arc<crate::keep::Step>>,
    /// How many formats the workbook had, and those that come after them.
    formats: Option<(usize, Vec<crate::table::DxfStyle>)>,
}
impl RowChange {
    fn capture(
        sh: &Sheet,
        index: usize,
        first: u32,
        order: &[u32],
        bounds: Option<(MergedRange, bool)>,
    ) -> Self {
        let mut inverse = vec![0; order.len()];
        for (i, &dest) in order.iter().enumerate() {
            inverse[(dest - first) as usize] = first + i as u32;
        }
        let formulas = if order.is_empty() {
            vec![]
        } else {
            sh.cells
                .busy()
                .filter(|&(&(r, c), _)| {
                    bounds.map_or(r >= first && r < first + order.len() as u32, |(b, _)| {
                        b.contains(r, c)
                    })
                })
                .filter_map(|(&key, c)| Some((key, c.formula.clone()?)))
                .collect()
        };
        Self {
            index,
            first,
            order: inverse,
            bounds,
            formulas,
            filter: sh.auto_filter.clone(),
            parts: sh.filter_parts.clone(),
            hidden: sh.filter_hidden_rows.iter().copied().collect(),
            moved: sh.moved,
            steps: Vec::new(),
            formats: None,
        }
    }
    pub(super) fn size(&self) -> usize {
        128 + self.order.len() * 4
            + self.hidden.len() * 4
            + self.parts.size()
            + self.filter.as_ref().map_or(0, AutoFilter::approx_bytes)
            + self
                .formulas
                .iter()
                .map(|(_, f)| 24 + f.len())
                .sum::<usize>()
    }
    pub(super) fn swap(&mut self, wb: &mut Workbook) {
        let sh = &mut wb.sheets[self.index];
        let mut inverse = Self::capture(sh, self.index, self.first, &self.order, self.bounds);
        permute(sh, self.first, &self.order, self.bounds);
        for (k, f) in self.formulas.drain(..) {
            if let Some(c) = sh.cells.get_mut(&k) {
                c.formula = Some(f);
            }
        }
        restore_rows(sh);
        for r in self.hidden.drain(..) {
            sh.rows.entry(r).or_default().hidden = true;
            sh.filter_hidden_rows.insert(r);
        }
        sh.auto_filter = self.filter.take();
        sh.filter_parts = std::mem::take(&mut self.parts);
        sh.moved = self.moved;
        if let Some((before, formats)) = self.formats.take() {
            let after = wb.dxf_styles.split_off(before.min(wb.dxf_styles.len()));
            wb.dxf_styles.extend(formats);
            wb.dxfs.resize(wb.dxf_styles.len(), CellStyle::default());
            inverse.formats = Some((before, after));
        }
        inverse.steps = std::mem::replace(&mut wb.steps, std::mem::take(&mut self.steps));
        *self = inverse;
    }
}
fn permute(sheet: &mut Sheet, first: u32, order: &[u32], bounds: Option<(MergedRange, bool)>) {
    if order.is_empty() {
        return;
    }
    let map = |row: u32| {
        row.checked_sub(first)
            .and_then(|i| order.get(i as usize))
            .copied()
            .unwrap_or(row)
    };
    let target = |(r, c)| match bounds {
        Some((b, _)) if !b.contains(r, c) => (r, c),
        Some((_, true)) => (r, map(c)),
        _ => (map(r), c),
    };
    for (at, mut cell) in std::mem::take(&mut sheet.cells) {
        let to = target(at);
        if at != to {
            if let Some(f) = &cell.formula {
                cell.formula = Some(
                    shift_formula_relative(
                        f,
                        i64::from(to.0) - i64::from(at.0),
                        i64::from(to.1) - i64::from(at.1),
                    )
                    .into(),
                );
            }
        }
        sheet.cells.insert(to, cell);
    }
    sheet.note_authors = std::mem::take(&mut sheet.note_authors)
        .into_iter()
        .map(|(at, v)| (target(at), v))
        .collect();
    sheet.threads = std::mem::take(&mut sheet.threads)
        .into_iter()
        .map(|(at, v)| (target(at), v))
        .collect();
    sheet.comments = std::mem::take(&mut sheet.comments)
        .into_iter()
        .map(|(at, v)| (target(at), v))
        .collect();
    if bounds.is_none() {
        sheet.rows = std::mem::take(&mut sheet.rows)
            .into_iter()
            .map(|(r, s)| (map(r), s))
            .collect();
    }
    recompute_sheet_extents(sheet);
}

/// Returns why some rows stay as they were, if there are any.
pub(super) fn refresh_visibility(
    wb: &mut Workbook,
    index: usize,
    mut pass: Pass,
) -> Option<&'static str> {
    use crate::filter::{visibility, Visibility::Reapply};
    visibility(wb, &wb.sheets[index], Reapply, &mut pass).apply(&mut wb.sheets[index]);
    pass.problem()
}

enum Key {
    Number(f64),
    Text(String),
    Blank,
}

fn restore_rows(sheet: &mut Sheet) {
    for row in std::mem::take(&mut sheet.filter_hidden_rows) {
        if let Some(spec) = sheet.rows.get_mut(&row) {
            spec.hidden = false;
            if *spec == Default::default() {
                sheet.rows.remove(&row);
            }
        }
    }
}

/// Map sheet coordinates and only rewrite the affected XML attribute values.
/// roxmltree ranges always refer to UTF-8 boundaries in the parsed document.
pub(super) fn shift_filter(sheet: &mut Sheet, at: u32, count: u32, rows: bool, delete: bool) {
    sheet.shift_named_views(at, count, rows, delete);
    let end = at.saturating_add(count);
    let shifted = |value: u32| -> Option<u32> {
        if value < at {
            Some(value)
        } else if !delete {
            Some(value.saturating_add(count))
        } else if value < end {
            None
        } else {
            Some(value - count)
        }
    };
    let range = |mut r: MergedRange| {
        if delete {
            return shift_merged_range_delete(r, at, end, count, rows);
        }
        let (first, last) = if rows {
            (&mut r.start_row, &mut r.end_row)
        } else {
            (&mut r.start_col, &mut r.end_col)
        };
        *first = shifted(*first)?;
        *last = shifted(*last)?;
        Some(r)
    };
    let old = sheet.auto_filter.as_ref().map(|f| f.range);
    let new = old
        .filter(|r| !(rows && delete && (at..end).contains(&r.start_row)))
        .and_then(range);
    let column = |id: u32| {
        if rows {
            return Some(id);
        }
        shifted(old?.start_col.checked_add(id)?)?.checked_sub(new?.start_col)
    };
    if rows {
        sheet.filter_hidden_rows = std::mem::take(&mut sheet.filter_hidden_rows)
            .into_iter()
            .filter_map(shifted)
            .collect();
    }
    if let Some(mut filter) = sheet.auto_filter.take() {
        if let Some(r) = new {
            filter.range = r;
            filter.columns = filter
                .columns
                .into_iter()
                .filter_map(|(k, v)| Some((column(k)?, v)))
                .collect();
            sheet.auto_filter = Some(filter);
        }
    }
    use crate::table_xml::{self, FilterColOp, ShiftAxis};
    let axis = if rows { ShiftAxis::Row } else { ShiftAxis::Col };
    let delta = i64::from(count) * if delete { -1 } else { 1 };
    let parts = &mut sheet.filter_parts;
    // The cells they name have moved. Without them, saving says what is missing.
    parts.extensions = None;
    if parts.filter.is_none() && parts.sort.is_none() {
        return;
    }
    let bindings: Vec<_> = parts
        .headers
        .iter()
        .filter_map(|(name, uri)| Some((name.strip_prefix("xmlns:")?.to_owned(), uri.clone())))
        .collect();
    if let Some(sort) = parts.sort.take() {
        parts.sort = table_xml::shift_sort_state_xml(&sort, &bindings, axis, at, delta);
    }
    if let Some(previous) = old {
        let Some(current) = new else {
            parts.filter = None;
            return;
        };
        let op = if rows || at > previous.end_col {
            None
        } else if delete && end > previous.start_col {
            Some(FilterColOp::Delete {
                rel_start: at.saturating_sub(previous.start_col),
                rel_end: (end - 1).min(previous.end_col) - previous.start_col,
            })
        } else if !delete && at > previous.start_col {
            Some(FilterColOp::Insert {
                rel_col: at - previous.start_col,
                count,
            })
        } else {
            None
        };
        let mut af = crate::table::TableAutoFilter::simple(current);
        af.raw_element_xml = parts.filter.take();
        af.inherited_namespaces = bindings;
        table_xml::remap_autofilter_xml(&mut af, op, rows.then_some((at, delta)));
        if !rows {
            table_xml::shift_autofilter_nested_sort(&mut af, axis, at, delta);
        }
        parts.filter = af.raw_element_xml;
    }
    let prefix = sheet.filter_parts.wrapper();
    if let Some(fragment) = sheet.filter_parts.filter.as_deref() {
        let input = format!("{prefix}{fragment}</worksheet>");
        if let Ok(doc) = roxmltree::Document::parse(&input) {
            if let Some(f) = doc
                .root_element()
                .first_element_child()
                .and_then(AutoFilter::read)
            {
                sheet.auto_filter = Some(f);
            }
        }
    }
}
