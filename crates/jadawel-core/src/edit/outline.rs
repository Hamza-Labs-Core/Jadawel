// SPDX-License-Identifier: MPL-2.0
//! Outlines and reports over selected cells.
use super::*;
use crate::model::{format_cell_ref, parse_range_ref};

#[derive(Clone, Copy, Debug)]
pub enum Outline {
    Group,
    Ungroup,
    Clear,
    Auto,
    Detail(bool),
    Level(u8),
}
fn bad() -> JadawelError {
    JadawelError::MalformedContent("Check the outline or summary range.".into())
}
impl Sheet {
    pub fn outline_depths(&self) -> [u8; 2] {
        let [r, c] = self.excel_view.depths;
        [
            self.rows
                .values()
                .map(|s| s.outline)
                .max()
                .unwrap_or_default()
                .max(r)
                .min(7),
            self.columns
                .values()
                .map(|s| s.outline)
                .max()
                .unwrap_or_default()
                .max(c)
                .min(7),
        ]
    }
    pub fn summary_after(&self, cols: bool) -> bool {
        !matches!(
            self.excel_view
                .outline
                .get(if cols { "summaryRight" } else { "summaryBelow" })
                .map(String::as_str),
            Some("0" | "false" | "off")
        )
    }
    pub fn outline_line(&self, cols: bool, i: u32) -> (u8, bool) {
        if cols {
            self.columns.get(&i).map(|s| (s.outline, s.collapsed))
        } else {
            self.rows.get(&i).map(|s| (s.outline, s.collapsed))
        }
        .unwrap_or_default()
    }
    fn lines_with_outline(&self, cols: bool) -> Vec<u32> {
        if cols {
            self.columns
                .iter()
                .filter_map(|(&i, s)| (s.outline > 0 || s.collapsed).then_some(i))
                .collect()
        } else {
            self.rows
                .iter()
                .filter_map(|(&i, s)| (s.outline > 0 || s.collapsed).then_some(i))
                .collect()
        }
    }
    fn mark(&mut self, cols: bool, i: u32, depth: u8, closed: bool) {
        if cols {
            let s = self.columns.entry(i).or_default();
            s.outline = depth;
            s.collapsed = closed;
        } else {
            let s = self.rows.entry(i).or_default();
            s.outline = depth;
            s.collapsed = closed;
        }
    }
    fn adjust(&mut self, cols: bool, start: u32, end: u32, add: bool) -> Result<()> {
        let bound = if cols { MAX_EXCEL_COLS } else { MAX_EXCEL_ROWS };
        if start > end
            || end >= bound
            || end - start >= MAX_RANGE_EDIT_CELLS as u32
            || (add
                && if self.summary_after(cols) {
                    end + 1 >= bound
                } else {
                    start == 0
                })
        {
            return Err(bad());
        }
        self.excel_view.depths[usize::from(cols)] = 0;
        for i in start..=end {
            let (d, closed) = self.outline_line(cols, i);
            if add && d >= 7 {
                return Err(bad());
            }
            self.mark(
                cols,
                i,
                if add { d + 1 } else { d.saturating_sub(1) },
                closed,
            );
        }
        Ok(())
    }
    // Return detail intervals with their summary and its depth.
    pub(crate) fn groups(&self, cols: bool) -> Vec<(u32, u32, u32, u8)> {
        let after = self.summary_after(cols);
        let mut groups = Vec::new();
        for i in self.lines_with_outline(cols) {
            let depth = self.outline_line(cols, i).0;
            let Some(at) = (if after {
                i.checked_add(1)
            } else {
                i.checked_sub(1)
            }) else {
                continue;
            };
            let d = self.outline_line(cols, at).0;
            if depth <= d || at >= if cols { MAX_EXCEL_COLS } else { MAX_EXCEL_ROWS } {
                continue;
            }
            let mut far = i;
            while let Some(next) = if after {
                far.checked_sub(1)
            } else {
                far.checked_add(1)
            } {
                if self.outline_line(cols, next).0 <= d {
                    break;
                }
                far = next;
            }
            groups.push((i.min(far), i.max(far), at, d));
        }
        groups
    }
    fn fold(&mut self, cols: bool, action: Outline, index: u32, end: u32) -> Result<()> {
        let groups = self.groups(cols);
        let selected = if matches!(action, Outline::Detail(_)) {
            Some(
                groups
                    .iter()
                    .filter(|&&(a, b, s, _)| s == index || (a..=b).contains(&index))
                    .max_by_key(|&&(_, _, s, d)| (s == index, d))
                    .ok_or_else(bad)?
                    .2,
            )
        } else {
            None
        };
        // Only touch lines whose effective visibility changed. An inner fold
        // can stay shut while an outer group is opened.
        let mut covered = BTreeSet::new();
        let mut hidden = BTreeSet::new();
        for (a, b, at, d) in groups {
            let old = self.outline_line(cols, at).1;
            let closed = match action {
                Outline::Detail(show) if selected == Some(at) => !show,
                Outline::Level(n) => d >= n.saturating_sub(1),
                Outline::Clear => false,
                Outline::Group | Outline::Ungroup if a <= end && b >= index => false,
                _ => old,
            };
            if old {
                covered.extend(a..=b);
            }
            if closed != old {
                self.mark(cols, at, d, closed);
            }
            if closed {
                hidden.extend(a..=b);
            }
        }
        for &i in covered.symmetric_difference(&hidden) {
            let filtered = !cols && self.filter_hidden_rows.contains(&i);
            let (flag, prior) = if cols {
                let spec = self.columns.entry(i).or_default();
                (&mut spec.hidden, &mut spec.hidden_before_fold)
            } else {
                let spec = self.rows.entry(i).or_default();
                (&mut spec.hidden, &mut spec.hidden_before_fold)
            };
            if hidden.contains(&i) {
                *prior = *flag && !filtered;
                *flag = true;
            } else {
                *flag = filtered || *prior;
                *prior = false;
            }
        }
        Ok(())
    }
    fn clear_groups(&mut self, cols: bool) -> Result<()> {
        self.fold(cols, Outline::Clear, 0, 0)?;
        for i in self.lines_with_outline(cols) {
            self.mark(cols, i, 0, false);
        }
        self.excel_view.depths[usize::from(cols)] = 0;
        Ok(())
    }
    fn automatic(&mut self) -> Result<()> {
        let mut groups = BTreeSet::new();
        for (&(r, c), cell) in self.cells.busy() {
            let Some(f) = cell.formula.as_deref() else {
                continue;
            };
            let Some((name, args)) = f.trim().strip_suffix(')').and_then(|s| s.split_once('('))
            else {
                continue;
            };
            if !matches!(
                name.to_ascii_uppercase().as_str(),
                "SUM" | "SUBTOTAL" | "COUNT" | "MIN" | "MAX" | "AVERAGE"
            ) {
                continue;
            }
            let Some(a) =
                parse_range_ref(args.rsplit([',', ';']).next().unwrap_or_default().trim())
            else {
                continue;
            };
            for (axis, first, last, pos, same) in [
                (
                    false,
                    a.start_row,
                    a.end_row,
                    r,
                    a.start_col == c && a.end_col == c,
                ),
                (
                    true,
                    a.start_col,
                    a.end_col,
                    c,
                    a.start_row == r && a.end_row == r,
                ),
            ] {
                if same
                    && if self.summary_after(axis) {
                        last + 1 == pos
                    } else {
                        pos + 1 == first
                    }
                {
                    groups.insert((axis, first, last));
                }
            }
        }
        for (axis, first, last) in groups {
            self.adjust(axis, first, last, true)?;
        }
        Ok(())
    }
}
impl EditSession {
    pub fn outline(
        &mut self,
        sheet: usize,
        cols: bool,
        start: u32,
        end: u32,
        action: Outline,
    ) -> Result<()> {
        self.ensure_editable()?;
        for axis in [false, true] {
            if axis == cols || matches!(action, Outline::Clear | Outline::Auto) {
                self.check_permission(
                    sheet,
                    if axis {
                        SheetPermission::FormatColumns
                    } else {
                        SheetPermission::FormatRows
                    },
                )?;
            }
        }
        self.as_one_step(|e| {
            e.push_undo_checkpoint();
            let sh = &mut e.wb.sheets[sheet];
            match action {
                Outline::Clear | Outline::Auto => {
                    for axis in [false, true] {
                        sh.clear_groups(axis)?;
                    }
                    if matches!(action, Outline::Auto) {
                        sh.automatic()?;
                    }
                }
                Outline::Group | Outline::Ungroup => {
                    sh.fold(cols, action, start, end)?;
                    sh.adjust(cols, start, end, matches!(action, Outline::Group))?;
                }
                _ => sh.fold(cols, action, start, end)?,
            }
            e.recalc = e.recalculate()?;
            Ok(())
        })
    }
}
fn function(name: &str) -> Result<u8> {
    match name.to_ascii_uppercase().as_str() {
        "AVERAGE" => Ok(1),
        "COUNT" => Ok(2),
        "COUNTA" => Ok(3),
        "MAX" => Ok(4),
        "MIN" => Ok(5),
        "PRODUCT" => Ok(6),
        "SUM" => Ok(9),
        _ => Err(bad()),
    }
}
/// Deleting rows leaves out those that a filter hides, and a part of a report would be left.
fn check_shown(sh: &Sheet, row: u32) -> Result<()> {
    if sh.filtered_out(row) {
        tracing::debug!("refused to remove subtotals that a filter hides");
        return Err(JadawelError::MalformedContent(
            "Clear the current filter first.".into(),
        ));
    }
    Ok(())
}
fn among_results() -> JadawelError {
    tracing::debug!("refused subtotals among the results of a formula");
    JadawelError::MalformedContent(INPUT_SPILL_MESSAGE.into())
}
fn label(sh: &Sheet, r: u32, c: u32) -> String {
    sh.get_cell(r, c)
        .map(|cell| cell.value.to_plain_string())
        .unwrap_or_default()
}
impl EditSession {
    /// Columns are one-based within the selected range, including its header. Nothing changes
    /// if a label or a total would be among the results of a formula, or leave no room for them.
    pub fn subtotals(
        &mut self,
        sheet: usize,
        a: MergedRange,
        key: u32,
        measure: u32,
        name: &str,
        arabic: bool,
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_permission(sheet, SheetPermission::FormatRows)?;
        self.check_coords(sheet, a.end_row, a.end_col)?;
        self.require_unprotected(sheet)?;
        let sh = &self.wb.sheets[sheet];
        let code = function(name)?;
        if key == 0
            || measure == 0
            || key == measure
            || a.start_col > a.end_col
            || key.max(measure) > a.end_col - a.start_col + 1
            || a.start_row >= a.end_row
            || a.end_row - a.start_row >= MAX_RANGE_EDIT_CELLS as u32
            || !sh.summary_after(false)
            || sh.tables.iter().any(|t| ranges_intersect(t.range, a))
            || sh.merged_cells.iter().any(|m| ranges_intersect(*m, a))
            || sh
                .rows
                .range(a.start_row..=a.end_row)
                .any(|(_, s)| s.outline > 0 || s.collapsed)
        {
            return Err(bad());
        }
        let key = a.start_col + key - 1;
        let measure = a.start_col + measure - 1;
        let first = a.start_row + 1;
        let mut from = first;
        let mut totals = Vec::new();
        for row in first..=a.end_row {
            if row == a.end_row || label(sh, row, key) != label(sh, row + 1, key) {
                let title = label(sh, row, key);
                let text = if arabic {
                    format!("إجمالي {title}")
                } else {
                    format!("{title} Total")
                };
                if text.chars().count() > MAX_CELL_TEXT_CHARS {
                    return Err(bad());
                }
                totals.push((from, row, text));
                from = row + 1;
            }
        }
        if self.total_cells() + 2 * (totals.len() + 1) > self.wb.max_cells()
            || (a.end_row - a.start_row) as usize + totals.len() > MAX_RANGE_EDIT_CELLS
        {
            return Err(bad());
        }
        // A new row among the results of a formula is one of them.
        let mut crossed = results::filled_areas(sh);
        crossed.retain_mut(|area| {
            area.start_row += 1;
            area.start_row <= area.end_row
        });
        let mut crossed = results::Coverage::of(&crossed);
        let mut is_crossed = |row| crossed.has(row, key) || crossed.has(row, measure);
        if totals.iter().any(|&(_, end, _)| is_crossed(end + 1)) {
            return Err(among_results());
        }
        // Where the formulas without room are when the new rows are there, two at the end.
        let ends: Vec<u32> = totals.iter().map(|&(_, end, _)| end).collect();
        let moved = |(r, c): (u32, u32)| {
            let above = ends.partition_point(|&end| end < r) as u32;
            (r + above + u32::from(r > a.end_row), c)
        };
        let before = self.snapshot();
        self.as_one_step(|e| {
            // Insert from bottom to top so all source coordinates stay valid.
            for &(_, end, _) in totals.iter().rev() {
                e.insert_rows(sheet, end + 1, if end == a.end_row { 2 } else { 1 })?;
            }
            let last = a.end_row + totals.len() as u32;
            totals.push((
                first,
                last,
                if arabic {
                    "الإجمالي العام"
                } else {
                    "Grand Total"
                }
                .into(),
            ));
            let sh = &e.wb.sheets[sheet];
            // The new rows can give a formula more results.
            let mut filled = results::Coverage::of(&results::filled_areas(sh));
            for (offset, &(_, end, _)) in totals.iter().enumerate() {
                let row = end + 1 + if end == last { 0 } else { offset as u32 };
                if filled.has(row, key) || filled.has(row, measure) {
                    return Err(among_results());
                }
            }
            e.push_undo_checkpoint();
            e.note_inputs();
            let sh = &mut e.wb.sheets[sheet];
            for (offset, (start, end, title)) in totals.into_iter().enumerate() {
                let shift = if end == last { 0 } else { offset as u32 };
                let (start, end) = (start + shift, end + shift);
                let row = end + 1;
                let f = format!(
                    "SUBTOTAL({code},{}:{})",
                    format_cell_ref(start, measure),
                    format_cell_ref(end, measure)
                );
                sh.set_cell(
                    row,
                    key,
                    Cell {
                        value: CellValue::text(title),
                        ..Default::default()
                    },
                );
                sh.set_cell(
                    row,
                    measure,
                    Cell {
                        formula: Some(f.into()),
                        ..Default::default()
                    },
                );
                sh.adjust(false, start, end, true)?;
            }
            e.recalc = e.recalculate()?;
            e.check_room(sheet, &before, &e.recalc, &HashSet::new(), moved)
        })
    }
    /// Only remove complete reports with a grand total and standalone summary rows. A result
    /// of a formula is no label of one, whatever it says. A row with some cells of a formula that
    /// fills several is no summary either, also if they are empty now: it would go without the
    /// others. Nothing changes if a filter keeps one of the rows out of edits, or if a formula
    /// has no room for its results afterwards.
    pub fn remove_subtotals(&mut self, sheet: usize, a: MergedRange) -> Result<()> {
        self.require_unprotected(sheet)?;
        self.ensure_editable()?;
        self.check_permission(sheet, SheetPermission::FormatRows)?;
        let sh = &self.wb.sheets[sheet];
        let mut rows = BTreeSet::new();
        let mut spans = Vec::new();
        // Whole rows go, so only the rows of the areas matter.
        let mut filled = results::filled_areas(sh);
        for area in &mut filled {
            (area.start_col, area.end_col) = (0, 0);
        }
        let mut filled = results::Coverage::of(&filled);
        for (&(r, c), cell) in sh.cells.busy() {
            let Some(args) = cell
                .formula
                .as_deref()
                .and_then(|f| f.strip_prefix("SUBTOTAL("))
                .and_then(|f| f.strip_suffix(')'))
            else {
                continue;
            };
            let Some(range) = args.split_once(',').and_then(|(_, s)| parse_range_ref(s)) else {
                continue;
            };
            if range.end_row + 1 != r || range.start_col != c || range.end_col != c {
                continue;
            }
            let mut names = sh
                .cells
                .range((r, 0)..=(r, u32::MAX))
                .filter(|&(&(_, col), v)| col != c && (!v.value.is_empty() || v.formula.is_some()));
            let Some((&(_, k), name)) = names.next() else {
                continue;
            };
            if names.next().is_some() || name.formula.is_some() || filled.has(r, 0) {
                continue;
            }
            let text = name.value.to_plain_string();
            if matches!(text.as_str(), "Grand Total" | "الإجمالي العام")
                && a.start_row <= r
                && a.end_row.saturating_add(1) >= range.start_row
                && a.start_col <= k.max(c)
                && a.end_col >= k.min(c)
            {
                spans.push((range.start_row, r, k, c));
            }
            if text.ends_with(" Total") || text.starts_with("إجمالي ") || text == "الإجمالي العام"
            {
                rows.insert((r, k, c));
            }
        }
        if spans.is_empty() {
            return Err(bad());
        }
        let before = self.snapshot();
        self.as_one_step(|e| {
            e.push_undo_checkpoint();
            let sh = &mut e.wb.sheets[sheet];
            let mut delete = BTreeSet::new();
            for (first, last, k, c) in spans {
                sh.fold(false, Outline::Ungroup, first, last)?;
                for i in first..=last {
                    if rows.contains(&(i, k, c)) {
                        delete.insert(i);
                    } else if sh.outline_line(false, i).0 < 2 {
                        return Err(bad());
                    }
                    sh.mark(false, i, 0, false);
                }
            }
            sh.excel_view.depths[0] = 0;
            // The groups are open now, so a row that does not show is hidden for another reason.
            delete.iter().try_for_each(|&row| check_shown(sh, row))?;
            let delete: Vec<u32> = delete.into_iter().collect();
            for &row in delete.iter().rev() {
                // The filter looks at all rows again after each one that goes, also at those
                // that were folded when it was applied.
                check_shown(&e.wb.sheets[sheet], row)?;
                e.delete_rows(sheet, row, 1)?;
            }
            // Cells that come up can be in the way, and a formula can have more results.
            let moved = |(r, c): (u32, u32)| {
                let above = delete.partition_point(|&row| row < r) as u32;
                (r - above, c)
            };
            e.check_room(sheet, &before, &e.recalc, &HashSet::new(), moved)
        })
    }
}
// Label indices follow first appearance across the sources.
fn position(map: &mut HashMap<String, u32>, text: String) -> Result<u32> {
    if text.is_empty() {
        return Err(bad());
    }
    let next = map.len() as u32;
    Ok(*map.entry(text).or_insert(next))
}
impl EditSession {
    /// Example: SUM both Sheet1!A1:C5; 'Other sheet'!A1:C8
    pub fn consolidate(&mut self, sheet: usize, row: u32, col: u32, command: &str) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet, row, col)?;
        let (name, rest) = command
            .trim()
            .split_once(char::is_whitespace)
            .ok_or_else(bad)?;
        let code = function(name)?;
        if !matches!(code, 1 | 2 | 4 | 5 | 9) {
            return Err(bad());
        }
        let (mode, sources) = rest
            .trim()
            .split_once(char::is_whitespace)
            .ok_or_else(bad)?;
        let (top, left) = match mode.to_ascii_lowercase().as_str() {
            "position" => (0, 0),
            "top" => (1, 0),
            "left" => (0, 1),
            "both" => (1, 1),
            _ => return Err(bad()),
        };
        let mut labels = HashMap::new();
        let mut headers = HashMap::new();
        let mut cells: BTreeMap<(u32, u32), Vec<f64>> = BTreeMap::new();
        let mut budget = MAX_RANGE_EDIT_CELLS as u64;
        let mut inputs = Vec::new();
        for source in sources.split(';') {
            let (index, area) = if let Some((title, area)) = source.trim().rsplit_once('!') {
                let title = title.trim().trim_matches('\'').replace("''", "'");
                (
                    self.wb
                        .sheets
                        .iter()
                        .position(|s| s.name.eq_ignore_ascii_case(&title))
                        .ok_or_else(bad)?,
                    area,
                )
            } else {
                (sheet, source)
            };
            let a = parse_range_ref(area.trim()).ok_or_else(bad)?;
            self.check_coords(index, a.end_row, a.end_col)?;
            if a.start_row + top > a.end_row || a.start_col + left > a.end_col {
                return Err(bad());
            }
            inputs.push((index, a));
            budget = budget
                .checked_sub(
                    u64::from(a.end_row - a.start_row + 1) * u64::from(a.end_col - a.start_col + 1),
                )
                .ok_or_else(bad)?;
            let sh = &self.wb.sheets[index];
            let mut columns = Vec::new();
            for c in a.start_col + left..=a.end_col {
                columns.push((
                    c,
                    if top == 1 {
                        position(&mut headers, label(sh, a.start_row, c))? + left
                    } else {
                        c - a.start_col
                    },
                ));
            }
            for r in a.start_row + top..=a.end_row {
                let y = if left == 1 {
                    position(&mut labels, label(sh, r, a.start_col))? + top
                } else {
                    r - a.start_row
                };
                for &(c, x) in &columns {
                    let values = cells.entry((y, x)).or_default();
                    if let Some(CellValue::Number(n)) = sh.get_cell(r, c).map(|v| &v.value) {
                        values.push(*n);
                    }
                }
            }
        }
        if inputs.len() < 2 {
            return Err(bad());
        }
        let mut output = BTreeMap::new();
        for (text, y) in labels {
            output.insert((y + top, 0), CellValue::text(text));
        }
        for (text, x) in headers {
            output.insert((0, x + left), CellValue::text(text));
        }
        for (at, values) in cells {
            let n = match code {
                2 => values.len() as f64,
                _ if values.is_empty() => continue,
                1 => values.iter().sum::<f64>() / values.len() as f64,
                4 => values.into_iter().fold(f64::NEG_INFINITY, f64::max),
                5 => values.into_iter().fold(f64::INFINITY, f64::min),
                9 => values.iter().sum(),
                _ => return Err(bad()),
            };
            if !n.is_finite() {
                return Err(bad());
            }
            output.insert(at, CellValue::Number(n));
        }
        let end_row = row + output.keys().map(|k| k.0).max().ok_or_else(bad)?;
        let end_col = col + output.keys().map(|k| k.1).max().ok_or_else(bad)?;
        self.check_coords(sheet, end_row, end_col)?;
        if self.total_cells() + output.len() > self.wb.max_cells() {
            return Err(bad());
        }
        let dest = MergedRange::clamped(row, col, end_row, end_col);
        self.check_content_edit(sheet, dest)?;
        let sh = &self.wb.sheets[sheet];
        if inputs
            .iter()
            .any(|(i, a)| *i == sheet && ranges_intersect(*a, dest))
            || sh.merged_cells.iter().any(|a| ranges_intersect(*a, dest))
            || sh.tables.iter().any(|t| ranges_intersect(t.range, dest))
            || sh
                .cells
                .scan_range((row, 0)..=(end_row, u32::MAX))
                .any(|(&(_, c), v)| {
                    (col..=end_col).contains(&c) && (!v.value.is_empty() || v.formula.is_some())
                })
        {
            return Err(bad());
        }
        self.as_one_step(|e| {
            e.push_undo_checkpoint();
            e.note_inputs();
            let sh = &mut e.wb.sheets[sheet];
            for ((y, x), value) in output {
                let (r, c) = (row + y, col + x);
                let mut cell = sh.get_cell(r, c).cloned().unwrap_or_default();
                cell.value = value;
                sh.set_cell(r, c, cell);
            }
            e.recalc = e.recalculate()?;
            Ok(())
        })
    }
}
