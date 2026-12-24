// SPDX-License-Identifier: MPL-2.0
//! `VLOOKUP`, `HLOOKUP`, `LOOKUP` and `MATCH`.
use super::arrays::{text_order, unknown, Source};
use super::*;

pub(super) type Attempt<T> = std::result::Result<T, CellError>;

/// One row or column to look in, as far as there is something in it.
struct Line {
    from: Source,
    down: bool,
    len: usize,
}

impl Line {
    fn of(wb: &Workbook, from: Source) -> Option<Self> {
        let (rows, cols) = from.size();
        let down = cols == 1;
        if !down && rows != 1 {
            return None;
        }
        let len = match &from {
            Source::Cells((_, r1, c1, r2, c2)) => {
                let (r2, c2) = used_end(wb, *r2, *c2);
                let (first, last) = if down { (*r1, r2) } else { (*c1, c2) };
                (last + 1).saturating_sub(first) as usize
            }
            Source::Block(grid) if down => grid.rows,
            Source::Block(grid) => grid.cols,
        };
        Some(Self { from, down, len })
    }
}

/// Which value counts if the one that is looked for is not there.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Near {
    Exact,
    /// The largest one below it, in a list from small to large.
    Below,
    /// The smallest one above it, in a list from large to small.
    Above,
}

/// One column of a table if `down`, or else one row.
fn edge(table: &Source, down: bool, index: usize) -> Source {
    match table {
        Source::Cells((sheet, r1, c1, r2, _)) if down => {
            let col = c1 + index as u32;
            Source::Cells((*sheet, *r1, col, *r2, col))
        }
        Source::Cells((sheet, r1, c1, _, c2)) => {
            let row = r1 + index as u32;
            Source::Cells((*sheet, row, *c1, row, *c2))
        }
        Source::Block(grid) if down => {
            let column = (0..grid.rows).map(|row| grid.repeated(row, index));
            Source::Block(Grid {
                more_rows: grid.more_rows,
                ..Grid::new(grid.rows, 1, column.collect())
            })
        }
        Source::Block(grid) => {
            let row = (0..grid.cols).map(|col| grid.repeated(index, col));
            Source::Block(Grid {
                more_cols: grid.more_cols,
                ..Grid::new(1, grid.cols, row.collect())
            })
        }
    }
}

impl EvalCtx<'_, '_> {
    pub(super) fn value(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<CellValue> {
        match self.eval_expr(wb, at.0, at.1, at.2, arg) {
            CellValue::Error(error) => Err(error),
            value => Ok(value),
        }
    }

    fn number(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<f64> {
        coerce_number(&self.value(wb, at, arg)?)
    }

    pub(super) fn cell(
        &mut self,
        wb: &Workbook,
        sheet: usize,
        (row, col): (u32, u32),
    ) -> CellValue {
        if self.circular.contains(&(sheet, row, col)) {
            return CellValue::Error(CellError::Circular);
        }
        self.reads((sheet, row, col));
        wb.sheets
            .get(sheet)
            .and_then(|sheet| sheet.get_cell(row, col))
            .map(|cell| cell.value.clone())
            .unwrap_or_default()
    }

    /// The cells that an argument refers to. One that has to be worked out first is not
    /// supported.
    pub(super) fn range_arg(
        &mut self,
        wb: &Workbook,
        sheet: usize,
        arg: &Expr,
    ) -> Option<RangeKey> {
        let range = self.resolve_range_bounds(wb, sheet, arg);
        let known = matches!(
            arg,
            Expr::RangeRef { .. }
                | Expr::CellRef { .. }
                | Expr::Spilled(_)
                | Expr::Error(_)
                | Expr::ExternalInert(_)
        );
        self.unsupported |= range.is_none() && !known;
        range
    }

    /// The cells or the block that a function looks in.
    fn table_arg(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<Source> {
        if let Expr::Array(grid) = arg {
            if let [CellValue::Error(error)] = grid.cells.as_slice() {
                return Err(*error);
            }
            return Ok(Source::Block((**grid).clone()));
        }
        if let Expr::Error(error) = arg {
            return Err(*error);
        }
        let range = self.range_arg(wb, at.0, arg).ok_or(CellError::Ref)?;
        Ok(Source::Cells(range))
    }

    /// One value of a list, a table or a block.
    fn entry(&mut self, wb: &Workbook, from: &Source, (row, col): (usize, usize)) -> CellValue {
        match from {
            Source::Cells((sheet, r1, c1, _, _)) => {
                self.cell(wb, *sheet, (r1 + row as u32, c1 + col as u32))
            }
            Source::Block(grid) => grid.repeated(row, col),
        }
    }

    /// [`compare_same_type`] with texts in the order that sorting gives them. The order of
    /// their characters is another one: there `é` comes after `z`, and `إ` after `أ`.
    pub(super) fn compare_keys(
        &mut self,
        a: &CellValue,
        b: &CellValue,
        texts: &impl Fn(&str, &str) -> std::cmp::Ordering,
    ) -> Option<i32> {
        let order = compare_same_type(a, b)?;
        if type_rank(a) != 2 {
            return Some(order);
        }
        let (a, b) = (a.to_plain_string(), b.to_plain_string());
        let sorted = texts(&a, &b);
        // Two spellings of one text, as only one of the two ways sees them.
        self.unsupported |= sorted.is_eq() != (order == 0);
        // Excel sorts as if hyphens and apostrophes were not there.
        const SKIPPED: [char; 2] = ['-', '\''];
        if sorted.is_ne() && (a.contains(SKIPPED) || b.contains(SKIPPED)) {
            self.unsupported |= sorted != texts(&a.replace(SKIPPED, ""), &b.replace(SKIPPED, ""));
        }
        Some(sorted as i32)
    }

    /// Where a value is in a list, as `VLOOKUP` and `MATCH` look for it.
    fn position(
        &mut self,
        wb: &Workbook,
        value: CellValue,
        line: &Line,
        near: Near,
    ) -> Attempt<Option<usize>> {
        let is_block = matches!(line.from, Source::Block(_));
        let is_cut = matches!(&line.from, Source::Block(grid) if grid.is_cut());
        self.unsupported |= unknown(&value);
        // A blank cell is looked for as 0, and is never found itself.
        let value = if value.is_empty() {
            CellValue::Number(0.)
        } else {
            value
        };
        let pattern = match &value {
            CellValue::Text(_) | CellValue::RichText(_) if near == Near::Exact => {
                let text = value.to_plain_string();
                if text.chars().nth(MAX_CRITERIA_CHARS).is_some() {
                    return Err(CellError::Value);
                }
                text.contains(['*', '?', '~']).then(|| {
                    let lower: String = lower_chars(&text).into_iter().collect();
                    parse_wildcard_pattern(&lower)
                })
            }
            _ => None,
        };
        let mut best: Option<(usize, CellValue)> = None;
        let texts = text_order();
        let mut passed = false;
        let mut is_there = false;
        let mut sorted = true;
        for index in 0..line.len {
            if let Some(error) = self.tick() {
                return Err(error);
            }
            let place = if line.down { (index, 0) } else { (0, index) };
            let key = self.entry(wb, &line.from, place);
            self.unsupported |= unknown(&key);
            if key.is_empty() {
                // In a block it can be a zero.
                self.unsupported |= is_block && values_equal(&key, &value);
                continue;
            }
            if near == Near::Exact {
                let found = match &pattern {
                    Some(pattern) => type_rank(&key) == 2 && self.is_like(pattern, &key)?,
                    None => values_equal(&key, &value),
                };
                if found {
                    return Ok(Some(index));
                }
                continue;
            }
            let Some(order) = self.compare_keys(&key, &value, &texts) else {
                continue;
            };
            let on_its_side = if near == Near::Below {
                order <= 0
            } else {
                order >= 0
            };
            if !on_its_side {
                passed = true;
                continue;
            }
            // Which one of many like it is not known.
            self.unsupported |= is_cut && index + 1 == line.len;
            // After the value itself, the list may not go back. Otherwise it may, so that a
            // number above all others finds the last one.
            sorted &= !passed && !(is_there && order != 0);
            is_there |= order == 0;
            if near == Near::Above {
                sorted &= !best.is_some_and(|(_, best)| values_equal(&best, &key));
            }
            best = Some((index, key));
        }
        // What Excel finds in a list that is not sorted depends on where it looks first.
        self.unsupported |= !sorted;
        Ok(best.map(|(index, _)| index))
    }

    pub(super) fn is_like(&mut self, pattern: &[PatternToken], value: &CellValue) -> Attempt<bool> {
        let text = lower_chars(&value.to_plain_string());
        let mut work = text.len() as u64;
        let hit = wildcard_match(pattern, &text, &mut work, self.work_allowance());
        if let Some(error) = self.charge_work(work) {
            return Err(error);
        }
        hit.ok_or_else(|| {
            self.timed_out = true;
            self.hit_limit()
        })
    }

    /// `VLOOKUP` if `down`, which looks in the first column, or else `HLOOKUP`.
    pub(super) fn table_lookup(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
        down: bool,
    ) -> Attempt<CellValue> {
        let ([value, from, column] | [value, from, column, _]) = args else {
            return Err(CellError::Value);
        };
        let value = self.value(wb, at, value)?;
        let table = self.table_arg(wb, at, from)?;
        let (height, width) = table.size();
        let width = if down { width } else { height };
        let column = self.number(wb, at, column)?.trunc();
        if column < 1. {
            return Err(CellError::Value);
        }
        if column > width as f64 {
            return Err(CellError::Ref);
        }
        let near = match args.get(3) {
            Some(arg) if !coerce_bool(&self.value(wb, at, arg)?)? => Near::Exact,
            _ => Near::Below,
        };
        let line = Line::of(wb, edge(&table, down, 0)).ok_or(CellError::Ref)?;
        let index = self.position(wb, value, &line, near)?;
        let index = index.ok_or(CellError::Na)?;
        let column = column as usize - 1;
        let place = if down {
            (index, column)
        } else {
            (column, index)
        };
        Ok(self.entry(wb, &table, place))
    }

    /// A list for `LOOKUP`, which can be worked out first.
    fn list_arg(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<Source> {
        let list = self.whole(wb, at, "LOOKUP", arg, false);
        self.table_arg(wb, at, &list)
    }

    pub(super) fn lookup(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
    ) -> Attempt<CellValue> {
        let ([value, from] | [value, from, _]) = args else {
            return Err(CellError::Value);
        };
        let value = self.value(wb, at, value)?;
        let from = self.list_arg(wb, at, from)?;
        let (rows, cols) = from.size();
        let (keys, results) = match args.get(2) {
            Some(results) => {
                let results = self.list_arg(wb, at, results)?;
                let is_line = |(rows, cols): (usize, usize)| rows == 1 || cols == 1;
                let is_known = is_line((rows, cols))
                    && is_line(results.size())
                    && rows * cols == results.size().0 * results.size().1;
                if !is_known {
                    // What it does with lists of another size is not described.
                    self.unsupported = true;
                    return Err(CellError::Na);
                }
                (from, results)
            }
            // The first and the last column, or row if there are more columns than rows.
            None => {
                let down = rows >= cols;
                let last = if down { cols } else { rows } - 1;
                (edge(&from, down, 0), edge(&from, down, last))
            }
        };
        let line = Line::of(wb, keys).ok_or(CellError::Na)?;
        let index = self.position(wb, value, &line, Near::Below)?;
        let index = index.ok_or(CellError::Na)?;
        let place = if results.size().1 == 1 {
            (index, 0)
        } else {
            (0, index)
        };
        Ok(self.entry(wb, &results, place))
    }

    pub(super) fn match_position(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
    ) -> Attempt<CellValue> {
        let ([value, list] | [value, list, _]) = args else {
            return Err(CellError::Value);
        };
        let value = self.value(wb, at, value)?;
        let near = match args.get(2) {
            Some(arg) => match self.number(wb, at, arg)?.trunc() {
                0. => Near::Exact,
                kind if kind < 0. => Near::Above,
                _ => Near::Below,
            },
            None => Near::Below,
        };
        let list = self.table_arg(wb, at, list)?;
        let line = Line::of(wb, list).ok_or(CellError::Na)?;
        let index = self.position(wb, value, &line, near)?;
        Ok(CellValue::Number(index.ok_or(CellError::Na)? as f64 + 1.))
    }
}
