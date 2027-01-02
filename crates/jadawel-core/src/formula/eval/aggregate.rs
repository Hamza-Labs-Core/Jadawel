// SPDX-License-Identifier: MPL-2.0
//! SUBTOTAL and AGGREGATE share a sparse scan. Only order statistics need a list.
use super::{lookup::Attempt, *};

fn nested(expr: &Expr) -> bool {
    match expr {
        Expr::Call { name, args } => {
            matches!(name.as_str(), "SUBTOTAL" | "AGGREGATE") || args.iter().any(nested)
        }
        Expr::Unary { expr, .. } => nested(expr),
        Expr::Binary { left, rest } => nested(left) || rest.iter().any(|(_, term)| nested(term)),
        _ => false,
    }
}

impl EvalCtx<'_, '_> {
    pub(super) fn subtotal(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        aggregate: bool,
        args: &[Expr],
    ) -> Attempt<CellValue> {
        let Some((code, refs)) = args.split_first() else {
            return Err(CellError::Value);
        };
        let code = self.single_number(wb, at, code)?;
        let (op, options, refs) = if aggregate {
            let options = self.setting(wb, at, args, 1, 0.)?;
            if !(1. ..=19.).contains(&code)
                || code.fract() != 0.
                || !(0. ..=7.).contains(&options)
                || options.fract() != 0.
                || refs.len() < 2
            {
                return Err(CellError::Value);
            }
            (code as u32, options as u8, &refs[1..])
        } else {
            if refs.is_empty()
                || code.fract() != 0.
                || !((1. ..=11.).contains(&code) || (101. ..=111.).contains(&code))
            {
                return Err(CellError::Value);
            }
            (code as u32 % 100, u8::from(code > 100.), refs)
        };
        let (refs, k) = match (op, refs) {
            (14..=19, [array, k]) => (std::slice::from_ref(array), self.single_number(wb, at, k)?),
            (14..=19, _) => return Err(CellError::Value),
            _ => (refs, 0.),
        };
        let skip_hidden = options & 1 != 0;
        let skip_errors = options & 2 != 0;
        let skip_nested = options < 4;
        let mut list = Vec::new();
        let mut n = 0usize;
        let mut nonempty = 0usize;
        let (mut sum, mut mean, mut m2, mut product) = (0., 0., 0., 1.);
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut add = |value: &CellValue| -> Attempt<()> {
            if let CellValue::Error(e) = value {
                if skip_errors {
                    return Ok(());
                }
                if op != 2 && op != 3 {
                    return Err(*e);
                }
            }
            if !value.is_empty() {
                nonempty += 1;
            }
            if let CellValue::Number(v) = *value {
                n += 1;
                if op >= 12 {
                    list.push(v)
                } else {
                    sum += v;
                    product *= v;
                    min = min.min(v);
                    max = max.max(v);
                    let delta = v - mean;
                    mean += delta / n as f64;
                    m2 += delta * (v - mean);
                }
            }
            Ok(())
        };
        let mut visited = 0usize;
        for arg in refs {
            let bounds = self.resolve_range_bounds(wb, at, arg);
            if bounds.is_none()
                && aggregate
                && !matches!(
                    arg,
                    Expr::CellRef { .. } | Expr::RangeRef { .. } | Expr::StructuredRef(_)
                )
            {
                // Arithmetic on an array discards the original rows and their hidden flags.
                let grid = self.grid(wb, at, arg);
                visited = visited.saturating_add(grid.cells.len());
                if visited > self.limits.max_range_elements {
                    return Err(self.hit_limit());
                }
                for v in &grid.cells {
                    if !unknown(v) {
                        add(v)?;
                        continue;
                    }
                    let counts = matches!(op, 2 | 3);
                    if is_error(v) {
                        // Which one it is only matters if it is the result.
                        self.unsupported |= !skip_errors && !counts;
                        add(&CellValue::Error(CellError::Value))?;
                    } else {
                        self.unsupported |= !counts || can_be_error(v);
                        add(v)?;
                    }
                }
                continue;
            }
            if matches!(arg, Expr::StructuredRef(_)) {
                self.unsupported = true;
            }
            if bounds.is_none()
                && !aggregate
                && !matches!(
                    arg,
                    Expr::CellRef { .. } | Expr::RangeRef { .. } | Expr::StructuredRef(_)
                )
            {
                self.unsupported = true;
                return Err(CellError::Value);
            }
            let Some((si, r1, c1, r2, c2)) = bounds else {
                return Err(CellError::Ref);
            };
            let sh = &wb.sheets[si];
            // Cells that look empty because nobody knows what fills them.
            let rows = (si, r1.min(r2), 0)..=(si, r1.max(r2), u32::MAX);
            let mut seen = 0;
            let mut doubtful = |coords: &BTreeSet<CellCoord>| {
                coords.range(rows.clone()).any(|&(_, r, c)| {
                    seen += 1;
                    let cell = sh.get_cell(r, c);
                    (c1.min(c2)..=c1.max(c2)).contains(&c)
                        && !sh.skip_row(r, skip_hidden)
                        && cell.is_none_or(|cell| cell.formula.is_none() && cell.value.is_empty())
                })
            };
            let (limited, unknown) = (doubtful(&self.limit_coords), doubtful(&self.unknown_coords));
            self.limit_hit |= limited;
            self.unsupported |= unknown;
            if let Some(e) = self.charge_work(seen) {
                return Err(e);
            }
            for (&(r, c), cell) in sh
                .cells
                .scan_range((r1.min(r2), 0)..=(r1.max(r2), u32::MAX))
            {
                if let Some(e) = self.tick() {
                    return Err(e);
                }
                if !(c1.min(c2)..=c1.max(c2)).contains(&c)
                    || sh.skip_row(r, skip_hidden)
                    || (skip_nested
                        && cell.formula.as_ref().is_some_and(|f| {
                            (f.as_bytes()
                                .windows(8)
                                .any(|chunk| chunk.eq_ignore_ascii_case(b"SUBTOTAL"))
                                || f.as_bytes()
                                    .windows(9)
                                    .any(|chunk| chunk.eq_ignore_ascii_case(b"AGGREGATE")))
                                && wb
                                    .parse_formula(f, self.limits.max_depth)
                                    .is_ok_and(|expr| nested(&expr))
                        }))
                {
                    continue;
                }
                self.reads((si, r, c));
                visited += 1;
                if visited > self.limits.max_range_elements {
                    return Err(self.hit_limit());
                }
                add(&cell.value)?;
            }
        }

        if op >= 12 {
            if let Some(e) = self.charge_work(n as u64 * u64::from(n.max(1).ilog2())) {
                return Err(e);
            }
            return math::number(order_statistic(op, list, k)?);
        }
        let value = match op {
            2 => n as f64,
            3 => nonempty as f64,
            9 => sum,
            1 | 7 | 8 | 10 | 11 if n == 0 => return Err(CellError::Div0),
            7 | 10 if n < 2 => return Err(CellError::Div0),
            _ if n == 0 => 0.,
            1 => mean,
            4 => max,
            5 => min,
            6 => product,
            7 | 8 | 10 | 11 => {
                let v = m2 / (n - usize::from(op == 7 || op == 10)) as f64;
                if op <= 8 {
                    v.sqrt()
                } else {
                    v
                }
            }
            _ => return Err(CellError::Value),
        };
        math::number(value)
    }
}

fn order_statistic(op: u32, mut list: Vec<f64>, k: f64) -> Attempt<f64> {
    if op == 13 {
        let counts = statistics::tally(&list);
        return counts
            .into_iter()
            .rev()
            .max_by_key(|(_, count)| *count)
            .filter(|(_, count)| *count > 1)
            .map(|(v, _)| v)
            .ok_or(CellError::Na);
    }
    list.sort_unstable_by(f64::total_cmp);
    match op {
        12 => statistics::percentile(&list, 0.5, false),
        14 | 15 => {
            let rank = k.ceil() as usize;
            if rank == 0 || rank > list.len() {
                return Err(CellError::Num);
            }
            Ok(list[if op == 14 {
                list.len() - rank
            } else {
                rank - 1
            }])
        }
        16 | 18 => statistics::percentile(&list, k, op == 18),
        17 | 19 => statistics::percentile(&list, k.trunc() / 4., op == 19),
        _ => Err(CellError::Value),
    }
}
