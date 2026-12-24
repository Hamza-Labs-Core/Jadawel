// SPDX-License-Identifier: MPL-2.0
//! AutoSum: finds the numbers that a cell or a selection is about, and adds them up.
use super::tables::TableSetup;
use super::*;
use crate::formula::{reference_text, references};
use crate::numfmt::is_calendar_date;

pub const NO_NUMBERS_MESSAGE: &str = "There are no numbers here to add up.";
pub const TOTAL_SPACE_MESSAGE: &str = "The cells for the totals are not empty.";
pub const HAS_TOTALS_MESSAGE: &str = "These cells have totals already. Select only the numbers.";
pub const TOO_MANY_TOTALS_MESSAGE: &str = "Too many columns or rows are selected.";

/// Every total is worked out with the whole sheet.
const MAX_TOTALS: usize = 500;

/// What AutoSum does with a selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoSum {
    /// A formula to look at before it is stored: this function, and these cells in it. Without
    /// cells nothing was found, and somebody has to pick them.
    Open {
        start: String,
        cells: Option<MergedRange>,
    },
    /// Totals for these cells, each with the numbers that it adds up.
    Fill(Vec<(u32, u32, MergedRange)>),
    /// The table above gets a row for totals.
    TableTotal(u32),
}

#[derive(Clone, Copy, PartialEq)]
enum Axis {
    /// The numbers are above each other.
    Column,
    Row,
}

#[derive(Clone, Copy, PartialEq)]
enum Content {
    Empty,
    Number,
    /// It adds up others in the same column or row.
    Total,
    Other,
}

struct Finder<'a> {
    wb: &'a Workbook,
    sheet: &'a Sheet,
}

impl Finder<'_> {
    fn content(&self, row: u32, col: u32, axis: Axis) -> Content {
        let Some(cell) = self.sheet.get_cell(row, col) else {
            return Content::Empty;
        };
        if let Some(formula) = cell.formula.as_deref() {
            if is_total(formula, row, col, axis) {
                return Content::Total;
            }
        }
        match &cell.value {
            CellValue::Empty if cell.formula.is_none() => Content::Empty,
            CellValue::Number(_) => {
                let code = self.wb.format_code_for(cell.style_id);
                match code.is_some_and(is_calendar_date) {
                    true => Content::Other,
                    false => Content::Number,
                }
            }
            // The total then shows the error too. Without it, it would be wrong.
            CellValue::Error(_) => Content::Number,
            _ => Content::Other,
        }
    }

    /// The numbers above a cell, or beside it, up to that cell. With `gaps` there can be empty
    /// cells between them and the cell.
    fn numbers_before(&self, row: u32, col: u32, axis: Axis, gaps: bool) -> Option<MergedRange> {
        let end = match axis {
            Axis::Column => row,
            Axis::Row => col,
        };
        let at = |index: u32| match axis {
            Axis::Column => self.content(index, col, axis),
            Axis::Row => self.content(row, index, axis),
        };
        let nearest = (0..end).rev().find(|&i| !gaps || at(i) != Content::Empty)?;
        let kind = at(nearest);
        if !matches!(kind, Content::Number | Content::Total) {
            return None;
        }
        // Earlier totals are added up with each other, and never with the numbers in them.
        let first = (0..=nearest).rev().take_while(|&i| at(i) == kind).last()?;
        Some(match axis {
            Axis::Column => MergedRange::clamped(first, col, end - 1, col),
            Axis::Row => MergedRange::clamped(row, first, row, end - 1),
        })
    }

    fn before(&self, row: u32, col: u32) -> Option<MergedRange> {
        let ways = [
            (Axis::Column, false),
            (Axis::Row, false),
            (Axis::Column, true),
            (Axis::Row, true),
        ];
        let mut found = ways.into_iter();
        found.find_map(|(axis, gaps)| self.numbers_before(row, col, axis, gaps))
    }

    fn is_blank(&self, area: MergedRange) -> bool {
        cells_of(area).all(|(row, col)| self.content(row, col, Axis::Column) == Content::Empty)
    }

    /// The total of a part of a selection, if there are numbers in it.
    fn total(&self, cells: MergedRange, axis: Axis) -> Result<bool> {
        let mut has_numbers = false;
        for (row, col) in cells_of(cells) {
            match self.content(row, col, axis) {
                Content::Total => return Err(refuse(HAS_TOTALS_MESSAGE)),
                Content::Number => has_numbers = true,
                _ => {}
            }
        }
        Ok(has_numbers)
    }

    /// Totals for a selection of several cells.
    fn totals_of(&self, area: MergedRange) -> Result<Vec<(u32, u32, MergedRange)>> {
        let MergedRange {
            start_row: top,
            start_col: first,
            end_row: bottom,
            end_col: last,
        } = area;
        let mut found = Vec::new();
        if self.is_blank(area) {
            // The cells under a list or beside it.
            for (row, col) in cells_of(area) {
                let axis = if top == bottom {
                    Axis::Column
                } else {
                    Axis::Row
                };
                let numbers = self.numbers_before(row, col, axis, true);
                found.extend(numbers.map(|numbers| (row, col, numbers)));
            }
            return Ok(found);
        }
        let has_col = last > first && self.is_blank(MergedRange::clamped(top, last, bottom, last));
        let has_row =
            bottom > top && self.is_blank(MergedRange::clamped(bottom, first, bottom, last));
        let data_bottom = if has_row { bottom - 1 } else { bottom };
        let data_last = if has_col { last - 1 } else { last };
        let is_row = top == bottom && last > first;
        if has_col || is_row {
            let col = if has_col { last } else { last + 1 };
            for row in top..=data_bottom {
                let cells = MergedRange::clamped(row, first, row, data_last);
                if self.total(cells, Axis::Row)? {
                    found.push((row, col, cells));
                }
            }
        }
        if has_row || !(has_col || is_row) {
            let row = if has_row { bottom } else { bottom + 1 };
            // The totals of the rows are added up too.
            let is_corner = |col: u32| has_col && col == last && !found.is_empty();
            let mut below = Vec::new();
            for col in first..=last {
                let cells = MergedRange::clamped(top, col, data_bottom, col);
                if is_corner(col) || self.total(cells, Axis::Column)? {
                    below.push((row, col, cells));
                }
            }
            found.extend(below);
        }
        Ok(found)
    }
}

fn cells_of(area: MergedRange) -> impl Iterator<Item = (u32, u32)> {
    let cols = area.start_col..=area.end_col;
    (area.start_row..=area.end_row).flat_map(move |row| cols.clone().map(move |col| (row, col)))
}

fn refuse(message: &str) -> JadawelError {
    JadawelError::MalformedContent(message.into())
}

/// Whether a formula is a `SUM` or `SUBTOTAL` of cells in its own column or row.
fn is_total(formula: &str, row: u32, col: u32, axis: Axis) -> bool {
    let name = formula.trim_start().split('(').next().unwrap_or_default();
    let name = name.trim();
    if !name.eq_ignore_ascii_case("SUM") && !name.eq_ignore_ascii_case("SUBTOTAL") {
        return false;
    }
    let cells = references(&format!("={formula}"));
    cells.iter().any(|one| {
        let area = one.area;
        one.sheet.is_none()
            && match axis {
                Axis::Column => (area.start_col, area.end_col) == (col, col),
                Axis::Row => (area.start_row, area.end_row) == (row, row),
            }
    }) || (axis == Axis::Column && name.eq_ignore_ascii_case("SUBTOTAL"))
}

/// What AutoSum would do with these cells. `area` is the selection, with all of a merged cell.
pub fn auto_sum(wb: &Workbook, sheet: usize, area: MergedRange) -> Result<AutoSum> {
    let page = wb.sheets.get(sheet).ok_or_else(|| refuse("No sheet."))?;
    let finder = Finder { wb, sheet: page };
    let (row, col) = (area.start_row, area.start_col);
    let below = |row: u32, col: u32| {
        table_to_extend(page, row, col).map(|index| AutoSum::TableTotal(page.tables[index].id))
    };
    let is_one = (row, col) == (area.end_row, area.end_col) || page.merged_cells.contains(&area);
    if is_one {
        let is_empty = finder.content(row, col, Axis::Column) == Content::Empty;
        if let Some(total) = below(row, col).filter(|_| is_empty) {
            return Ok(total);
        }
        let cells = finder.before(row, col);
        let start = start(wb, page, cells);
        return Ok(AutoSum::Open { start, cells });
    }
    let area = used_part(page, area);
    let count = u64::from(area.end_row - row + 1) * u64::from(area.end_col - col + 1);
    if count > MAX_RANGE_EDIT_CELLS as u64 {
        return Err(refuse(TOO_MANY_TOTALS_MESSAGE));
    }
    let totals = finder.totals_of(area)?;
    let Some(&(row, col, cells)) = totals.first() else {
        return Err(refuse(NO_NUMBERS_MESSAGE));
    };
    if cells.start_col == col {
        if let Some(total) = below(row, col) {
            return Ok(total);
        }
    }
    if totals.len() > MAX_TOTALS {
        return Err(refuse(TOO_MANY_TOTALS_MESSAGE));
    }
    let is_free = |&(row, col, _): &(u32, u32, MergedRange)| {
        let is_covered = page.merged_cells.iter().any(|merged| {
            merged.contains(row, col) && (merged.start_row, merged.start_col) != (row, col)
        });
        let fits = row < MAX_EXCEL_ROWS && col < MAX_EXCEL_COLS;
        fits && !is_covered && finder.content(row, col, Axis::Column) == Content::Empty
    };
    if !totals.iter().all(is_free) {
        return Err(refuse(TOTAL_SPACE_MESSAGE));
    }
    Ok(AutoSum::Fill(totals))
}

/// `SUM(`, or a function that leaves out what a filter hides.
fn start(wb: &Workbook, sheet: &Sheet, cells: Option<MergedRange>) -> String {
    let is_filtered = cells.is_some_and(|cells| {
        cells.end_row > cells.start_row
            && (cells.start_row..=cells.end_row).any(|row| sheet.filtered_out(row))
    });
    match (is_filtered, wb.region.has_decimal_comma) {
        (false, _) => "SUM(".into(),
        (true, Some(true)) => "SUBTOTAL(9;".into(),
        (true, _) => "SUBTOTAL(9,".into(),
    }
}

impl EditSession {
    /// Write the totals that [`auto_sum`] found, in one step. They look like the numbers that
    /// they add up.
    pub fn write_totals(&mut self, sheet: usize, totals: &[(u32, u32, MergedRange)]) -> Result<()> {
        self.ensure_editable()?;
        for &(row, col, _) in totals {
            self.check_coords(sheet, row, col)?;
        }
        // `for_each` alone makes no step of a single total, which can be a format and a formula.
        self.as_one_step(|edit| {
            edit.for_each(totals, |edit, (row, col, cells)| {
                let page = &edit.wb.sheets[sheet];
                let start = start(&edit.wb, page, Some(cells));
                let formula = format!("={start}{})", reference_text(cells));
                edit.format_like(sheet, row, col, cells)?;
                edit.set_cell_input(sheet, row, col, &formula).map(drop)
            })
        })
    }

    /// Store a formula that AutoSum opened in a cell, in one step. As long as it is still a
    /// total, it looks like the numbers that it adds up.
    pub fn set_total_input(&mut self, sheet: usize, row: u32, col: u32, raw: &str) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet, row, col)?;
        let name = raw.trim_start_matches('=').split('(').next();
        let name = name.unwrap_or_default().trim();
        let is_total = raw.starts_with('=')
            && (name.eq_ignore_ascii_case("SUM") || name.eq_ignore_ascii_case("SUBTOTAL"));
        let cells = references(raw).into_iter().next();
        let cells = cells.filter(|one| is_total && one.sheet.is_none());
        self.as_one_step(|edit| {
            if let Some(cells) = cells {
                edit.format_like(sheet, row, col, cells.area)?;
            }
            edit.set_cell_input(sheet, row, col, raw).map(drop)
        })
    }

    /// Give a cell without a number format the one of the first number in an area.
    fn format_like(&mut self, sheet: usize, row: u32, col: u32, area: MergedRange) -> Result<()> {
        let page = &self.wb.sheets[sheet];
        let is_general = |code: &str| code.eq_ignore_ascii_case("General");
        let own = format::base_style(&self.wb, page, row, col);
        let is_plain = self.wb.format_code_for(own).is_none_or(is_general);
        if !is_plain {
            return Ok(());
        }
        // Only cells that are there: the area can be whole columns.
        let first = (area.start_row, area.start_col);
        let mut cells = page.cells.range(first..=(area.end_row, area.end_col));
        let number = cells.find(|(&(_, col), cell)| {
            (area.start_col..=area.end_col).contains(&col)
                && matches!(cell.value, CellValue::Number(_))
        });
        let format = number.and_then(|(_, cell)| self.wb.format_code_for(cell.style_id));
        let is_usable = |code: &&str| !is_general(code) && number_format_is_valid(code);
        let Some(format) = format.filter(is_usable) else {
            return Ok(());
        };
        let patch = StylePatch {
            num_fmt_code: Some(Some(format.into())),
            ..StylePatch::default()
        };
        self.set_range_style(sheet, row, col, row, col, &patch)
    }

    /// Give a table a row for totals. `label` stands in its first cell.
    pub fn add_total_row(&mut self, sheet: usize, table: u32, label: &str) -> Result<()> {
        let page = self.wb.sheets.get(sheet);
        let found = page.and_then(|page| page.table_by_id(table));
        let found = found.ok_or_else(|| refuse("Table not found."))?;
        let setup = TableSetup {
            total_row: true,
            total_label: label.into(),
            ..TableSetup::of(found)
        };
        self.change_table(sheet, table, &setup)
    }
}
