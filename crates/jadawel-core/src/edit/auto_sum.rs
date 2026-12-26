// SPDX-License-Identifier: MPL-2.0
//! AutoSum: finds the numbers that a cell or a selection is about, and adds them up.
use super::tables::TableSetup;
use super::*;
use crate::formula::{reference_text, references};
use crate::numfmt::is_calendar_date;

pub const NO_NUMBERS_MESSAGE: &str = "There are no numbers here to add up.";
pub const TOTAL_SPACE_MESSAGE: &str = "The cells for the totals are not empty.";
pub const HAS_TOTALS_MESSAGE: &str = "These cells have totals already. Select only the numbers.";
pub const TOO_MANY_TOTALS_MESSAGE: &str =
    "Too many cells are selected. AutoSum takes up to 250,000 at once.";
pub const DATES_MESSAGE: &str =
    "There are dates between the numbers. Select only the numbers that belong together.";
pub const PARTLY_TABLE_MESSAGE: &str =
    "The selection goes beyond the table. Select only cells of the table.";
pub const IN_TABLE_MESSAGE: &str =
    "A total cannot stand between the rows of a table. Its place is the total row.";
pub const HIDDEN_TOTALS_MESSAGE: &str = "The cells for the totals are hidden. Show them first.";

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
    /// The table above gets a row for totals, with a sum in these columns of the sheet.
    TableTotal { table: u32, columns: Vec<u32> },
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
    /// A day or a month. It ends the numbers.
    Date,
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
                    true => Content::Date,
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

    /// What is added up of a line of a selection: the numbers, up to a date. Without numbers
    /// there is nothing.
    fn part(&self, line: MergedRange, axis: Axis) -> Result<Option<MergedRange>> {
        let mut found: Option<MergedRange> = None;
        let mut now: Option<MergedRange> = None;
        let mut has_numbers = false;
        for (row, col) in cells_of(line) {
            match self.content(row, col, axis) {
                Content::Total => return Err(refuse(HAS_TOTALS_MESSAGE)),
                Content::Date => {
                    now = None;
                    has_numbers = false;
                    continue;
                }
                Content::Number => {
                    // There are numbers before the date too.
                    if !has_numbers && found.is_some() {
                        return Err(refuse(DATES_MESSAGE));
                    }
                    has_numbers = true;
                }
                Content::Empty | Content::Other => {}
            }
            let part = now.get_or_insert(MergedRange::clamped(row, col, row, col));
            (part.end_row, part.end_col) = (row, col);
            if has_numbers {
                found = Some(*part);
            }
        }
        Ok(found)
    }

    /// Totals for cells under a list or beside it, which are empty.
    fn totals_beside(&self, area: MergedRange) -> Vec<(u32, u32, MergedRange)> {
        let (top, first) = (area.start_row, area.start_col);
        let below = || {
            let totals = (first..=area.end_col).filter_map(|col| {
                let numbers = self.numbers_before(top, col, Axis::Column, true)?;
                Some((top, col, numbers))
            });
            totals.collect::<Vec<_>>()
        };
        // Only in the first column. The next one would add up the same numbers again.
        let beside = || {
            let rows = (top..=area.end_row).filter(|&row| !self.sheet.filtered_out(row));
            let totals = rows.filter_map(|row| {
                let numbers = self.numbers_before(row, first, Axis::Row, true)?;
                Some((row, first, numbers))
            });
            totals.collect::<Vec<_>>()
        };
        let is_line = top == area.end_row;
        let totals = if is_line { below() } else { beside() };
        match (totals.is_empty(), is_line) {
            (false, _) => totals,
            (true, true) => beside(),
            (true, false) => below(),
        }
    }

    /// Totals for a selection of several cells.
    fn totals_of(&self, area: MergedRange) -> Result<Vec<(u32, u32, MergedRange)>> {
        let MergedRange {
            start_row: top,
            start_col: first,
            end_row: bottom,
            end_col: last,
        } = area;
        if self.is_blank(area) {
            return Ok(self.totals_beside(area));
        }
        let mut found = Vec::new();
        let has_col = last > first && self.is_blank(MergedRange::clamped(top, last, bottom, last));
        // An empty row of a table is one of its data, and no place for a total.
        let has_row = bottom > top
            && self.is_blank(MergedRange::clamped(bottom, first, bottom, last))
            && !(first..=last).any(|col| self.table_with(bottom, col).is_some());
        let data_bottom = if has_row { bottom - 1 } else { bottom };
        let data_last = if has_col { last - 1 } else { last };
        let is_row = top == bottom && last > first;
        if has_col || is_row {
            let col = if has_col { last } else { last + 1 };
            for row in top..=data_bottom {
                let line = MergedRange::clamped(row, first, row, data_last);
                // Nobody sees what is written in a row that a filter hides.
                if self.sheet.filtered_out(row) {
                    continue;
                }
                let part = self.part(line, Axis::Row)?;
                found.extend(part.map(|cells| (row, col, cells)));
            }
        }
        if has_row || !(has_col || is_row) {
            let row = if has_row { bottom } else { bottom + 1 };
            // The totals of the rows are added up too.
            let is_corner = |col: u32| has_col && col == last && !found.is_empty();
            let mut below = Vec::new();
            for col in first..=last {
                let line = MergedRange::clamped(top, col, data_bottom, col);
                let part = if is_corner(col) {
                    Some(line)
                } else {
                    self.part(line, Axis::Column)?
                };
                below.extend(part.map(|cells| (row, col, cells)));
            }
            found.extend(below);
        }
        Ok(found)
    }

    /// The table that has this cell among its data or in its header.
    fn table_with(&self, row: u32, col: u32) -> Option<usize> {
        let mut tables = self.sheet.tables.iter();
        tables.position(|table| table.range.contains(row, col) && !table.is_total_row(row))
    }

    /// Whether there are numbers or dates in the data of a column of a table, other than
    /// totals of rows. A new total of a row would be added up with them.
    fn has_numbers(&self, table: &Table, col: u32) -> bool {
        let rows = table.data_row_bounds().into_iter();
        let mut data = rows.flat_map(|(a, b)| a..=b);
        data.any(|row| {
            let content = self.content(row, col, Axis::Column);
            !matches!(content, Content::Empty | Content::Other)
                && self.content(row, col, Axis::Row) != Content::Total
        })
    }

    /// Whether the total row of a table can add up a column. It takes all of the column, so
    /// there can be no dates in it.
    fn adds_up(&self, table: &Table, col: u32) -> Result<bool> {
        let (mut has_numbers, mut has_dates) = (false, false);
        for row in table.data_row_bounds().into_iter().flat_map(|(a, b)| a..=b) {
            match self.content(row, col, Axis::Column) {
                Content::Number | Content::Total => has_numbers = true,
                Content::Date => has_dates = true,
                Content::Empty | Content::Other => {}
            }
        }
        if has_numbers && has_dates {
            return Err(refuse(DATES_MESSAGE));
        }
        Ok(has_numbers)
    }

    /// The total row of the table that these totals are for, if they are for one. They stand
    /// right under it, where it would take them for its data, or in its last row.
    fn table_total(&self, totals: &[(u32, u32, MergedRange)]) -> Result<Option<AutoSum>> {
        let page = self.sheet;
        let mut tables = Vec::with_capacity(totals.len());
        // The column that totals of rows were found to fit in. It is looked at once.
        let mut free = None;
        for &(row, col, cells) in totals {
            if cells.start_col != col {
                let inside = self.table_with(row, col).map(|index| (index, col));
                if let Some((index, _)) = inside.filter(|_| inside != free) {
                    if self.has_numbers(&page.tables[index], col) {
                        return Err(refuse(IN_TABLE_MESSAGE));
                    }
                    free = inside;
                }
                tables.push(None);
                continue;
            }
            let Some(inside) = self.table_with(row, col) else {
                tables.push(table_to_extend(page, row, col));
                continue;
            };
            let has_room = row == page.tables[inside].range.end_row
                && self.content(row, col, Axis::Column) == Content::Empty
                && table_to_extend(page, row + 1, col) == Some(inside);
            if !has_room {
                return Err(refuse(IN_TABLE_MESSAGE));
            }
            tables.push(Some(inside));
        }
        let Some(index) = tables.iter().copied().flatten().next() else {
            return Ok(None);
        };
        if tables.iter().any(|one| *one != Some(index)) {
            return Err(refuse(PARTLY_TABLE_MESSAGE));
        }
        let table = &page.tables[index];
        let mut columns = Vec::new();
        for &(_, col, _) in totals {
            if self.adds_up(table, col)? {
                columns.push(col);
            }
        }
        Ok(Some(AutoSum::TableTotal {
            table: table.id,
            columns,
        }))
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
    let is_one = (row, col) == (area.end_row, area.end_col) || page.merged_cells.contains(&area);
    if is_one {
        let is_empty = finder.content(row, col, Axis::Column) == Content::Empty;
        if let Some(index) = table_to_extend(page, row, col).filter(|_| is_empty) {
            let table = &page.tables[index];
            let has_numbers = finder.adds_up(table, col)?;
            return Ok(AutoSum::TableTotal {
                table: table.id,
                columns: has_numbers.then_some(col).into_iter().collect(),
            });
        }
        let cells = match finder.table_with(row, col) {
            // The numbers above it are other data of the same column.
            Some(_) => finder.numbers_before(row, col, Axis::Row, false),
            None => finder.before(row, col),
        };
        let is_comma = wb.region.has_decimal_comma == Some(true);
        let start = start(page, cells, is_comma);
        return Ok(AutoSum::Open { start, cells });
    }
    let area = used_part(page, area);
    let count = u64::from(area.end_row - row + 1) * u64::from(area.end_col - col + 1);
    if count > MAX_RANGE_EDIT_CELLS as u64 {
        return Err(refuse(TOO_MANY_TOTALS_MESSAGE));
    }
    let totals = finder.totals_of(area)?;
    if totals.is_empty() {
        return Err(refuse(NO_NUMBERS_MESSAGE));
    }
    if let Some(total) = finder.table_total(&totals)? {
        return Ok(total);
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
    let is_hidden = |&(row, col, cells): &(u32, u32, MergedRange)| {
        page.is_col_hidden(col)
            || (cells.start_col == col && (page.filtered_out(row) || page.is_row_hidden(row)))
    };
    if totals.iter().any(is_hidden) {
        return Err(refuse(HIDDEN_TOTALS_MESSAGE));
    }
    Ok(AutoSum::Fill(totals))
}

/// `SUM(`, or a function that leaves out what a filter hides.
fn start(sheet: &Sheet, cells: Option<MergedRange>, is_comma: bool) -> String {
    let is_filtered = cells.is_some_and(|cells| {
        cells.end_row > cells.start_row
            && (cells.start_row..=cells.end_row).any(|row| sheet.filtered_out(row))
    });
    match (is_filtered, is_comma) {
        (false, _) => "SUM(".into(),
        (true, true) => "SUBTOTAL(9;".into(),
        (true, false) => "SUBTOTAL(9,".into(),
    }
}

/// The number format that a total of these cells gets: the one of their first number, if its
/// own cell has none.
fn format_for(
    wb: &Workbook,
    sheet: &Sheet,
    (row, col): (u32, u32),
    area: MergedRange,
) -> Option<Arc<str>> {
    let is_general = |code: &str| code.eq_ignore_ascii_case("General");
    let own = wb.format_code_for(format::base_style(wb, sheet, row, col));
    let is_plain = own.is_none_or(is_general);
    if !is_plain {
        return None;
    }
    // Only cells that are there: the area can be whole columns.
    let first = (area.start_row, area.start_col);
    let mut cells = sheet.cells.range(first..=(area.end_row, area.end_col));
    let (_, number) = cells.find(|(&(_, col), cell)| {
        // The totals that were written just now have no value yet.
        let is_new = cell.formula.is_some() && cell.value.is_empty();
        let is_number = is_new || matches!(cell.value, CellValue::Number(_));
        (area.start_col..=area.end_col).contains(&col) && is_number
    })?;
    let code = wb.format_code_for(number.style_id)?;
    // A formula in a cell for text would be a text.
    let is_usable = !is_general(code) && code.trim() != "@" && number_format_is_valid(code);
    is_usable.then(|| code.into())
}

impl EditSession {
    /// Write the totals that [`auto_sum`] found, in one step. They look like the numbers that
    /// they add up. No table takes them for its data.
    pub fn write_totals(&mut self, sheet: usize, totals: &[(u32, u32, MergedRange)]) -> Result<()> {
        self.ensure_editable()?;
        for &(row, col, _) in totals {
            self.check_coords(sheet, row, col)?;
        }
        let cells = totals.iter();
        let cells = cells.map(|&(row, col, _)| MergedRange::clamped(row, col, row, col));
        self.check_content_edits(sheet, &cells.collect::<Vec<_>>())?;
        let page = &self.wb.sheets[sheet];
        let is_new = |&&(row, col, _): &&(u32, u32, MergedRange)| page.get_cell(row, col).is_none();
        if self.total_cells() + totals.iter().filter(is_new).count() > MAX_EDIT_WORKBOOK_CELLS {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".into(),
            ));
        }
        let formats = self.wb.styles.len();
        self.as_one_step(|edit| {
            // All of them at once, because every edit works out the workbook again.
            edit.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
                let mut known: HashMap<(usize, Option<Arc<str>>), usize> = HashMap::new();
                for &(row, col, cells) in totals {
                    let page = &wb.sheets[sheet];
                    let formula = format!(
                        "{}{})",
                        start(page, Some(cells), false),
                        reference_text(cells)
                    );
                    let own = format::base_style(wb, page, row, col);
                    let format = format_for(wb, page, (row, col), cells);
                    let key = (own, format);
                    let style_id = match known.get(&key) {
                        Some(&id) => id,
                        None => {
                            let mut style = wb.style(own).clone();
                            style.quote_prefix = false;
                            let patch = StylePatch {
                                num_fmt_code: key.1.clone().map(Some),
                                ..StylePatch::default()
                            };
                            patch.apply_to(&mut style);
                            let id = intern_style_in(wb, style);
                            known.insert(key, id);
                            id
                        }
                    };
                    let cell = Cell {
                        formula: Some(Arc::from(formula)),
                        style_id,
                        ..Cell::default()
                    };
                    wb.sheets[sheet].set_cell(row, col, cell);
                }
            })?;
            if edit.wb.styles.len() > formats && edit.wb.styles.len() > format::MAX_CELL_FORMATS {
                return Err(format::too_many_formats());
            }
            let rows = totals.iter().map(|&(row, ..)| row);
            let is_fitted = |row: &u32| {
                let spec = edit.wb.sheets[sheet].rows.get(row);
                spec.is_some_and(|spec| spec.fitted)
            };
            let fitted = rows.filter(is_fitted);
            let ends = fitted.fold(None, |ends: Option<(u32, u32)>, row| {
                let (first, last) = ends.unwrap_or((row, row));
                Some((first.min(row), last.max(row)))
            });
            if let Some((first, last)) = ends {
                edit.refit_rows(sheet, first..=last);
            }
            Ok(())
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
            let page = &edit.wb.sheets[sheet];
            let format = cells.and_then(|cells| format_for(&edit.wb, page, (row, col), cells.area));
            if format.is_some() {
                let patch = StylePatch {
                    num_fmt_code: format.map(Some),
                    ..StylePatch::default()
                };
                edit.set_range_style(sheet, row, col, row, col, &patch)?;
            }
            // Under a table, a total is not a new row of its data.
            edit.put_input(sheet, row, col, raw, !is_total).map(drop)
        })
    }

    /// Give a table a row for totals. `label` stands in its first cell. These columns of the
    /// sheet get a sum. Without any, the last one gets a total.
    pub fn add_total_row(
        &mut self,
        sheet: usize,
        table: u32,
        columns: &[u32],
        label: &str,
    ) -> Result<()> {
        self.ensure_editable()?;
        let page = self.wb.sheets.get(sheet);
        let found = page.and_then(|page| page.table_by_id(table));
        let found = found.ok_or_else(|| refuse("Table not found."))?;
        let setup = TableSetup {
            total_row: true,
            total_label: label.into(),
            ..TableSetup::of(found)
        };
        self.as_one_step(|edit| edit.set_up(sheet, table, &setup, columns))
    }
}
