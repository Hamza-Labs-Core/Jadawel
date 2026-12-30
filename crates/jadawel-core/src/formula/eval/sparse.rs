// SPDX-License-Identifier: MPL-2.0
//! Ranges that are much larger than what is in them: how far they are used, and the cells of
//! one row or column that are not blank, without a list of all the others.
use super::arrays::Source;
use super::lookup::Attempt;
use super::*;
use crate::model::Sheet;

/// One row or column that a function looks in.
pub(super) struct List {
    held: Held,
    down: bool,
    /// The cells, or the values of a block that are kept.
    pub(super) len: usize,
    /// The last value of a block stands for others.
    pub(super) is_cut: bool,
    pub(super) is_block: bool,
}

enum Held {
    Cells(RangeKey),
    /// The values with their places, in this order. Blank ones are left out.
    Kept(Vec<(usize, CellValue)>),
}

/// What is left of a [`List`] to look at, from the start or from the end.
pub(super) struct Walk {
    start: usize,
    end: usize,
    back: bool,
}

impl List {
    /// `None` for several rows and columns.
    pub(super) fn of(from: Source) -> Option<Self> {
        let (rows, cols) = from.size();
        let down = cols == 1;
        if !down && rows != 1 {
            return None;
        }
        Some(match from {
            Source::Cells(range) => Self {
                held: Held::Cells(range),
                down,
                len: rows.max(cols),
                is_cut: false,
                is_block: false,
            },
            Source::Block(grid) => Self {
                down,
                len: grid.cells.len(),
                is_cut: grid.is_cut(),
                is_block: true,
                held: Held::Kept(
                    grid.cells
                        .into_iter()
                        .enumerate()
                        .filter(|(_, value)| !value.is_empty())
                        .collect(),
                ),
            },
        })
    }

    pub(super) fn walk(&self, back: bool) -> Walk {
        let end = match &self.held {
            Held::Cells(_) => self.len,
            Held::Kept(values) => values.len(),
        };
        Walk {
            start: 0,
            end,
            back,
        }
    }

    /// The first `count` cells of it.
    fn first(&self, count: usize) -> Option<RangeKey> {
        let Held::Cells((sheet, r1, c1, r2, c2)) = self.held else {
            return None;
        };
        let more = u32::try_from(count.checked_sub(1)?).ok()?;
        Some(if self.down {
            (sheet, r1, c1, r2.min(r1.saturating_add(more)), c2)
        } else {
            (sheet, r1, c1, r2, c2.min(c1.saturating_add(more)))
        })
    }
}

impl EvalCtx<'_, '_> {
    /// One row or column to search, all of which counts as read. `many` searches need its
    /// values more than once.
    pub(super) fn list(&mut self, wb: &Workbook, from: Source, many: bool) -> Attempt<List> {
        let list = List::of(from).ok_or(CellError::Value)?;
        self.reads_first(&list, list.len);
        if !many || matches!(list.held, Held::Kept(_)) {
            return Ok(list);
        }
        let mut values = Vec::new();
        let mut walk = list.walk(false);
        while let Some(value) = self.next_in(wb, &list, &mut walk)? {
            if values.len() >= self.limits.max_range_elements {
                return Err(self.hit_limit());
            }
            values.push(value);
        }
        tracing::trace!(cells = list.len, values = values.len(), "kept a list");
        Ok(List {
            held: Held::Kept(values),
            ..list
        })
    }

    /// Take note of the first cells of a list, blank or not.
    pub(super) fn reads_first(&mut self, list: &List, count: usize) {
        if let Some(range) = list.first(count) {
            self.reads_range(range);
        }
    }

    /// The next value that is not blank, and where it is in the list.
    pub(super) fn next_in(
        &mut self,
        wb: &Workbook,
        list: &List,
        walk: &mut Walk,
    ) -> Attempt<Option<(usize, CellValue)>> {
        let (s, r1, c1) = match &list.held {
            Held::Cells((s, r1, c1, ..)) => (*s, *r1, *c1),
            Held::Kept(values) => {
                if walk.start >= walk.end {
                    return Ok(None);
                }
                let index = if walk.back {
                    walk.end -= 1;
                    walk.end
                } else {
                    walk.start += 1;
                    walk.start - 1
                };
                return match self.charge_work(1) {
                    Some(error) => Err(error),
                    None => Ok(values.get(index).cloned()),
                };
            }
        };
        let Some(sheet) = wb.sheets.get(s) else {
            return Ok(None);
        };
        let place = |index: usize| match list.down {
            true => (r1 + index as u32, c1),
            false => (r1, c1 + index as u32),
        };
        while walk.start < walk.end {
            if let Some(error) = self.tick_skip() {
                return Err(error);
            }
            let mut stored = sheet
                .cells
                .scan_range(place(walk.start)..=place(walk.end - 1));
            let next = if walk.back {
                stored.next_back()
            } else {
                stored.next()
            };
            let Some((&(row, col), cell)) = next else {
                walk.start = walk.end;
                break;
            };
            let more = if list.down { row - r1 } else { col - c1 };
            let index = more as usize;
            // Between two cells of a column there are those of the others. This is the next
            // one of them, so all rows up to it have nothing in this column.
            if list.down && col != c1 {
                match (walk.back, col < c1) {
                    (false, true) => walk.start = index,
                    (false, false) => walk.start = index + 1,
                    (true, true) => walk.end = index,
                    (true, false) => walk.end = index + 1,
                }
                continue;
            }
            if walk.back {
                walk.end = index;
            } else {
                walk.start = index + 1;
            }
            let value = if self.circular.contains(&(s, row, col)) {
                CellValue::Error(CellError::Circular)
            } else {
                cell.value.clone()
            };
            if value.is_empty() {
                continue;
            }
            return match self.charge_work(1) {
                Some(error) => Err(error),
                None => Ok(Some((index, value))),
            };
        }
        Ok(None)
    }

    /// The value in one place of a list.
    pub(super) fn value_in(&mut self, wb: &Workbook, list: &List, index: usize) -> CellValue {
        match &list.held {
            Held::Cells((s, r1, c1, ..)) => {
                let place = if list.down {
                    (r1 + index as u32, *c1)
                } else {
                    (*r1, c1 + index as u32)
                };
                self.cell(wb, *s, place)
            }
            Held::Kept(values) => values
                .binary_search_by_key(&index, |&(place, _)| place)
                .map_or(CellValue::Empty, |found| values[found].1.clone()),
        }
    }

    /// Where to stop reading a range that reaches the edge of the sheet: one after the last
    /// cell that is in it.
    pub(super) fn used_range_end(&mut self, wb: &Workbook, range: RangeKey) -> (u32, u32) {
        let (s, r1, c1, r2, c2) = range;
        let (all_rows, all_cols) = (r2 + 1 >= MAX_EXCEL_ROWS, c2 + 1 >= MAX_EXCEL_COLS);
        let Some(sheet) = wb
            .sheets
            .get(s)
            .filter(|_| r1 <= r2 && c1 <= c2 && (all_rows || all_cols))
        else {
            return (r2, c2);
        };
        let end_row = match all_rows {
            false => r2,
            true if c1 == 0 && all_cols => sheet.max_row.saturating_add(1).clamp(r1, r2),
            true => self
                .last_row(sheet, range)
                .map_or(r1, |row| row.saturating_add(1).min(r2)),
        };
        let end_col = match all_cols {
            false => c2,
            true if r1 == 0 && all_rows => sheet.max_col.saturating_add(1).clamp(c1, c2),
            true => self
                .last_col(sheet, (s, r1, c1, end_row, c2))
                .map_or(c1, |col| col.saturating_add(1).min(c2)),
        };
        (end_row, end_col)
    }

    /// The last row with a cell in these columns.
    fn last_row(&mut self, sheet: &Sheet, (_, r1, c1, r2, c2): RangeKey) -> Option<u32> {
        let mut end = r2;
        while end >= r1 {
            let (&(row, col), _) = sheet.cells.scan_range((r1, c1)..=(end, c2)).next_back()?;
            if (c1..=c2).contains(&col) {
                return Some(row);
            }
            if self.tick_skip().is_some() {
                return None;
            }
            // The last cell of its row is to the right of them, or all of its row is to the
            // left.
            end = if col > c2 { row } else { row.checked_sub(1)? };
        }
        None
    }

    /// The last column with a cell in these rows.
    fn last_col(&mut self, sheet: &Sheet, (_, r1, c1, r2, c2): RangeKey) -> Option<u32> {
        let mut last = None;
        let mut start = r1;
        while start <= r2 {
            let Some((&(row, col), _)) = sheet.cells.scan_range((start, c1)..=(r2, c2)).next()
            else {
                break;
            };
            if self.tick_skip().is_some() {
                break;
            }
            if col < c1 {
                start = row;
                continue;
            }
            let mut of_row = sheet.cells.scan_range((row, c1)..=(row, c2));
            last = last.max(of_row.next_back().map(|(&(_, col), _)| col));
            start = row + 1;
        }
        last
    }
}

/// The same for the rows and columns of a range, whatever is in them: one after the last
/// cell of the sheet.
pub(super) fn used_sheet_end(
    wb: &Workbook,
    sheet: usize,
    end_row: u32,
    end_col: u32,
) -> (u32, u32) {
    let Some(sheet) = wb.sheets.get(sheet) else {
        return (end_row, end_col);
    };
    let end = |end: u32, limit: u32, used: u32| match end + 1 < limit {
        true => end,
        false => end.min(used.saturating_add(1)),
    };
    (
        end(end_row, MAX_EXCEL_ROWS, sheet.max_row),
        end(end_col, MAX_EXCEL_COLS, sheet.max_col),
    )
}
