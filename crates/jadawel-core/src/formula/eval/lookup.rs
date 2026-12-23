// SPDX-License-Identifier: MPL-2.0
//! `VLOOKUP`, `MATCH`, `INDEX` and `XLOOKUP`.
use super::*;

pub(super) type Attempt<T> = std::result::Result<T, CellError>;

/// The cells of one row or column.
pub(super) struct Line {
    sheet: usize,
    row: u32,
    col: u32,
    down: bool,
    len: u32,
}

impl Line {
    /// A range of one row or column, as far as the workbook has cells.
    fn of(wb: &Workbook, range: RangeKey) -> Option<Self> {
        let (sheet, row, col, r2, c2) = range;
        let down = col == c2;
        if !down && row != r2 {
            return None;
        }
        let (r2, c2) = used_end(wb, r2, c2);
        let end = if down { r2 + 1 } else { c2 + 1 };
        Some(Self {
            sheet,
            row,
            col,
            down,
            len: end.saturating_sub(if down { row } else { col }),
        })
    }

    fn at(&self, index: u32) -> (u32, u32) {
        if self.down {
            (self.row + index, self.col)
        } else {
            (self.row, self.col + index)
        }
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

impl EvalCtx<'_, '_> {
    fn value(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<CellValue> {
        match self.eval_expr(wb, at.0, at.1, at.2, arg) {
            CellValue::Error(error) => Err(error),
            value => Ok(value),
        }
    }

    fn number(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<f64> {
        coerce_number(&self.value(wb, at, arg)?)
    }

    fn cell(&mut self, wb: &Workbook, sheet: usize, (row, col): (u32, u32)) -> CellValue {
        if self.circular.contains(&(sheet, row, col)) {
            return CellValue::Error(CellError::Circular);
        }
        if self.limit_coords.contains(&(sheet, row, col)) {
            self.limit_hit = true;
        }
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
            Expr::RangeRef { .. } | Expr::CellRef { .. } | Expr::Error(_) | Expr::ExternalInert(_)
        );
        self.unsupported |= range.is_none() && !known;
        range
    }

    /// Where a value is in a list, as `VLOOKUP` and `MATCH` look for it.
    fn position(
        &mut self,
        wb: &Workbook,
        value: CellValue,
        line: &Line,
        near: Near,
    ) -> Attempt<Option<u32>> {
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
        let mut best: Option<(u32, CellValue)> = None;
        let mut passed = false;
        let mut sorted = true;
        for index in 0..line.len {
            if let Some(error) = self.tick() {
                return Err(error);
            }
            let key = self.cell(wb, line.sheet, line.at(index));
            if key.is_empty() {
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
            let Some(order) = compare_same_type(&key, &value) else {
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
            sorted &= !passed;
            if near == Near::Above {
                sorted &= !best.is_some_and(|(_, best)| values_equal(&best, &key));
            }
            best = Some((index, key));
        }
        // What Excel finds in a list that is not sorted depends on where it looks first.
        self.unsupported |= !sorted;
        Ok(best.map(|(index, _)| index))
    }

    fn is_like(&mut self, pattern: &[PatternToken], value: &CellValue) -> Attempt<bool> {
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

    pub(super) fn vlookup(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
    ) -> Attempt<CellValue> {
        let ([value, from, column] | [value, from, column, _]) = args else {
            return Err(CellError::Value);
        };
        let value = self.value(wb, at, value)?;
        let (sheet, r1, c1, r2, c2) = self.range_arg(wb, at.0, from).ok_or(CellError::Ref)?;
        let column = self.number(wb, at, column)?.trunc();
        if column < 1. {
            return Err(CellError::Value);
        }
        if column > f64::from(c2 - c1) + 1. {
            return Err(CellError::Ref);
        }
        let near = match args.get(3) {
            Some(arg) if !coerce_bool(&self.value(wb, at, arg)?)? => Near::Exact,
            _ => Near::Below,
        };
        let line = Line::of(wb, (sheet, r1, c1, r2, c1)).ok_or(CellError::Ref)?;
        let row = self.position(wb, value, &line, near)?;
        let row = r1 + row.ok_or(CellError::Na)?;
        Ok(self.cell(wb, sheet, (row, c1 + column as u32 - 1)))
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
        let list = self.range_arg(wb, at.0, list).ok_or(CellError::Na)?;
        let line = Line::of(wb, list).ok_or(CellError::Na)?;
        let index = self.position(wb, value, &line, near)?;
        Ok(CellValue::Number(
            f64::from(index.ok_or(CellError::Na)?) + 1.,
        ))
    }

    pub(super) fn index(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
    ) -> Attempt<CellValue> {
        let ([from, row] | [from, row, _]) = args else {
            self.unsupported = true;
            return Err(CellError::Value);
        };
        let (sheet, r1, c1, r2, c2) = self.range_arg(wb, at.0, from).ok_or(CellError::Ref)?;
        let mut row = self.number(wb, at, row)?;
        let col = match args.get(2) {
            Some(col) => self.number(wb, at, col)?,
            // One number for a single row counts its columns.
            None if r1 == r2 => std::mem::replace(&mut row, 1.),
            None if c1 == c2 => 1.,
            None => 0.,
        };
        let mut place = |number: f64, last: u32| {
            let number = number.trunc();
            if number < 0. {
                return Err(CellError::Value);
            }
            if number > f64::from(last) + 1. {
                return Err(CellError::Ref);
            }
            // Zero is a whole row or column, of which only the first cell is shown.
            self.unsupported |= number == 0.;
            Ok((number as u32).max(1) - 1)
        };
        let row = place(row, r2 - r1)?;
        let col = place(col, c2 - c1)?;
        Ok(self.cell(wb, sheet, (r1 + row, c1 + col)))
    }

    pub(super) fn xlookup(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
    ) -> Attempt<CellValue> {
        let ([value, list, results] | [value, list, results, _]) = args else {
            // Other ways to search are not supported.
            self.unsupported = true;
            return Err(CellError::Value);
        };
        let value = self.value(wb, at, value)?;
        let list = self.range_arg(wb, at.0, list).ok_or(CellError::Value)?;
        let results = self.range_arg(wb, at.0, results).ok_or(CellError::Value)?;
        let size = |(_, r1, c1, r2, c2): RangeKey| (r2 - r1, c2 - c1);
        if size(list) != size(results) {
            // It can be right with more than one row or column, and gives all of them.
            self.unsupported = true;
            return Err(CellError::Value);
        }
        let line = Line::of(wb, list).ok_or(CellError::Value)?;
        let mut unsure = false;
        for index in 0..line.len {
            if let Some(error) = self.tick() {
                return Err(error);
            }
            let key = self.cell(wb, line.sheet, line.at(index));
            let found = if key.is_empty() || value.is_empty() {
                unsure |= key.is_empty() && matches!(&value, CellValue::Text(t) if t.is_empty());
                key.is_empty() && value.is_empty()
            } else {
                values_equal(&key, &value)
            };
            if found {
                self.unsupported |= unsure;
                let (_, row, col, _, _) = results;
                let (down, right) = if line.down { (index, 0) } else { (0, index) };
                return Ok(self.cell(wb, results.0, (row + down, col + right)));
            }
        }
        self.unsupported |= unsure;
        match args.get(3) {
            Some(missing) => self.value(wb, at, missing),
            None => Err(CellError::Na),
        }
    }
}
