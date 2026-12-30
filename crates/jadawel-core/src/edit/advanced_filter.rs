// SPDX-License-Identifier: MPL-2.0
//! Copy the rows of a list for which the conditions in other cells are true.
use super::*;
use crate::filter::{Condition, FilterTest, ReadyCondition};
use crate::Clip;

pub const LIST_MESSAGE: &str = "Give a list with column titles and at least one row below them.";
pub const CRITERIA_MESSAGE: &str =
    "The conditions need the titles of columns of the list, and at least one row below them.";
pub const TARGET_MESSAGE: &str =
    "The cells for the copy must be empty, visible and beside the list.";

/// The most comparisons in one go.
const MAX_CHECKS: usize = 5_000_000;

fn refuse(message: &str) -> JadawelError {
    JadawelError::MalformedContent(message.into())
}

fn too_large() -> JadawelError {
    JadawelError::SecurityLimit("Filter exceeds the range limit.".into())
}

/// One row of conditions: all of them must be true. They have the number of their column.
type Conditions = Vec<(u32, ReadyCondition)>;

/// A condition as it stands in a cell: `>1000`, `<>Cairo`, `=Cairo`, or the start of a text.
fn read_condition(wb: &Workbook, value: &CellValue) -> Result<Option<Condition>> {
    let (CellValue::Text(_) | CellValue::RichText(_)) = value else {
        let text = value.to_plain_string();
        return match value {
            CellValue::Empty => Ok(None),
            CellValue::Number(n) => Ok(Some(Condition::number(*n))),
            _ => Condition::typed(wb, FilterTest::Is, &text).map(Some),
        };
    };
    let text = value.to_plain_string();
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let signs = [
        (">=", FilterTest::GreaterOrEqual),
        ("<=", FilterTest::LessOrEqual),
        ("<>", FilterTest::IsNot),
        (">", FilterTest::Greater),
        ("<", FilterTest::Less),
        ("=", FilterTest::Is),
    ];
    for (sign, test) in signs {
        if let Some(rest) = text.strip_prefix(sign) {
            return Condition::typed(wb, test, rest).map(Some);
        }
    }
    Condition::typed(wb, FilterTest::Begins, text).map(Some)
}

impl EditSession {
    fn title(&self, index: usize, row: u32, col: u32) -> String {
        let text = self.wb.sheets[index].formatted_cell_text(row, col, &self.wb);
        text.trim().to_lowercase()
    }

    /// The rows of conditions. One of them must be true for a row of the list.
    fn read_criteria(
        &self,
        index: usize,
        list: MergedRange,
        criteria: MergedRange,
    ) -> Result<Vec<Conditions>> {
        let titles: Vec<String> = (list.start_col..=list.end_col)
            .map(|col| self.title(index, list.start_row, col))
            .collect();
        let sheet = &self.wb.sheets[index];
        let mut rows = vec![Conditions::new(); (criteria.end_row - criteria.start_row) as usize];
        let mut has_title = false;
        for col in criteria.start_col..=criteria.end_col {
            let title = self.title(index, criteria.start_row, col);
            let place = titles
                .iter()
                .position(|own| !title.is_empty() && *own == title);
            has_title |= place.is_some();
            for (row, conditions) in (criteria.start_row + 1..).zip(&mut rows) {
                let Some(cell) = sheet.get_cell(row, col) else {
                    continue;
                };
                if let Some(condition) = read_condition(&self.wb, &cell.value)? {
                    let place = place.ok_or_else(|| refuse(CRITERIA_MESSAGE))?;
                    let condition = ReadyCondition::new(&condition);
                    conditions.push((list.start_col + place as u32, condition));
                }
            }
        }
        if !has_title {
            return Err(refuse(CRITERIA_MESSAGE));
        }
        Ok(rows)
    }

    /// Copy the titles and the matching rows to `to`, and say how many rows there were. Rows
    /// that a filter hides are left out. The copy has values, not formulas. With `unique`,
    /// a row that shows the same as one before it is left out too.
    pub fn copy_matching(
        &mut self,
        index: usize,
        list: MergedRange,
        criteria: MergedRange,
        to: (u32, u32),
        unique: bool,
    ) -> Result<usize> {
        self.check_permission(index, super::SheetPermission::AutoFilter)?;
        self.ensure_editable()?;
        self.check_coords(index, list.end_row, list.end_col)?;
        self.check_coords(index, criteria.end_row, criteria.end_col)?;
        self.check_coords(index, to.0, to.1)?;
        if list.start_row >= list.end_row {
            return Err(refuse(LIST_MESSAGE));
        }
        if criteria.start_row >= criteria.end_row {
            return Err(refuse(CRITERIA_MESSAGE));
        }
        let size = |range: MergedRange| {
            let rows = (range.end_row - range.start_row + 1) as usize;
            rows.saturating_mul((range.end_col - range.start_col + 1) as usize)
        };
        let checks = size(criteria).saturating_mul((list.end_row - list.start_row) as usize);
        if size(list) > MAX_RANGE_EDIT_CELLS || checks > MAX_CHECKS {
            return Err(too_large());
        }
        let any = self.read_criteria(index, list, criteria)?;
        let sheet = &self.wb.sheets[index];
        let mut work = 0;
        let mut is_true = |row: u32, (col, condition): &(u32, ReadyCondition)| {
            let value = sheet.get_cell(row, *col);
            let value = value.map_or(&CellValue::Empty, |cell| &cell.value);
            let shown = || sheet.formatted_cell_text(row, *col, &self.wb);
            let result = condition.matches(value, shown, &mut work);
            result.ok_or_else(|| refuse(FILTER_TIME_MESSAGE))
        };
        let mut matches = |row: u32| -> Result<bool> {
            for all in &any {
                let mut is_right = true;
                for one in all {
                    is_right = is_right && is_true(row, one)?;
                }
                if is_right {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        let mut seen = HashSet::new();
        let mut is_new = |row: u32| {
            let shown = |col| sheet.formatted_cell_text(row, col, &self.wb).to_lowercase();
            !unique
                || seen.insert(
                    (list.start_col..=list.end_col)
                        .map(shown)
                        .collect::<Vec<_>>(),
                )
        };
        let mut rows = vec![list.start_row];
        for row in list.start_row + 1..=list.end_row {
            if !sheet.filtered_out(row) && matches(row)? && is_new(row) {
                rows.push(row);
            }
        }
        let target = self.copy_target(index, [list, criteria], to, rows.len() as u32)?;
        // The titles are copied even when their row is hidden.
        let cols = list.start_col..=list.end_col;
        let mut clip = Clip::copy_rows(&self.wb, &self.wb.sheets[index], &rows, cols);
        clip.keep_values();
        self.paste(index, target, &clip, PasteMode::All)?;
        tracing::debug!(target: "jadawel_core::filter", unique, copied = rows.len() - 1, "copy matching rows");
        Ok(rows.len() - 1)
    }

    /// The cells for the copy, if nothing is in the way.
    fn copy_target(
        &self,
        index: usize,
        taken: [MergedRange; 2],
        to: (u32, u32),
        rows: u32,
    ) -> Result<MergedRange> {
        let [list, _] = taken;
        let target = MergedRange {
            start_row: to.0,
            start_col: to.1,
            end_row: to.0.saturating_add(rows - 1),
            end_col: to.1.saturating_add(list.end_col - list.start_col),
        };
        self.check_coords(index, target.end_row, target.end_col)?;
        let sheet = &self.wb.sheets[index];
        let mut cells = sheet
            .cells
            .scan_range((target.start_row, 0)..=(target.end_row, u32::MAX));
        let is_filled = cells.any(|(&(row, col), cell)| {
            target.contains(row, col)
                && (cell.formula.is_some() || !matches!(cell.value, CellValue::Empty))
        });
        let is_taken = taken
            .into_iter()
            .any(|range| ranges_intersect(range, target));
        let mut hidden = target.start_row..=target.end_row;
        if is_taken || is_filled || hidden.any(|row| sheet.filtered_out(row)) {
            return Err(refuse(TARGET_MESSAGE));
        }
        Ok(target)
    }
}
