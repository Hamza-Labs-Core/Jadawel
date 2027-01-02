// SPDX-License-Identifier: MPL-2.0
//! Dense row-major matrices, bounded by both the spill and calculation budgets.
use super::{lookup::Attempt, *};

fn entries(grid: Grid) -> Attempt<Vec<f64>> {
    if grid.more_rows != 0 || grid.more_cols != 0 {
        return Err(CellError::Value);
    }
    grid.cells
        .into_iter()
        .map(|v| match v {
            CellValue::Number(n) => Ok(n),
            CellValue::Error(e) => Err(e),
            _ => Err(CellError::Value),
        })
        .collect()
}

fn identity(n: usize) -> Vec<f64> {
    let mut data = vec![0.; n * n];
    for i in 0..n {
        data[i * n + i] = 1.;
    }
    data
}

fn result(rows: usize, cols: usize, values: Vec<f64>) -> Attempt<Grid> {
    Ok(Grid::new(
        rows,
        cols,
        values
            .into_iter()
            .map(math::number)
            .collect::<Attempt<_>>()?,
    ))
}

impl EvalCtx<'_, '_> {
    fn matrix_budget(&mut self, rows: usize, cols: usize, inner: usize) -> Attempt<()> {
        let size = rows.saturating_mul(cols);
        if size > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        if let Some(e) = self.charge_work((size as u64).saturating_mul(inner as u64)) {
            return Err(e);
        }
        Ok(())
    }

    pub(super) fn matrix(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Attempt<Grid> {
        if args.len() != if name == "MMULT" { 2 } else { 1 } {
            return Err(CellError::Value);
        }
        if name == "MUNIT" {
            let n = self.single_number(wb, at, &args[0])?.trunc();
            if !(1. ..=f64::from(MAX_EXCEL_COLS)).contains(&n) {
                return Err(CellError::Value);
            }
            let n = n as usize;
            self.matrix_budget(n, n, 1)?;
            return result(n, n, identity(n));
        }
        let grid = self.grid(wb, at, &args[0]);
        self.unsupported |= grid.cells.iter().any(unknown);
        let (rows, n) = (grid.rows, grid.cols);
        let mut a = entries(grid)?;
        if name == "MMULT" {
            let b = self.grid(wb, at, &args[1]);
            self.unsupported |= b.cells.iter().any(unknown);
            let cols = b.cols;
            if n != b.rows {
                return Err(CellError::Value);
            }
            let b = entries(b)?;
            self.matrix_budget(rows, cols, n)?;
            let mut product = vec![0.; rows * cols];
            for i in 0..rows {
                if let Some(e) = self.tick() {
                    return Err(e);
                }
                for k in 0..n {
                    for j in 0..cols {
                        product[i * cols + j] += a[i * n + k] * b[k * cols + j];
                    }
                }
            }
            return result(rows, cols, product);
        }
        if rows != n || n == 0 {
            return Err(CellError::Value);
        }
        self.matrix_budget(n, n, n)?;
        let inverse = name == "MINVERSE";
        let mut right = if inverse { identity(n) } else { Vec::new() };
        // Compare a pivot with its original column, so that simple changes
        // of units do not make an otherwise well-scaled matrix singular.
        let scale: Vec<f64> = (0..n)
            .map(|j| (0..n).map(|i| a[i * n + j].abs()).fold(0., f64::max))
            .collect();
        let mut det = 1.;
        // Partial pivoting. The determinant only needs the upper triangle.
        for (k, magnitude) in scale.into_iter().enumerate() {
            if let Some(e) = self.tick() {
                return Err(e);
            }
            let mut pivot = k;
            for i in k + 1..n {
                if a[i * n + k].abs() > a[pivot * n + k].abs() {
                    pivot = i
                }
            }
            let d = a[pivot * n + k];
            if d.abs() <= magnitude * f64::EPSILON * n as f64 {
                return if inverse {
                    Err(CellError::Num)
                } else {
                    Ok(Grid::one(CellValue::Number(0.)))
                };
            }
            if pivot != k {
                for j in 0..n {
                    a.swap(k * n + j, pivot * n + j);
                    if inverse {
                        right.swap(k * n + j, pivot * n + j);
                    }
                }
                det = -det;
            }
            det *= d;
            if inverse {
                for j in 0..n {
                    right[k * n + j] /= d;
                    a[k * n + j] /= d;
                }
            }
            for i in 0..n {
                if i == k || (!inverse && i < k) {
                    continue;
                }
                let factor = if inverse {
                    a[i * n + k]
                } else {
                    a[i * n + k] / d
                };
                for j in k + 1..n {
                    a[i * n + j] -= factor * a[k * n + j];
                }
                if inverse {
                    for j in 0..n {
                        right[i * n + j] -= factor * right[k * n + j];
                    }
                }
            }
        }
        if inverse {
            result(n, n, right)
        } else {
            Ok(Grid::one(math::number(det)?))
        }
    }
}
