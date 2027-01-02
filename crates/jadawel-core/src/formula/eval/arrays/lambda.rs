// SPDX-License-Identifier: MPL-2.0
//! Lexical parameters, callbacks and grouped arrays.
use super::*;
use crate::formula::ast::{without_mark, without_outside, OUTSIDE};

/// The parts that a function with a name of its own may have, with the functions in it.
const MOST_PARTS: u64 = 5_000;
/// A copy takes longer than a look.
pub(super) const WORK_PER_COPY: u64 = 16;
/// The work after which one `LET` or call makes no more copies of functions.
pub(super) const MOST_COPIED: u64 = 20_000 * WORK_PER_COPY;

pub(in crate::formula::eval) fn plain(name: &str) -> &str {
    name.strip_prefix("_xlpm.")
        .or_else(|| name.strip_prefix("_xlop."))
        .unwrap_or(name)
}

pub(in crate::formula::eval) fn is_lambda(expr: &Expr) -> bool {
    matches!(expr, Expr::Call { name, .. } if name == "LAMBDA")
}

/// The letters that count as one more part. Long names, and references to tables and files, are
/// in every copy. Texts and blocks of values are shared by all of them.
const LETTERS_PER_PART: usize = 64;

/// What a copy of this needs, without the parts in it.
fn own_parts(expr: &Expr) -> u64 {
    let letters = match expr {
        Expr::Name(text) | Expr::ExternalInert(text) | Expr::StructuredRef(text) => text.len(),
        Expr::CellRef { sheet, .. } | Expr::RangeRef { sheet, .. } => {
            sheet.as_ref().map_or(0, String::len)
        }
        Expr::Call { name, .. } => name.len(),
        _ => 0,
    };
    1 + (letters / LETTERS_PER_PART) as u64
}

/// How many parts a formula has.
pub(in crate::formula::eval) fn parts(expr: &Expr) -> u64 {
    own_parts(expr)
        + match expr {
            Expr::Unary { expr, .. } | Expr::Spilled(expr) => parts(expr),
            Expr::Binary { left, rest } => {
                parts(left) + rest.iter().map(|(_, right)| parts(right)).sum::<u64>()
            }
            Expr::Call { args, .. } => args.iter().map(parts).sum(),
            _ => 0,
        }
}

/// Whether a formula has at most `left` parts, and none deeper than `depth`. It looks no further
/// than that, and copies nothing.
fn is_small(expr: &Expr, left: &mut u64, depth: usize) -> bool {
    let Some(rest) = left.checked_sub(own_parts(expr)).filter(|_| depth > 0) else {
        return false;
    };
    *left = rest;
    let depth = depth - 1;
    match expr {
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => is_small(expr, left, depth),
        Expr::Binary { left: first, rest } => {
            is_small(first, left, depth)
                && rest.iter().all(|(_, right)| is_small(right, left, depth))
        }
        Expr::Call { args, .. } => args.iter().all(|arg| is_small(arg, left, depth)),
        _ => true,
    }
}

/// Whether a function is small enough to be copied.
fn can_copy(function: &Expr, depth: usize) -> bool {
    let mut left = MOST_PARTS;
    is_small(function, &mut left, depth)
}

/// Mark the names that a function does not give itself.
fn close(expr: &mut Expr, own: &mut Vec<String>) {
    match expr {
        Expr::Name(name) => {
            if !name.ends_with(OUTSIDE) && !own.iter().any(|own| same_name(own, plain(name))) {
                name.push(OUTSIDE);
            }
        }
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => close(expr, own),
        Expr::Binary { left, rest } => {
            close(left, own);
            for (_, right) in rest {
                close(right, own);
            }
        }
        Expr::Call { name, args } => {
            let known = own.len();
            let last = args.len().saturating_sub(1);
            let (is_let, is_lambda) = (name == "LET", name == "LAMBDA");
            let mut next = None;
            for (index, arg) in args.iter_mut().enumerate() {
                let gives = index < last && (is_lambda || is_let && index % 2 == 0);
                if let (true, Expr::Name(name)) = (gives, &*arg) {
                    let name = plain(name).to_owned();
                    if is_lambda {
                        own.push(name);
                    } else {
                        next = Some(name);
                    }
                    continue;
                }
                close(arg, own);
                // A value does not know its own name.
                own.extend(next.take());
            }
            own.truncate(known);
        }
        _ => {}
    }
}

pub(in crate::formula) fn named_lambda(
    wb: &Workbook,
    at: CellCoord,
    name: &str,
) -> Option<(usize, Expr)> {
    defined_lambda(wb, at, without_user_defined(name))
}

/// The name of a function without what a file puts before one that is not of Excel. That is there
/// once: what comes after it is the name, also if it starts the same way.
pub(in crate::formula) fn without_user_defined(name: &str) -> &str {
    name.strip_prefix("_XLUDF.").unwrap_or(name)
}

/// The function with exactly this name in the workbook.
pub(in crate::formula) fn defined_lambda(
    wb: &Workbook,
    at: CellCoord,
    name: &str,
) -> Option<(usize, Expr)> {
    let sheet = at.0;
    if wb.defined_names.is_empty() && wb.sheets.get(sheet)?.local_names.is_empty() {
        return None;
    }
    let key = if wb.resolve_name(sheet, name).is_some() {
        name
    } else {
        if crate::formula::functions::function(name).is_some() {
            return None;
        }
        wb.sheets
            .get(sheet)?
            .local_names
            .keys()
            .chain(wb.defined_names.keys())
            .find(|key| same_name(key, name))?
    };
    let (scope, def) = lines::definition(wb, at, key)?;
    matches!(&def, Expr::Call { name, .. } if name == "LAMBDA").then_some((scope, def))
}

/// What a `LAMBDA` works out and the names of its parameters, if it can be called with this many
/// values.
pub(super) fn signature(function: &Expr, given: usize) -> Attempt<(&Expr, Vec<&str>)> {
    let Expr::Call { name, args } = function else {
        return Err(CellError::Value);
    };
    let (body, params) = args.split_last().ok_or(CellError::Value)?;
    if name != "LAMBDA" || given > params.len() || params.len() > 253 {
        return Err(CellError::Value);
    }
    let mut names: Vec<&str> = Vec::with_capacity(params.len());
    for (index, param) in params.iter().enumerate() {
        let Expr::Name(name) = param else {
            return Err(CellError::Value);
        };
        let is_left_out = index >= given && !name.starts_with("_xlop.");
        let is_there = |other: &&str| same_name(plain(name), plain(other));
        if is_left_out || names.iter().any(is_there) {
            return Err(CellError::Value);
        }
        names.push(name);
    }
    Ok((body, names))
}

fn array(grid: Grid) -> Expr {
    Expr::Array(Arc::new(grid))
}

impl EvalCtx<'_, '_> {
    pub(super) fn lambda_call(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> Option<Attempt<Grid>> {
        Some(match (name, args) {
            ("LAMBDA", _) => Err(CellError::Calc),
            ("ISOMITTED", [arg]) => Ok(Grid::one(CellValue::Bool(*arg == Expr::Missing))),
            ("@APPLY", [function, values @ ..]) if is_lambda(function) => {
                self.invoke(wb, at, function, values)
            }
            // Excel may know a function here that this does not, such as the result of another.
            ("@APPLY", _) => {
                self.unsupported = true;
                Err(CellError::Value)
            }
            ("PERCENTOF", [part, whole]) => {
                let mut sum =
                    |arg: &Expr| self.call(wb, at, "SUM", std::slice::from_ref(arg)).first();
                let (a, b) = (sum(part), sum(whole));
                Ok(Grid::one(self.eval_binary(wb, BinaryOp::Div, a, b)))
            }
            ("GROUPBY" | "PIVOTBY", _) => self.summary(wb, at, name == "PIVOTBY", args),
            ("MAP" | "REDUCE" | "SCAN" | "BYROW" | "BYCOL" | "MAKEARRAY", _) => {
                self.helper(wb, at, name, args)
            }
            ("PERCENTOF" | "ISOMITTED", _) => Err(CellError::Value),
            _ => {
                let (_, function) = named_lambda(wb, at, name)?;
                self.invoke(wb, at, &function, args)
            }
        })
    }

    /// Count one more call of a `LAMBDA`, or `None` if there are too many. [`Self::leave`] ends it.
    pub(in crate::formula::eval) fn enter(&mut self, depth: usize) -> Option<()> {
        // Keep headroom for evaluating the terminating test and its arguments.
        if self.lambda_depth >= 12
            || depth >= self.limits.max_depth.min(40)
            || self.lambda_calls >= 1024
        {
            tracing::debug!(depth = self.lambda_depth, "lambda evaluation limit reached");
            return None;
        }
        self.lambda_calls += 1;
        self.lambda_depth += 1;
        Some(())
    }

    pub(in crate::formula::eval) fn leave(&mut self) {
        self.lambda_depth -= 1;
        if self.lambda_depth == 0 {
            self.lambda_calls = 0;
        }
    }

    /// A `LAMBDA` that can be put in another place of the formula and still means the same.
    pub(super) fn closed(&mut self, function: &Expr) -> Attempt<Expr> {
        if !can_copy(function, self.limits.max_depth) {
            return Err(self.hit_limit());
        }
        let mut function = function.clone();
        close(&mut function, &mut Vec::new());
        Ok(function)
    }

    fn invoke(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        function: &Expr,
        args: &[Expr],
    ) -> Attempt<Grid> {
        self.enter(self.depth).ok_or(CellError::Num)?;
        let result = self.apply_lambda(wb, at, function, args);
        self.leave();
        result
    }

    fn apply_lambda(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        function: &Expr,
        args: &[Expr],
    ) -> Attempt<Grid> {
        if let Expr::Name(name) = function {
            let name = without_outside(name);
            let name = name.strip_prefix("_xleta.").unwrap_or(name);
            if let Some((_, def)) = named_lambda(wb, at, name) {
                return self.apply_lambda(wb, at, &def, args);
            }
            return Ok(self.call(wb, at, &name.to_ascii_uppercase(), args));
        }
        let body = self.applied(wb, at, function, args, false)?;
        Ok(self.grid(wb, at, &body))
    }

    /// What a `LAMBDA` works out, with these in the place of its parameters. `is_placed` if that
    /// takes the place of the call in the formula. Then cells stay cells, as in `LET`.
    pub(in crate::formula::eval) fn applied(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        function: &Expr,
        args: &[Expr],
        is_placed: bool,
    ) -> Attempt<Expr> {
        let (body, params) = signature(function, args.len())?;
        let mut body = body.clone();
        let mut work = 0;
        for (i, n) in params.into_iter().enumerate() {
            let value = match args.get(i) {
                None | Some(Expr::Missing) => Expr::Missing,
                Some(Expr::Array(grid)) => Expr::Array(grid.clone()),
                Some(arg) if is_lambda(arg) => self.closed(arg)?,
                Some(arg) if is_placed && is_reference(arg) => arg.clone(),
                Some(arg) => self.named_value(wb, at, arg, |grid| {
                    if is_placed {
                        in_place(wb, grid)
                    } else {
                        array(grid)
                    }
                }),
            };
            substitute(&mut body, n, &value, &mut work);
            if is_lambda(&value) && work > MOST_COPIED {
                return Err(self.hit_limit());
            }
        }
        if let Some(error) = self.charge_work(work) {
            return Err(error);
        }
        Ok(body)
    }

    fn callback(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        function: &Expr,
        args: &[Expr],
    ) -> CellValue {
        match self.invoke(wb, at, function, args) {
            Ok(grid) if grid.is_one() => grid.first(),
            Ok(_) => CellValue::Error(CellError::Calc),
            Err(e) => CellValue::Error(e),
        }
    }

    fn helper(&mut self, wb: &Workbook, at: CellCoord, name: &str, args: &[Expr]) -> Attempt<Grid> {
        let (function, inputs) = args.split_last().ok_or(CellError::Value)?;
        match (name, inputs) {
            ("MAP", [_, ..]) => {
                let grids: Vec<_> = inputs.iter().map(|arg| self.grid(wb, at, arg)).collect();
                if grids.iter().any(|g| g.size() != grids[0].size()) {
                    return Err(CellError::Value);
                }
                Ok(self.each(&grids.iter().collect::<Vec<_>>(), |ctx, values| {
                    let args: Vec<_> = values.iter().map(literal).collect();
                    ctx.callback(wb, at, function, &args)
                }))
            }
            ("MAKEARRAY", [_, _]) => {
                let (rows, cols) = self.size(wb, at, inputs).map_err(|e| {
                    if e == CellError::Calc {
                        CellError::Value
                    } else {
                        e
                    }
                })?;
                let mut cells = Vec::with_capacity(rows * cols);
                for i in 1..=rows {
                    for j in 1..=cols {
                        if let Some(error) = self.tick() {
                            return Err(error);
                        }
                        cells.push(self.callback(
                            wb,
                            at,
                            function,
                            &[Expr::Number(i as f64), Expr::Number(j as f64)],
                        ));
                    }
                }
                Ok(Grid::new(rows, cols, cells))
            }
            ("BYROW" | "BYCOL", [input]) => {
                let mut grid = self.grid(wb, at, input);
                if name == "BYCOL" {
                    grid = grid.transposed();
                }
                // Only the first of the lines that are not kept would be worked out.
                self.unsupported |= grid.more_rows > 0;
                let mut cells = Vec::with_capacity(grid.rows);
                for row in 0..grid.rows {
                    let row = grid.rows_at(&[row]);
                    let arg = array(if name == "BYCOL" {
                        row.transposed()
                    } else {
                        row
                    });
                    cells.push(self.callback(wb, at, function, &[arg]));
                }
                let result = Grid::new(grid.rows, 1, cells);
                Ok(if name == "BYCOL" {
                    result.transposed()
                } else {
                    result
                })
            }
            ("REDUCE" | "SCAN", [initial, input]) => {
                let grid = self.grid(wb, at, input);
                // Each value counts, and those that are not kept are not gone through.
                self.unsupported |= grid.is_cut();
                let mut acc = self.grid(wb, at, initial).first();
                let mut cells = Vec::new();
                for (i, value) in grid.cells.iter().enumerate() {
                    acc = if i == 0 && *initial == Expr::Missing {
                        value.clone()
                    } else {
                        self.callback(wb, at, function, &[literal(&acc), literal(value)])
                    };
                    if name == "SCAN" {
                        cells.push(acc.clone());
                    }
                }
                Ok(if name == "SCAN" {
                    Grid::new(grid.rows, grid.cols, cells)
                } else {
                    Grid::one(acc)
                })
            }
            _ => Err(CellError::Value),
        }
    }
}

#[derive(Default)]
struct Groups {
    ids: HashMap<String, usize>,
    labels: Vec<Vec<CellValue>>,
}

impl Groups {
    fn insert(&mut self, grid: &Grid, row: usize) -> usize {
        let values = &grid.cells[row * grid.cols..(row + 1) * grid.cols];
        *self.ids.entry(row_key(values)).or_insert_with(|| {
            self.labels.push(values.to_vec());
            self.labels.len() - 1
        })
    }

    fn order(&self, sort: f64, total: f64) -> Attempt<Vec<usize>> {
        if !matches!(total, -1.0 | 0.0 | 1.0) || sort.abs() != 1. {
            return Err(CellError::Value);
        }
        let mut ids: Vec<_> = (0..self.labels.len()).collect();
        ids.sort_by(|&a, &b| {
            self.labels[a]
                .iter()
                .zip(&self.labels[b])
                .map(|(x, y)| {
                    SortKey::of(x).order(&SortKey::of(y), sort < 0., |a, b| {
                        a.to_lowercase().cmp(&b.to_lowercase())
                    })
                })
                .find(|order| !order.is_eq())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if total > 0. {
            ids.push(TOTAL);
        }
        if total < 0. {
            ids.insert(0, TOTAL);
        }
        Ok(ids)
    }
}
const TOTAL: usize = usize::MAX;

impl EvalCtx<'_, '_> {
    fn summary(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        pivot: bool,
        args: &[Expr],
    ) -> Attempt<Grid> {
        let f = 2 + usize::from(pivot);
        let filter_index = if pivot { 9 } else { 6 };
        if args.len() <= f || args.len() > filter_index + 1 {
            return Err(CellError::Value);
        }
        let mut rows = self.grid(wb, at, &args[0]);
        let mut cols = pivot.then(|| self.grid(wb, at, &args[1]));
        let mut values = self.grid(wb, at, &args[f - 1]);
        let function = &args[f];
        let mut filter = args
            .get(filter_index)
            .filter(|a| **a != Expr::Missing)
            .map(|arg| self.grid(wb, at, arg));
        let height = rows.size().0;
        let mut beside = cols.iter().chain(&filter);
        if values.size().0 != height || beside.any(|g| g.size().0 != height || g.cols != 1) {
            return Err(CellError::Value);
        }
        // Some of them can have data where the others are blank.
        let mut parts: Vec<&mut Grid> = [&mut rows, &mut values]
            .into_iter()
            .chain(&mut cols)
            .chain(&mut filter)
            .collect();
        let kept = parts.iter().map(|part| part.rows).max().unwrap_or(0);
        for part in &mut parts {
            if kept.saturating_mul(part.cols) > self.limits.max_range_elements {
                return Err(self.hit_limit());
            }
            part.keep_rows(kept);
        }
        // What is not known can be in any group, or in none.
        let mut grids = [&rows].into_iter().chain(&cols).chain(&filter);
        self.unsupported |= grids.any(|grid| grid.cells.iter().any(unknown));
        let auto = matches!(values.first(), CellValue::Text(_))
            && values.rows > 1
            && matches!(values.at(1, 0), CellValue::Number(_));
        let headers = self.setting(wb, at, args, f + 1, if auto { 3. } else { 0. })?;
        if !matches!(headers, 0.0 | 1.0 | 2.0 | 3.0) {
            return Err(CellError::Value);
        }
        let start = usize::from(headers == 1. || headers == 3.);
        let rt = self.setting(wb, at, args, f + 2, 1.)?;
        let rs = self.setting(wb, at, args, f + 3, 1.)?;
        let ct = if pivot {
            self.setting(wb, at, args, 7, 1.)?
        } else {
            0.
        };
        let cs = if pivot {
            self.setting(wb, at, args, 8, 1.)?
        } else {
            1.
        };
        let mut vertical = Groups::default();
        let mut horizontal = Groups::default();
        let percent = matches!(function, Expr::Name(n)
            if ["PERCENTOF", "_xleta.PERCENTOF"]
                .iter()
                .any(|name| without_mark(n).eq_ignore_ascii_case(name)));
        let mut buckets: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        for i in start..rows.rows {
            if let Some(e) = self.tick() {
                return Err(e);
            }
            if let Some(mask) = &filter {
                if !coerce_bool(mask.at(i, 0))? {
                    continue;
                }
            }
            let r = vertical.insert(&rows, i);
            let c = cols.as_ref().map_or(0, |g| horizontal.insert(g, i));
            buckets.entry((r, c)).or_default().push(i);
            if rt != 0. {
                buckets.entry((TOTAL, c)).or_default().push(i);
            }
            if ct != 0. {
                buckets.entry((r, TOTAL)).or_default().push(i);
            }
            if (rt != 0. && ct != 0.) || percent {
                buckets.entry((TOTAL, TOTAL)).or_default().push(i);
            }
        }
        if vertical.labels.is_empty() {
            return Err(CellError::Calc);
        }
        let row_ids = vertical.order(rs, rt)?;
        let col_ids = if pivot {
            horizontal.order(cs, ct)?
        } else {
            vec![0]
        };
        let heading = pivot || headers >= 2.;
        let height = row_ids.len() + usize::from(heading);
        let width = rows
            .cols
            .saturating_add(values.cols.saturating_mul(col_ids.len()));
        if height.saturating_mul(width) > self.limits.max_range_elements
            || width > MAX_EXCEL_COLS as usize
        {
            return Err(CellError::Num);
        }
        let mut cells = Vec::with_capacity(height * width);
        let total = CellValue::Text("Total".into());
        if heading {
            for j in 0..rows.cols {
                cells.push(if headers == 3. {
                    rows.at(0, j).clone()
                } else {
                    CellValue::Text("".into())
                });
            }
            for &c in &col_ids {
                for j in 0..values.cols {
                    cells.push(if c == TOTAL {
                        total.clone()
                    } else if pivot {
                        horizontal.labels[c][0].clone()
                    } else if headers == 3. {
                        values.at(0, j).clone()
                    } else {
                        CellValue::Text(format!("Value {}", j + 1).into())
                    });
                }
            }
        }
        // Share the denominator across groups instead of summing every input for each group.
        let mut denominators = Vec::new();
        if percent {
            let all = &buckets[&(TOTAL, TOTAL)];
            for j in 0..values.cols {
                let column = array(Grid::new(
                    all.len(),
                    1,
                    all.iter().map(|&i| values.at(i, j).clone()).collect(),
                ));
                denominators.push(literal(&self.call(wb, at, "SUM", &[column]).first()));
            }
        }
        for r in row_ids {
            if r == TOTAL {
                cells.push(total.clone());
                cells.extend(std::iter::repeat_n(
                    CellValue::Text("".into()),
                    rows.cols - 1,
                ));
            } else {
                cells.extend_from_slice(&vertical.labels[r]);
            }
            for &c in &col_ids {
                for j in 0..values.cols {
                    let Some(indices) = buckets.get(&(r, c)) else {
                        cells.push(CellValue::Text("".into()));
                        continue;
                    };
                    let column = |ids: &[usize]| {
                        array(Grid::new(
                            ids.len(),
                            1,
                            ids.iter().map(|&i| values.at(i, j).clone()).collect(),
                        ))
                    };
                    let mut params = vec![column(indices)];
                    if let Some(total) = denominators.get(j) {
                        params.push(total.clone());
                    }
                    cells.push(self.callback(wb, at, function, &params));
                }
            }
        }
        Ok(Grid::new(height, width, cells))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Vec<Expr>) -> Expr {
        Expr::Call {
            name: name.into(),
            args,
        }
    }

    /// A function without parameters that gives this.
    fn function(body: Expr) -> Expr {
        call("LAMBDA", vec![body])
    }

    /// `SUM(f,f,...)` with this in the place of each `f`, and the work for it.
    fn copies(count: usize, value: &Expr) -> (Vec<Expr>, u64) {
        let mut sum = call("SUM", vec![Expr::Name("f".into()); count]);
        let mut work = 0;
        substitute(&mut sum, "f", value, &mut work);
        let Expr::Call { args, .. } = sum else {
            unreachable!();
        };
        (args, work)
    }

    #[test]
    fn copies_of_a_function_share_its_long_text() {
        let text: Arc<str> = "x".repeat(MAX_CELL_TEXT_CHARS).into();
        let value = function(literal(&CellValue::Text(text.clone())));
        // Two owners: this one, and the function.
        assert_eq!(Arc::strong_count(&text), 2);
        let (copied, work) = copies(1_000, &value);
        assert!(work <= MOST_COPIED);
        assert!(copied.iter().all(|one| *one == value));
        assert_eq!(Arc::strong_count(&text), 1_002);
        // Copies of copies have the same text, too.
        let (again, _) = copies(10, &function(call("SUM", copied[..10].to_vec())));
        assert_eq!(Arc::strong_count(&text), 1_102);
        drop((copied, again));
        assert_eq!(Arc::strong_count(&text), 2);
    }

    #[test]
    fn long_names_count_before_they_are_copied() {
        let long = "x".repeat(8_000);
        for value in [
            Expr::Name(long.clone()),
            Expr::StructuredRef(long.clone()),
            Expr::ExternalInert(long.clone()),
            Expr::CellRef {
                sheet: Some(long.clone()),
                row: 0,
                col: 0,
            },
        ] {
            let value = function(value);
            let each = parts(&value);
            assert!(each > 8_000 / LETTERS_PER_PART as u64);
            let (copied, work) = copies(1_000, &value);
            assert!(work > MOST_COPIED, "the result must not be used");
            let made = copied.iter().filter(|one| **one == value).count() as u64;
            assert!(made > 0 && made * each * WORK_PER_COPY <= MOST_COPIED);
        }
        // Many of them in one function are refused without a copy.
        let many = call("SUM", vec![Expr::Name(long); 100]);
        assert!(!can_copy(&many, 64));
        let few = call("SUM", vec![Expr::Name("x".into()); 100]);
        assert!(can_copy(&few, 64));
        assert!(!can_copy(&few, 1));
    }
}
