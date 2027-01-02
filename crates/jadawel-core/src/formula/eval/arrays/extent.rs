// SPDX-License-Identifier: MPL-2.0
//! What is certain about a part of a formula that cannot be worked out as a whole: how many rows
//! and columns it gives, and which of its values are known. A fallback only matters for its size
//! and for the values that are used, so the rest of it can stay open.
//!
//! Three things are kept apart here. Without a certain size there is no result at all (`None`). An
//! open value has its place, but can be anything, also an error. Every other value is certain, and
//! that includes errors such as #VALUE! for a wrong argument.
use super::*;

/// The rows and the columns, each with how many more there are that are not kept. See [`Grid`].
type Extent = [(usize, usize); 2];

/// A value that is not known. A cell shows the same if it has no result.
const OPEN: CellValue = CellValue::Error(CellError::Unknown);

/// The name of a block with open values, in the place of a name that stands for it. Nobody can
/// type it. Where it is worked out as a whole there is no result.
pub(super) const PARTS: &str = "{?}";

/// What a formula is worked out for.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::formula::eval) enum Goal {
    #[default]
    Result,
    /// Only the size. A name can stand for something that is not known then, and no value is
    /// worked out that does not decide about a size.
    Extent,
    /// The size, and each value that is certain.
    Parts,
    /// A value that decides about a size. No size is looked for in it again, so that parts in
    /// parts are not worked out twice as often for each of them.
    Value,
}

fn extent(grid: &Grid) -> Extent {
    [(grid.rows, grid.more_rows), (grid.cols, grid.more_cols)]
}

/// Whether nobody knows this value: an open one, or one number that stands for many.
fn is_open(value: &CellValue) -> bool {
    *value == OPEN || unknown(value)
}

fn open_one() -> Grid {
    Grid::one(OPEN)
}

/// Something that can be anything.
fn anything() -> Expr {
    Expr::StructuredRef(tables::NOT_KNOWN.to_owned())
}

/// The same for a function that is told one value. Only if it looks at it there is no result.
fn told(value: &CellValue) -> Expr {
    if is_open(value) {
        anything()
    } else {
        literal(value)
    }
}

/// Whether a function takes the values of this argument to other places, and looks at no more of
/// them than it says.
fn moves(name: &str, index: usize) -> bool {
    match name {
        "HSTACK" | "VSTACK" => true,
        // The last two only if they leave out nothing. See [`EvalCtx::is_zero`].
        "INDEX" | "TRANSPOSE" | "SORT" | "TAKE" | "DROP" | "CHOOSECOLS" | "CHOOSEROWS"
        | "TOCOL" | "TOROW" => index == 0,
        "SORTBY" => index == 0 || index % 2 == 1,
        "WRAPCOLS" | "WRAPROWS" => index == 0 || index == 2,
        "EXPAND" => index == 0 || index == 3,
        _ => false,
    }
}

/// A block for a function that only moves its values. Those functions take note of such a number
/// where they look at it.
fn to_move(grid: Grid) -> Expr {
    if !grid.cells.contains(&OPEN) {
        return Expr::Array(Arc::new(grid));
    }
    let number = |value: CellValue| match value {
        value if value == OPEN => open::anything(),
        value => value,
    };
    Expr::Array(Arc::new(Grid {
        cells: grid.cells.into_iter().map(number).collect(),
        place: None,
        counts: None,
        ..grid
    }))
}

/// What came back from such a function.
fn moved(grid: Grid) -> Grid {
    if !grid.cells.iter().any(unknown) {
        return grid;
    }
    let value = |value: CellValue| if unknown(&value) { OPEN } else { value };
    Grid {
        cells: grid.cells.into_iter().map(value).collect(),
        place: None,
        counts: None,
        ..grid
    }
}

impl EvalCtx<'_, '_> {
    /// `value` with a fallback that could not be worked out as a whole, if the fallback has a
    /// certain size and every value of it that is used is certain.
    pub(super) fn beside_open(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        value: &Grid,
        fallback: &Expr,
        is_caught: impl Fn(&CellValue) -> bool,
    ) -> Option<Grid> {
        if self.goal != Goal::Result || self.limit_hit {
            return None;
        }
        // Without an error in the value its size is mostly enough, and that is less work.
        let goals: &[Goal] = match value.cells.iter().any(&is_caught) {
            true => &[Goal::Parts],
            false => &[Goal::Extent, Goal::Parts],
        };
        let log = self.audit.take();
        let before = std::mem::take(&mut self.unsupported);
        let mut result = None;
        for &goal in goals {
            self.goal = goal;
            let found = self.known_of(wb, at, fallback);
            self.goal = Goal::Result;
            let Some(found) = found else {
                if self.limit_hit {
                    break;
                }
                // A value of a block with open ones can decide about the size.
                continue;
            };
            self.unsupported = false;
            let mut needs_more = false;
            let all = self.each(&[value, &found], |_, values| {
                let is_used = is_caught(&values[0]);
                needs_more |= is_used && is_open(&values[1]);
                match is_used {
                    // Nobody knows whether `IFNA` leaves such an error.
                    false if unknown(&values[0]) && is_error(&values[0]) => open::anything(),
                    _ => values[usize::from(is_used)].clone(),
                }
            });
            if self.unsupported || self.limit_hit {
                break;
            }
            if !needs_more {
                result = Some(all);
                break;
            }
        }
        self.unsupported = before;
        self.audit = log;
        tracing::trace!(is_certain = result.is_some(), "fallback with open values");
        result
    }

    fn filled(
        &mut self,
        [(rows, more_rows), (cols, more_cols)]: Extent,
        value: CellValue,
    ) -> Option<Grid> {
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
            ..Grid::new(rows, cols, vec![value; count])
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

    /// The same for something that decides about a size, with open values if it has any.
    fn deciding(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<Grid> {
        let found = self.value_of(wb, at, expr);
        found.or_else(|| self.known_of(wb, at, expr))
    }

    /// Work out one value for each place. One that is not certain is open, and the others stay.
    fn each_known(
        &mut self,
        grids: &[&Grid],
        mut value: impl FnMut(&mut Self, &[CellValue]) -> CellValue,
    ) -> Option<Grid> {
        let wants_values = self.goal == Goal::Parts;
        self.certain(Goal::Value, |ctx| {
            ctx.each(grids, |ctx, values| {
                if !wants_values {
                    return OPEN;
                }
                let value = value(ctx, values);
                if std::mem::take(&mut ctx.unsupported) {
                    OPEN
                } else {
                    value
                }
            })
        })
    }

    /// What `LET` or `LAMBDA` puts in the place of a name: the value, made a part of a formula by
    /// `place`, or what is certain about it if no more is asked for.
    pub(super) fn named_value(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &Expr,
        place: impl FnOnce(Grid) -> Expr,
    ) -> Expr {
        if !matches!(self.goal, Goal::Extent | Goal::Parts) {
            return place(self.grid(wb, at, expr));
        }
        match self.deciding(wb, at, expr) {
            // It is still not known where its value is asked for.
            Some(grid) if grid.cells.contains(&OPEN) => Expr::Call {
                name: PARTS.to_owned(),
                args: vec![Expr::Array(Arc::new(grid))],
            },
            Some(grid) => place(grid),
            None => anything(),
        }
    }

    /// The rows and columns that this gives, with the values that are certain, or `None` if
    /// something that is not known decides how many there are.
    fn known_of(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<Grid> {
        if self.tick().is_some() {
            return None;
        }
        self.depth += 1;
        let found = if self.depth > self.limits.max_depth {
            self.hit_limit();
            None
        } else {
            self.known_inner(wb, at, expr)
        };
        self.depth -= 1;
        found.filter(|_| !self.limit_hit)
    }

    fn known_inner(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<Grid> {
        match expr {
            Expr::Array(grid) => {
                if self.charge_work(grid.cells.len() as u64).is_some() {
                    return None;
                }
                Some((**grid).clone())
            }
            Expr::CellRef { .. } if self.goal == Goal::Extent => Some(open_one()),
            Expr::CellRef { .. } => Some(self.value_of(wb, at, expr).unwrap_or_else(open_one)),
            Expr::RangeRef { .. } => self.known_cells(wb, at, expr),
            Expr::Name(name) => match lines::definition(wb, at, name) {
                Some((scope, definition)) => self.known_of(wb, (scope, at.1, at.2), &definition),
                None => self.value_of(wb, at, expr),
            },
            Expr::Unary { op, expr } => {
                let value = self.known_of(wb, at, expr)?;
                self.each_known(&[&value], |ctx, values| match &values[0] {
                    value if is_open(value) => OPEN,
                    value => ctx.eval_unary(wb, *op, value),
                })
            }
            Expr::Binary { left, rest } => {
                let mut all = self.known_of(wb, at, left)?;
                for (op, right) in rest {
                    let right = self.known_of(wb, at, right)?;
                    all = self.each_known(&[&all, &right], |ctx, values| {
                        match (&values[0], &values[1]) {
                            // The first error counts, and an open value can be one.
                            (a, _) if *a == OPEN => OPEN,
                            (CellValue::Error(error), _) => CellValue::Error(*error),
                            (_, b) if *b == OPEN => OPEN,
                            (a, b) => ctx.combined(wb, *op, a, b),
                        }
                    })?;
                }
                Some(all)
            }
            Expr::Call { name, args } => {
                if let (PARTS, [Expr::Array(_)]) = (name.as_str(), args.as_slice()) {
                    return self.known_of(wb, at, &args[0]);
                }
                if self.charge_work(parts(expr)).is_some() {
                    return None;
                }
                if self.goal == Goal::Extent && seen::is_always_one(wb, at, expr) {
                    return Some(open_one());
                }
                if let Some(grid) = self.value_of(wb, at, expr) {
                    return Some(grid);
                }
                if self.limit_hit {
                    return None;
                }
                let found = self.known_of_call(wb, at, name, args);
                if !self.limit_hit && seen::is_always_one(wb, at, expr) {
                    // What is not known about it says nothing about its size. It can still be
                    // certain, as one value of a block that has open ones too.
                    return Some(found.filter(Grid::is_one).unwrap_or_else(open_one));
                }
                found
            }
            _ => self.value_of(wb, at, expr),
        }
    }

    /// The cells of a range. One without a result leaves the others as they are.
    fn known_cells(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<Grid> {
        let found = self.certain(Goal::Value, |ctx| {
            let range = ctx.resolve_range_bounds(wb, at, expr)?;
            Some((range, ctx.used_range_end(wb, range)))
        })?;
        let Some((range, (end_row, end_col))) = found else {
            return Some(Grid::error(CellError::Ref));
        };
        let (sheet, r1, c1, r2, c2) = range;
        let size = [(r1, end_row, r2), (c1, end_col, c2)]
            .map(|(from, end, to)| ((end - from) as usize + 1, (to - end) as usize));
        if self.goal == Goal::Extent {
            return self.filled(size, OPEN);
        }
        if let Some(grid) = self.certain(Goal::Value, |ctx| ctx.cells(wb, range)) {
            return Some(grid);
        }
        // The rows and columns after the data are kept once, so none of them may be open.
        let has_more_open = self.range_has(false, sheet, end_row + 1, c1, r2, c2)
            || self.range_has(false, sheet, r1, end_col + 1, end_row, c2);
        if has_more_open || self.limit_hit {
            return self.filled(size, OPEN);
        }
        let before = self.unsupported;
        let mut grid = self.cells(wb, range);
        self.unsupported = before;
        if self.limit_hit || extent(&grid) != size {
            return None;
        }
        if self.charge_work(grid.cells.len() as u64).is_some() {
            return None;
        }
        let cols = grid.cols;
        let mut has_open = false;
        for (index, value) in grid.cells.iter_mut().enumerate() {
            let place = (
                sheet,
                r1 + (index / cols) as u32,
                c1 + (index % cols) as u32,
            );
            if self.unknown_coords.contains(&place) {
                *value = OPEN;
                has_open = true;
            }
        }
        if !has_open {
            // Something else about them is not known.
            return self.filled(size, OPEN);
        }
        grid.place = None;
        Some(grid)
    }

    /// The same for a call that has no result as a whole.
    fn known_of_call(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Option<Grid> {
        match (name, args) {
            (BLOCK, [expr]) => return self.known_of(wb, at, expr),
            ("@APPLY", [function, values @ ..]) if is_lambda(function) => {
                return self.known_of_lambda(wb, at, function, values);
            }
            _ => {}
        }
        if let Some((_, function)) = named_lambda(wb, at, name) {
            return self.known_of_lambda(wb, at, &function, args);
        }
        match (name, args) {
            ("LET", _) => {
                match self.certain(self.goal, |ctx| ctx.without_names(wb, at, args, None))? {
                    Ok(result) => self.known_of(wb, at, &result),
                    // Without names that can be used it is an error.
                    Err(error) => Some(Grid::error(error)),
                }
            }
            ("IF", [which, _] | [which, _, _]) | ("CHOOSE", [which, _, ..]) => {
                let which = self.deciding(wb, at, which)?;
                if which.is_one() {
                    self.known_choice(wb, at, name, &which.first(), args)
                } else {
                    self.known_of_each(wb, at, name, args)
                }
            }
            ("IFERROR" | "IFNA", [value, fallback]) => {
                let is_caught = |value: &CellValue| match value {
                    CellValue::Error(CellError::Na) => true,
                    value => name == "IFERROR" && *value != OPEN && is_error(value),
                };
                let value = self.deciding(wb, at, value)?;
                if !value.is_one() {
                    // Then it is not looked at, which could be more than there is room for.
                    if !value.cells.iter().any(is_caught) && seen::is_always_one(wb, at, fallback) {
                        return Some(moved(value));
                    }
                    let fallback = self.known_of(wb, at, fallback)?;
                    return self.each_known(&[&value, &fallback], |_, values| {
                        match is_caught(&values[0]) {
                            true => values[1].clone(),
                            // Nobody knows whether `IFNA` leaves such an error.
                            false if is_open(&values[0]) => OPEN,
                            false => values[0].clone(),
                        }
                    });
                }
                match value.first() {
                    first if is_caught(&first) => self.known_of(wb, at, fallback),
                    first if is_open(&first) => None,
                    // It is not described whether one value is repeated for a block.
                    _ => (!seen::can_fill(wb, at, fallback) || self.is_one_by_now(wb))
                        .then_some(value),
                }
            }
            ("FILTER", [from, include, rest @ ..]) if rest.len() <= 1 => {
                self.known_of_filter(wb, at, from, include, rest.first())
            }
            // These can leave out errors, and an open value can be one.
            ("TOCOL" | "TOROW", _) if !self.is_zero(wb, at, args, 1) => None,
            // It has as many columns as there are matches, and that depends on the text.
            ("REGEXEXTRACT", _) if !self.is_zero(wb, at, args, 2) => None,
            _ if (0..args.len()).any(|index| moves(name, index)) => {
                self.known_of_moved(wb, at, name, args)
            }
            // One value for each that it gets.
            _ if takes_each(name) => self.known_of_each(wb, at, name, args),
            _ => None,
        }
    }

    /// Whether a setting is certainly zero, which it also is if it is left out.
    fn is_zero(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr], index: usize) -> bool {
        let found = self.certain(Goal::Value, |ctx| ctx.setting(wb, at, args, index, 0.));
        found == Some(Ok(0.))
    }

    fn known_of_lambda(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        function: &Expr,
        args: &[Expr],
    ) -> Option<Grid> {
        self.enter(self.depth)?;
        let body = self.certain(self.goal, |ctx| ctx.applied(wb, at, function, args, false));
        let found = match body {
            Some(Ok(body)) => self.known_of(wb, at, &body),
            // With too many values it is an error.
            Some(Err(error)) => Some(Grid::error(error)),
            None => None,
        };
        self.leave();
        found
    }

    /// The part that `IF` or `CHOOSE` takes for one test.
    fn known_choice(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        which: &CellValue,
        args: &[Expr],
    ) -> Option<Grid> {
        if is_open(which) {
            return None;
        }
        // The same call with the number of each part in its place.
        let numbers = (1..args.len()).map(|index| Expr::Number(index as f64));
        let call = Expr::Call {
            name: name.to_owned(),
            args: std::iter::once(literal(which)).chain(numbers).collect(),
        };
        let chosen = self.value_of(wb, at, &call)?;
        match chosen.first() {
            CellValue::Number(index) => self.known_part(wb, at, args.get(index as usize)?),
            // An error, or FALSE without a third argument.
            _ => Some(chosen),
        }
    }

    /// See [`Self::chosen`].
    fn known_part(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Option<Grid> {
        match arg {
            Expr::Missing => Some(Grid::one(CellValue::Number(0.))),
            _ => self.known_of(wb, at, arg),
        }
    }

    /// Call a function once for each value, as [`Self::one_by_one`] does. Where it does not look
    /// at an open value, as `IF` does not for the part that it leaves, its result is certain.
    fn known_of_each(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Option<Grid> {
        let has_gaps = !known_gaps(name, args);
        let chooses = name == "IF" || name == "CHOOSE";
        let wants_values = self.goal == Goal::Parts;
        let mut given = Vec::with_capacity(args.len());
        let mut places = Vec::new();
        let mut grids = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            if takes_whole(name, index) {
                let whole = wants_values
                    .then(|| self.certain(Goal::Value, |ctx| ctx.whole(wb, at, name, arg, false)));
                given.push(whole.flatten().unwrap_or_else(anything));
                continue;
            }
            given.push(Expr::Missing);
            if *arg != Expr::Missing || chooses {
                places.push(index);
                grids.push(self.known_part(wb, at, arg)?);
            }
        }
        let grids: Vec<&Grid> = grids.iter().collect();
        self.each_known(&grids, |ctx, values| {
            for (&place, value) in places.iter().zip(values) {
                given[place] = told(value);
            }
            ctx.unsupported |= has_gaps;
            ctx.eval_function(wb, at.0, at.1, at.2, name, &given)
        })
    }

    /// `FILTER` with open values in what it takes rows or columns from. What says which ones has to
    /// be certain, and the last argument is only looked at if there are none.
    fn known_of_filter(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        from: &Expr,
        include: &Expr,
        none: Option<&Expr>,
    ) -> Option<Grid> {
        let include = self.deciding(wb, at, include)?;
        if include.cells.iter().any(is_open) {
            return None;
        }
        let from = self.known_of(wb, at, from)?;
        let has_none = include
            .cells
            .iter()
            .all(|value| coerce_bool(value) == Ok(false));
        // Without the last argument it still says whether the sizes go together.
        let call = Expr::Call {
            name: "FILTER".to_owned(),
            args: vec![to_move(from), Expr::Array(Arc::new(include))],
        };
        let found = self.value_of(wb, at, &call)?;
        let is_empty = has_none && found.cells == [CellValue::Error(CellError::Calc)];
        match none {
            Some(none) if is_empty && *none != Expr::Missing => self.known_of(wb, at, none),
            _ => Some(moved(found)),
        }
    }

    /// A function that takes values to other places. Its other arguments have to be certain.
    fn known_of_moved(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Option<Grid> {
        // Values that decide about the order of the rows decide nothing about how many there are.
        let orders = matches!(name, "SORT" | "SORTBY");
        let mut given = args.to_vec();
        let mut blank = args.to_vec();
        for (index, arg) in args.iter().enumerate() {
            if *arg == Expr::Missing {
                continue;
            }
            if !moves(name, index) {
                if self.value_of(wb, at, arg).is_some() {
                    continue;
                }
                // It can still be a certain value of a block that has open ones too.
                let found = self.known_of(wb, at, arg);
                if let Some(grid) = found.filter(|grid| !grid.cells.iter().any(is_open)) {
                    given[index] = Expr::Array(Arc::new(grid));
                    blank[index] = given[index].clone();
                }
                continue;
            }
            let Some(grid) = self.known_of(wb, at, arg) else {
                if self.limit_hit {
                    return None;
                }
                // It can still be one that is not used.
                continue;
            };
            if name == "INDEX" && grid.is_one() && is_open(&grid.first()) {
                // For one error there is one result, whatever the places are.
                return None;
            }
            if orders {
                blank[index] = Expr::Array(Arc::new(self.filled(extent(&grid), CellValue::Empty)?));
            }
            given[index] = to_move(grid);
        }
        let call = |args| Expr::Call {
            name: name.to_owned(),
            args,
        };
        if let Some(grid) = self.value_of(wb, at, &call(given)) {
            return Some(moved(grid));
        }
        if !orders || self.limit_hit {
            return None;
        }
        let grid = self.value_of(wb, at, &call(blank))?;
        match grid.cells.as_slice() {
            // What it is told is wrong for any values.
            [CellValue::Error(_)] => Some(grid),
            _ => self.filled(extent(&grid), OPEN),
        }
    }
}
