// SPDX-License-Identifier: MPL-2.0
//! How many rows and columns a part of a formula gives when its values cannot be worked out. A
//! fallback that no cell needs only counts for the size, so the rest of it does not matter.
use super::*;

/// The rows and the columns, each with how many more there are that are not kept. See [`Grid`].
type Extent = [(usize, usize); 2];

const ONE: Extent = [(1, 0), (1, 0)];

/// What a formula is worked out for.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::formula::eval) enum Goal {
    #[default]
    Result,
    /// Only the size. A name can stand for a value that is not known then.
    Extent,
    /// A value that decides about a size. No size is looked for in it again, so that parts in
    /// parts are not worked out twice as often for each of them.
    Value,
}

fn extent(grid: &Grid) -> Extent {
    [(grid.rows, grid.more_rows), (grid.cols, grid.more_cols)]
}

/// The size of what is worked out with both, or `None` if that is not certain.
fn both(a: Extent, b: Extent) -> Option<Extent> {
    Some([
        common([a[0], b[0]].into_iter())?,
        common([a[1], b[1]].into_iter())?,
    ])
}

/// Something that can be anything.
fn anything() -> Expr {
    Expr::StructuredRef(tables::NOT_KNOWN.to_owned())
}

impl EvalCtx<'_, '_> {
    /// `value` in the size that it has with a fallback that could not be worked out, if the
    /// fallback has a certain size and nothing of it is needed.
    pub(super) fn beside_unused(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        value: &Grid,
        fallback: &Expr,
        is_caught: impl Fn(&CellValue) -> bool,
    ) -> Option<Grid> {
        if self.goal != Goal::Result || self.limit_hit || value.cells.iter().any(&is_caught) {
            return None;
        }
        let log = self.audit.take();
        self.goal = Goal::Extent;
        let found = self.extent_of(wb, at, fallback);
        self.goal = Goal::Result;
        self.audit = log;
        let blank = self.blank(found?)?;
        let before = std::mem::take(&mut self.unsupported);
        let mut is_used = false;
        let result = self.each(&[value, &blank], |_, values| {
            is_used |= is_caught(&values[0]);
            values[0].clone()
        });
        let is_open = std::mem::replace(&mut self.unsupported, before);
        let is_certain = !is_open && !is_used && !self.limit_hit;
        tracing::trace!(is_certain, "size of a fallback without its values");
        is_certain.then_some(result)
    }

    fn blank(&mut self, [(rows, more_rows), (cols, more_cols)]: Extent) -> Option<Grid> {
        let count = rows.saturating_mul(cols);
        if count > self.limits.max_range_elements {
            self.hit_limit();
            return None;
        }
        if self.charge_work(count as u64).is_some() {
            return None;
        }
        Some(Grid {
            more_rows,
            more_cols,
            ..Grid::new(rows, cols, vec![CellValue::Empty; count])
        })
    }

    /// Work out a part with another goal. There is no result if something in it is not known.
    fn certain<T>(&mut self, goal: Goal, work: impl FnOnce(&mut Self) -> T) -> Option<T> {
        let before = std::mem::take(&mut self.unsupported);
        let outside = std::mem::replace(&mut self.goal, goal);
        let found = work(self);
        self.goal = outside;
        let is_open = std::mem::replace(&mut self.unsupported, before);
        (!is_open && !self.limit_hit).then_some(found)
    }

    fn value_of(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<Grid> {
        self.certain(Goal::Value, |ctx| ctx.grid(wb, at, expr))
    }

    /// What `LET` or `LAMBDA` puts in the place of a name: the value, made a part of a formula by
    /// `place`, or something of its size if only that is asked for and no more is known.
    pub(super) fn named_value(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &Expr,
        place: impl FnOnce(Grid) -> Expr,
    ) -> Expr {
        if self.goal != Goal::Extent {
            return place(self.grid(wb, at, expr));
        }
        if let Some(grid) = self.value_of(wb, at, expr) {
            return place(grid);
        }
        let Some(size) = self.extent_of(wb, at, expr) else {
            return anything();
        };
        // It is still not known where its value is asked for.
        let one = Expr::Call {
            name: "SINGLE".to_owned(),
            args: vec![anything()],
        };
        if size == ONE {
            return one;
        }
        match self.blank(size) {
            Some(blank) => Expr::Binary {
                left: Box::new(Expr::Array(Arc::new(blank))),
                rest: vec![(BinaryOp::Add, one)],
            },
            None => anything(),
        }
    }

    /// How many rows and columns this gives, or `None` if something that is not known decides it.
    fn extent_of(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<Extent> {
        if self.tick().is_some() {
            return None;
        }
        self.depth += 1;
        let found = if self.depth > self.limits.max_depth {
            self.hit_limit();
            None
        } else {
            self.extent_inner(wb, at, expr)
        };
        self.depth -= 1;
        found.filter(|_| !self.limit_hit)
    }

    fn extent_inner(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<Extent> {
        match expr {
            Expr::Array(grid) => Some(extent(grid)),
            Expr::CellRef { .. } => Some(ONE),
            Expr::RangeRef { .. } => {
                let found = self.certain(Goal::Value, |ctx| {
                    let range = ctx.resolve_range_bounds(wb, at, expr)?;
                    Some((range, ctx.used_range_end(wb, range)))
                })?;
                // Without a range it is an error.
                Some(
                    found.map_or(ONE, |((_, r1, c1, r2, c2), (end_row, end_col))| {
                        [(r1, end_row, r2), (c1, end_col, c2)]
                            .map(|(from, end, to)| ((end - from) as usize + 1, (to - end) as usize))
                    }),
                )
            }
            Expr::Name(name) => match lines::definition(wb, at, name) {
                Some((scope, definition)) => self.extent_of(wb, (scope, at.1, at.2), &definition),
                None => self.value_of(wb, at, expr).map(|grid| extent(&grid)),
            },
            Expr::Unary { expr, .. } => self.extent_of(wb, at, expr),
            Expr::Binary { left, rest } => {
                let mut all = self.extent_of(wb, at, left)?;
                for (_, right) in rest {
                    all = both(all, self.extent_of(wb, at, right)?)?;
                }
                Some(all)
            }
            Expr::Call { name, args } => {
                if self.charge_work(parts(expr)).is_some() {
                    return None;
                }
                if seen::is_always_one(wb, at, expr) {
                    return Some(ONE);
                }
                if let Some(grid) = self.value_of(wb, at, expr) {
                    return Some(extent(&grid));
                }
                self.extent_of_call(wb, at, name, args)
            }
            _ => self.value_of(wb, at, expr).map(|grid| extent(&grid)),
        }
    }

    /// The same for a call whose values are not known.
    fn extent_of_call(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Option<Extent> {
        match (name, args) {
            (BLOCK, [expr]) => return self.extent_of(wb, at, expr),
            ("@APPLY", [function, values @ ..]) if is_lambda(function) => {
                return self.extent_of_lambda(wb, at, function, values);
            }
            _ => {}
        }
        if let Some((_, function)) = named_lambda(wb, at, name) {
            return self.extent_of_lambda(wb, at, &function, args);
        }
        match (name, args) {
            ("LET", _) => {
                let result =
                    self.certain(Goal::Extent, |ctx| ctx.without_names(wb, at, args, None))?;
                // Without names that can be used it is an error.
                result.map_or(Some(ONE), |result| self.extent_of(wb, at, &result))
            }
            ("TRANSPOSE", [arg]) => {
                let [rows, cols] = self.extent_of(wb, at, arg)?;
                Some([cols, rows])
            }
            ("INDEX", [from, places @ ..]) if matches!(places.len(), 1 | 2) => {
                // Only the places decide which part it is, and how many cells there are.
                let size = self.extent_of(wb, at, from).filter(|size| *size != ONE)?;
                let blank = Expr::Array(Arc::new(self.blank(size)?));
                let args = std::iter::once(blank)
                    .chain(places.iter().cloned())
                    .collect();
                let call = Expr::Call {
                    name: name.to_owned(),
                    args,
                };
                self.value_of(wb, at, &call).map(|grid| extent(&grid))
            }
            ("IF", [which, ..]) if matches!(args.len(), 2 | 3) => {
                self.extent_of_choice(wb, at, name, which, args)
            }
            ("CHOOSE", [which, _, ..]) => self.extent_of_choice(wb, at, name, which, args),
            ("IFERROR" | "IFNA", [value, fallback]) => {
                let size = self.extent_of(wb, at, value)?;
                if size != ONE {
                    return both(size, self.extent_of(wb, at, fallback)?);
                }
                match self.value_of(wb, at, value)?.first() {
                    CellValue::Error(error) if name == "IFERROR" || error == CellError::Na => {
                        self.extent_of(wb, at, fallback)
                    }
                    // It is not described whether one value is repeated for a block.
                    _ => {
                        (!seen::can_fill(wb, at, fallback) || self.is_one_by_now(wb)).then_some(ONE)
                    }
                }
            }
            // One value for each that it gets.
            _ if takes_each(name) => {
                let mut all = ONE;
                for (index, arg) in args.iter().enumerate() {
                    if !takes_whole(name, index) && *arg != Expr::Missing {
                        all = both(all, self.extent_of(wb, at, arg)?)?;
                    }
                }
                Some(all)
            }
            _ => None,
        }
    }

    fn extent_of_lambda(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        function: &Expr,
        args: &[Expr],
    ) -> Option<Extent> {
        self.enter(self.depth)?;
        let body = self.certain(Goal::Extent, |ctx| {
            ctx.applied(wb, at, function, args, false)
        });
        let found = match body {
            Some(Ok(body)) => self.extent_of(wb, at, &body),
            // With too many values it is an error.
            Some(Err(_)) => Some(ONE),
            None => None,
        };
        self.leave();
        found
    }

    /// The part that `IF` or `CHOOSE` takes, or all of them for several tests.
    fn extent_of_choice(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        which: &Expr,
        args: &[Expr],
    ) -> Option<Extent> {
        // The same call with the number of each part in its place.
        let numbers = (1..args.len()).map(|index| Expr::Number(index as f64));
        let call = Expr::Call {
            name: name.to_owned(),
            args: std::iter::once(which.clone()).chain(numbers).collect(),
        };
        let chosen = self.value_of(wb, at, &call)?;
        if !chosen.is_one() {
            let mut all = extent(&chosen);
            for arg in &args[1..] {
                all = both(all, self.extent_of(wb, at, arg)?)?;
            }
            return Some(all);
        }
        match chosen.first() {
            value if unknown(&value) => None,
            CellValue::Number(index) => self.extent_of(wb, at, args.get(index as usize)?),
            // An error, or FALSE without a third argument.
            _ => Some(ONE),
        }
    }
}
