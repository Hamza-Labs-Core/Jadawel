// SPDX-License-Identifier: MPL-2.0
//! Range shaping uses logical sheet coordinates, including on right-to-left sheets.
use super::*;

fn mode(value: f64) -> Attempt<u8> {
    match value.trunc() {
        n if (0. ..=3.).contains(&n) => Ok(n as u8),
        _ => Err(CellError::Value),
    }
}

/// Offset and length of the part kept along one axis.
fn span(len: usize, count: f64, take: bool) -> (usize, usize) {
    let n = (count.abs() as usize).min(len);
    match (take, count < 0.) {
        (true, false) => (0, n),
        (true, true) => (len - n, n),
        (false, false) => (n, len - n),
        (false, true) => (0, len - n),
    }
}

fn trim(len: usize, stored: usize, sides: u8, empty: impl Fn(usize) -> bool) -> (usize, usize) {
    let first = if sides & 1 != 0 {
        (0..stored).find(|&i| !empty(i)).unwrap_or(len)
    } else {
        0
    };
    let end = if sides & 2 != 0 {
        (first..stored)
            .rfind(|&i| !empty(i))
            .map_or(0, |i| if i + 1 == stored { len } else { i + 1 })
    } else {
        len
    };
    (first, end.saturating_sub(first))
}

impl EvalCtx<'_, '_> {
    fn shape_budget(&mut self, rows: usize, cols: usize) -> Attempt<()> {
        if rows == 0 || cols == 0 {
            return Err(CellError::Calc);
        }
        if rows > MAX_EXCEL_ROWS as usize || cols > MAX_EXCEL_COLS as usize {
            return Err(CellError::Num);
        }
        let count = rows.saturating_mul(cols);
        if count > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        if let Some(error) = self.charge_work(count as u64) {
            return Err(error);
        }
        Ok(())
    }

    fn shaped_grid(
        &mut self,
        rows: usize,
        cols: usize,
        mut cell: impl FnMut(usize, usize) -> CellValue,
    ) -> Attempt<Grid> {
        self.shape_budget(rows, cols)?;
        let mut cells = Vec::with_capacity(rows * cols);
        for r in 0..rows {
            for c in 0..cols {
                cells.push(cell(r, c));
            }
        }
        Ok(Grid::new(rows, cols, cells))
    }

    pub(super) fn shape(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<Grid> {
        let Some((first, rest)) = args.split_first() else {
            return Err(CellError::Value);
        };
        let source = self.grid(wb, at, first);
        let (height, width) = source.size();
        match name {
            "HSTACK" | "VSTACK" => self.stack_ranges(wb, at, source, rest, name == "HSTACK"),
            "CHOOSECOLS" | "CHOOSEROWS" if !rest.is_empty() => {
                let columns = name == "CHOOSECOLS";
                let len = if columns { width } else { height };
                let mut indices = Vec::new();
                for arg in rest {
                    let numbers = self.grid(wb, at, arg);
                    if numbers.size().0 > 1 && numbers.size().1 > 1 {
                        return Err(CellError::Value);
                    }
                    for value in &numbers.cells {
                        self.unsupported |= unknown(value);
                        let n = self.coerce_number(wb, value)?.trunc();
                        let i = n.abs() as usize;
                        if i == 0 || i > len {
                            return Err(CellError::Value);
                        }
                        if indices.len() >= self.limits.max_range_elements {
                            return Err(self.hit_limit());
                        }
                        indices.push(if n < 0. { len - i } else { i - 1 });
                    }
                }
                if columns {
                    self.shaped_grid(height, indices.len(), |r, c| {
                        source.given(r, indices[c], (false, false))
                    })
                } else {
                    self.shaped_grid(indices.len(), width, |r, c| {
                        source.given(indices[r], c, (false, false))
                    })
                }
            }
            "TAKE" | "DROP" if (1..=2).contains(&rest.len()) => {
                let take = name == "TAKE";
                let rows = self.setting(wb, at, args, 1, if take { height as f64 } else { 0. })?;
                let cols = self.setting(wb, at, args, 2, if take { width as f64 } else { 0. })?;
                let (top, h) = span(height, rows, take);
                let (left, w) = span(width, cols, take);
                self.shaped_grid(h, w, |r, c| source.given(top + r, left + c, (false, false)))
            }
            "TRIMRANGE" if rest.len() <= 2 => {
                let rows = mode(self.setting(wb, at, args, 1, 3.)?)?;
                let cols = mode(self.setting(wb, at, args, 2, 3.)?)?;
                self.unsupported |= (rows, cols) != (0, 0) && source.cells.iter().any(can_be_blank);
                let (top, h) = trim(height, source.rows, rows, |r| {
                    (0..source.cols).all(|c| source.at(r, c).is_empty())
                });
                let (left, w) = trim(width, source.cols, cols, |c| {
                    (0..source.rows).all(|r| source.at(r, c).is_empty())
                });
                self.shaped_grid(h, w, |r, c| source.given(top + r, left + c, (false, false)))
            }
            "EXPAND" if (1..=3).contains(&rest.len()) => {
                let rows = self.setting(wb, at, args, 1, height as f64)? as usize;
                let cols = self.setting(wb, at, args, 2, width as f64)? as usize;
                if rows < height || cols < width {
                    return Err(CellError::Value);
                }
                let pad = self.shape_pad(wb, at, args.get(3));
                self.shaped_grid(rows, cols, |r, c| {
                    if r < height && c < width {
                        source.given(r, c, (false, false))
                    } else {
                        pad.clone()
                    }
                })
            }
            "WRAPROWS" | "WRAPCOLS" if (1..=2).contains(&rest.len()) => {
                if height > 1 && width > 1 {
                    return Err(CellError::Value);
                }
                let len = height.max(width);
                let count = (self.setting(wb, at, args, 1, 0.)? as usize).min(len);
                if count == 0 {
                    return Err(CellError::Num);
                }
                let pad = self.shape_pad(wb, at, args.get(2));
                let lines = len.div_ceil(count);
                let across = name == "WRAPROWS";
                let (rows, cols) = if across {
                    (lines, count)
                } else {
                    (count, lines)
                };
                self.shaped_grid(rows, cols, |r, c| {
                    let i = if across { r * count + c } else { c * count + r };
                    if i >= len {
                        pad.clone()
                    } else {
                        source.given(i / width, i % width, (false, false))
                    }
                })
            }
            "TOCOL" | "TOROW" if rest.len() <= 2 => {
                let ignore = mode(self.setting(wb, at, args, 1, 0.)?)?;
                let by_col = match args.get(2) {
                    None | Some(Expr::Missing) => false,
                    Some(arg) => {
                        let by_col = self.grid(wb, at, arg).first();
                        self.unsupported |= unknown(&by_col);
                        coerce_bool(&by_col)?
                    }
                };
                self.flatten_range(&source, ignore, by_col, name == "TOCOL")
            }
            _ => Err(CellError::Value),
        }
    }

    fn shape_pad(&mut self, wb: &Workbook, at: CellCoord, arg: Option<&Expr>) -> CellValue {
        match arg {
            None | Some(Expr::Missing) => CellValue::Error(CellError::Na),
            Some(arg) => self.grid(wb, at, arg).first(),
        }
    }

    fn flatten_range(
        &mut self,
        source: &Grid,
        ignore: u8,
        by_col: bool,
        down: bool,
    ) -> Attempt<Grid> {
        let mut cells = Vec::new();
        let (rows, cols) = source.size();
        if source.counts.is_some() {
            // One line of numbers, none of which is blank or an error.
            let size = rows.saturating_mul(cols);
            if size > self.limits.max_range_elements {
                return Err(self.hit_limit());
            }
            let (h, w) = if down { (size, 1) } else { (1, size) };
            return self.shaped_grid(h, w, |r, c| {
                let i = r + c;
                source.given(i / cols, i % cols, (false, false))
            });
        }
        let (outer, inner) = if by_col {
            (source.cols, source.rows)
        } else {
            (source.rows, source.cols)
        };
        // A whole column can stand for a million trailing blanks. Skip an ignored
        // tail without allocating or visiting each of those cells.
        for i in 0..outer {
            let start = cells.len();
            for j in 0..inner {
                let (r, c) = if by_col { (j, i) } else { (i, j) };
                let value = source.at(r, c);
                if (ignore & 1 != 0 && value.is_empty()) || (ignore & 2 != 0 && is_error(value)) {
                    continue;
                }
                // Nobody knows whether this one is left out, and so how many there are.
                self.unsupported |= (ignore & 1 != 0 && can_be_blank(value))
                    || (ignore & 2 != 0 && can_be_error(value));
                let copies = if j + 1 == inner {
                    1 + if by_col {
                        source.more_rows
                    } else {
                        source.more_cols
                    }
                } else {
                    1
                };
                let end = cells.len().saturating_add(copies);
                if end > self.limits.max_range_elements {
                    return Err(self.hit_limit());
                }
                cells.resize(end, value.clone());
            }
            if i + 1 == outer && start < cells.len() {
                let extra = if by_col { cols - outer } else { rows - outer };
                let len = cells.len() - start;
                if extra.saturating_mul(len) > self.limits.max_range_elements - cells.len() {
                    return Err(self.hit_limit());
                }
                for _ in 0..extra {
                    cells.extend_from_within(start..start + len);
                }
            }
        }
        let (h, w) = if down {
            (cells.len(), 1)
        } else {
            (1, cells.len())
        };
        self.shape_budget(h, w)?;
        Ok(Grid::new(h, w, cells))
    }

    fn stack_ranges(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        first: Grid,
        rest: &[Expr],
        across: bool,
    ) -> Attempt<Grid> {
        let (mut rows, mut cols) = first.size();
        let mut blocks = vec![first];
        for arg in rest {
            let block = self.grid(wb, at, arg);
            let (h, w) = block.size();
            (rows, cols) = if across {
                (rows.max(h), cols.saturating_add(w))
            } else {
                (rows.saturating_add(h), cols.max(w))
            };
            if rows.saturating_mul(cols) > self.limits.max_range_elements {
                return Err(self.hit_limit());
            }
            blocks.push(block);
        }
        self.shape_budget(rows, cols)?;
        let mut cells = vec![CellValue::Error(CellError::Na); rows * cols];
        let (mut top, mut left) = (0, 0);
        for block in blocks {
            let (h, w) = block.size();
            for r in 0..h {
                for c in 0..w {
                    cells[(top + r) * cols + left + c] = block.given(r, c, (false, false));
                }
            }
            if across {
                left += w;
            } else {
                top += h;
            }
        }
        Ok(Grid::new(rows, cols, cells))
    }
}
