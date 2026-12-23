// SPDX-License-Identifier: MPL-2.0
//! Replace what a search finds: in one cell, a sheet or the whole workbook.
use super::*;
use crate::formula::parse_formula;
use crate::model::{FindMatcher, FindOptions, RichTextRun};
use std::ops::Range;

/// The most text that one command writes.
const MAX_REPLACED_BYTES: usize = 64 * 1024 * 1024;

/// Where a command replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceIn {
    /// One cell of a sheet.
    Cell(usize, u32, u32),
    Sheet(usize),
    /// Every sheet that is not hidden.
    Workbook,
}

/// What a command did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReplaceReport {
    pub cells: usize,
    /// Cells that were found and left as they are: the text is in the result of a formula
    /// or only in the format of a number, or the formula would no longer be one.
    pub left: usize,
}

enum Change {
    Cell(Cell),
    /// The text of a table header, which names a column.
    Header(usize, String),
}

type Planned = ((usize, u32, u32), Change);

fn replaced(text: &str, found: &[Range<usize>], with: &str) -> String {
    let removed: usize = found.iter().map(|r| r.len()).sum();
    let mut out = String::with_capacity(text.len() - removed + found.len() * with.len());
    let mut from = 0;
    for range in found {
        out.push_str(&text[from..range.start]);
        out.push_str(with);
        from = range.end;
    }
    out.push_str(&text[from..]);
    out
}

/// Replace in a text of several fonts. The new text has the font where the old one began.
fn replaced_runs(runs: &[RichTextRun], found: &[Range<usize>], with: &str) -> Vec<RichTextRun> {
    let mut start = 0;
    let mut out = Vec::with_capacity(runs.len());
    for run in runs {
        let end = start + run.text.len();
        let mut text = String::new();
        let mut from = start;
        for range in found.iter().filter(|r| r.start < end && r.end > start) {
            let begins = range.start.max(start);
            text.push_str(&run.text[from - start..begins - start]);
            if range.start >= start {
                text.push_str(with);
            }
            from = range.end.min(end);
        }
        text.push_str(&run.text[from - start..]);
        if !text.is_empty() {
            out.push(RichTextRun {
                text: text.into(),
                font: run.font.clone(),
            });
        }
        start = end;
    }
    out
}

impl EditSession {
    /// Replace every place of `query` with `with`, in one undo step. Rows that a filter
    /// hides are not changed. If one text would become too long, nothing changes at all.
    pub fn replace(
        &mut self,
        query: &str,
        with: &str,
        options: FindOptions,
        place: ReplaceIn,
    ) -> Result<ReplaceReport> {
        self.ensure_editable()?;
        let mut matcher = FindMatcher::with(query, options);
        let mut report = ReplaceReport::default();
        let mut plan: Vec<Planned> = Vec::new();
        let mut written = 0;
        let sheets = match place {
            ReplaceIn::Cell(sheet, row, col) => {
                self.check_coords(sheet, row, col)?;
                sheet..sheet + 1
            }
            ReplaceIn::Sheet(sheet) => {
                self.check_coords(sheet, 0, 0)?;
                sheet..sheet + 1
            }
            ReplaceIn::Workbook => 0..self.wb.sheets.len(),
        };
        for index in sheets {
            let sheet = &self.wb.sheets[index];
            if place == ReplaceIn::Workbook && !sheet.is_visible() {
                continue;
            }
            let cells = match place {
                ReplaceIn::Cell(_, row, col) => sheet.cells.range((row, col)..=(row, col)),
                _ => sheet.cells.range(..),
            };
            let arrays: Vec<MergedRange> = sheet
                .cells
                .values()
                .filter(|cell| cell.formula.is_some())
                .filter_map(|cell| cell.array_range)
                .filter(|range| {
                    (range.start_row, range.start_col) != (range.end_row, range.end_col)
                })
                .collect();
            for (&(row, col), cell) in cells {
                if sheet.filtered_out(row) || !matcher.cell_matches(cell, &self.wb) {
                    continue;
                }
                let is_result =
                    cell.formula.is_none() && arrays.iter().any(|range| range.contains(row, col));
                let change = if is_result {
                    None
                } else {
                    self.replace_in(cell, &matcher, with, options)
                };
                let Some(mut change) = change else {
                    report.left += 1;
                    continue;
                };
                if change.fixed_array().is_none() {
                    change.array_range = None;
                    change.spill = self.spill_of((index, row, col), change.formula.as_deref());
                }
                let text = match (&change.formula, &change.value) {
                    (Some(formula), _) => formula.len(),
                    (None, CellValue::Text(text)) => text.len(),
                    (None, value) => value.to_plain_string().len(),
                };
                written += text;
                if text > MAX_CELL_TEXT_CHARS
                    && self.wb.input_text(&change).chars().count() > MAX_CELL_TEXT_CHARS
                    || written > MAX_REPLACED_BYTES
                {
                    return Err(JadawelError::SecurityLimit(
                        "cell text exceeds maximum character limit".to_string(),
                    ));
                }
                check_length(&change)?;
                let header = sheet
                    .tables
                    .iter()
                    .position(|t| t.is_header_row(row) && t.column_index_for_col(col).is_some());
                let change = match header {
                    Some(table) => {
                        // A name of a column is a text, whatever it looks like.
                        let text = cell.value.to_plain_string();
                        let text = replaced(&text, &matcher.ranges(&text), with);
                        Change::Header(table, format!("'{text}"))
                    }
                    None => Change::Cell(change),
                };
                report.cells += 1;
                plan.push(((index, row, col), change));
            }
        }
        let Some(&((sheet, row, col), _)) = plan.first() else {
            return Ok(report);
        };
        let rows: BTreeSet<(usize, u32)> = plan.iter().map(|((s, r, _), _)| (*s, *r)).collect();
        let projection = ArrayBudgetProjection::SetCell {
            sheet,
            row,
            col,
            removes_cell: false,
            adds_cell: false,
        };
        self.run_recalc_transaction(projection, |wb| {
            let mut headers = Vec::new();
            for ((sheet, row, col), change) in plan {
                match change {
                    Change::Cell(cell) => {
                        wb.sheets[sheet].set_cell(row, col, cell);
                    }
                    Change::Header(table, text) => headers.push((sheet, table, row, col, text)),
                }
            }
            // The new names go to the formulas that were just replaced, too.
            for (sheet, table, row, col, text) in headers {
                rename_table_header(wb, sheet, table, row, col, &text);
            }
        })?;
        for (sheet, row) in rows {
            let wraps = |cell: &Cell| self.wb.style(cell.style_id).alignment.wrap_text;
            let own = &self.wb.sheets[sheet];
            let cells = own.cells.range((row, 0)..=(row, u32::MAX));
            if own.rows.get(&row).is_some_and(|spec| spec.fitted)
                || cells.into_iter().any(|(_, cell)| wraps(cell))
            {
                self.refit_rows(sheet, row..=row);
            }
        }
        Ok(report)
    }

    /// The cell with its text replaced, or `None` when the text is not one that is typed.
    fn replace_in(
        &self,
        cell: &Cell,
        matcher: &FindMatcher,
        with: &str,
        options: FindOptions,
    ) -> Option<Cell> {
        if cell.formula.is_some() && !options.formulas {
            return None;
        }
        let old = self.wb.input_text(cell);
        let found = matcher.ranges(&old);
        if found.is_empty() {
            return None;
        }
        let new = replaced(&old, &found, with);
        let valid = |formula: &str| parse_formula(formula, self.eval_limits.max_depth).is_ok();
        let formula = |text: &str| {
            let formula = text.strip_prefix('=')?.trim();
            (!formula.is_empty()).then(|| Arc::<str>::from(formula))
        };
        let style = self.wb.style(cell.style_id);
        let is_text = matches!(cell.value, CellValue::Text(_) | CellValue::RichText(_));
        // Text that looks like something else, and was kept as text, stays text.
        let literal = cell.formula.is_none()
            && is_text
            && (style.quote_prefix
                || self.wb.format_code_for(cell.style_id) == Some("@")
                || text_needs_quote_prefix(&old));
        if !literal {
            if let Some(formula) = formula(&new) {
                let was_valid = cell.formula.as_deref().is_none_or(valid);
                if was_valid && !valid(&formula) {
                    return None;
                }
                return Some(Cell {
                    value: CellValue::Empty,
                    formula: Some(formula),
                    ..cell.clone()
                });
            }
            if cell.formula.is_some() && cell.fixed_array().is_some() {
                // The other cells of the array would be left without their formula.
                return None;
            }
        }
        let value = match &cell.value {
            _ if new.is_empty() => CellValue::Empty,
            CellValue::RichText(runs) if cell.formula.is_none() => {
                let runs = replaced_runs(runs, &found, with);
                match typed_value(&self.wb, cell.style_id, &new) {
                    CellValue::Text(_) => CellValue::RichText(runs.into()),
                    _ if literal => CellValue::RichText(runs.into()),
                    typed => typed,
                }
            }
            _ if literal => CellValue::text(new),
            _ => typed_value(&self.wb, cell.style_id, &new),
        };
        Some(Cell {
            value,
            formula: None,
            ..cell.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> RichTextRun {
        RichTextRun {
            text: text.into(),
            font: None,
        }
    }

    #[test]
    fn runs_keep_their_fonts() {
        let runs = [run("one "), run("two"), run(" three")];
        let text: String = runs.iter().map(|r| r.text.as_ref()).collect();
        let check = |query: &str, with: &str| {
            let found = FindMatcher::with(query, FindOptions::default()).ranges(&text);
            let out = replaced_runs(&runs, &found, with);
            let joined: String = out.iter().map(|r| r.text.as_ref()).collect();
            assert_eq!(joined, replaced(&text, &found, with));
            out.iter().map(|r| r.text.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(check("two", "2"), ["one ", "2", " three"]);
        assert_eq!(check("e two t", "-"), ["on-", "hree"]);
        assert_eq!(check("two", ""), ["one ", " three"]);
        assert_eq!(check("e", "E"), ["onE ", "two", " thrEE"]);
    }
}
