// SPDX-License-Identifier: MPL-2.0
//! Formulas that give a block of values: `FILTER`, `SORT`, `UNIQUE`, `SEQUENCE`, `LET`,
//! `XLOOKUP` and what is worked out with their results, one value at a time.
use super::*;
use crate::formula::ast::Grid;

/// Functions whose result can be more than one cell. The second half is not worked out
/// here, but is saved so that Excel spills it.
const SPILLING: &[&str] = &[
    "FILTER",
    "RANDARRAY",
    "SEQUENCE",
    "SORT",
    "SORTBY",
    "TRANSPOSE",
    "UNIQUE",
    "BYCOL",
    "BYROW",
    "CHOOSECOLS",
    "CHOOSEROWS",
    "DROP",
    "EXPAND",
    "FREQUENCY",
    "GROUPBY",
    "HSTACK",
    "LINEST",
    "LOGEST",
    "MAKEARRAY",
    "MAP",
    "MINVERSE",
    "MMULT",
    "MODE.MULT",
    "MUNIT",
    "PIVOTBY",
    "SCAN",
    "STOCKHISTORY",
    "TAKE",
    "TEXTSPLIT",
    "TOCOL",
    "TOROW",
    "TREND",
    "TRIMRANGE",
    "VSTACK",
    "WRAPCOLS",
    "WRAPROWS",
];

/// Those that older versions of Excel have, for formulas with a fixed block of cells.
const OLDER: &[&str] = &[
    "FREQUENCY",
    "LINEST",
    "LOGEST",
    "MINVERSE",
    "MMULT",
    "MODE.MULT",
    "MUNIT",
    "TRANSPOSE",
    "TREND",
];

/// Whether a formula has something that only came with formulas that fill the cells they
/// need.
pub(crate) fn is_newer(formula: &str) -> bool {
    fn newer(expr: &Expr) -> bool {
        match expr {
            Expr::Spilled(_) => true,
            Expr::Unary { expr, .. } => newer(expr),
            Expr::Binary { left, right, .. } => newer(left) || newer(right),
            Expr::Call { name, args } => {
                (SPILLING.contains(&&**name) && !OLDER.contains(&&**name)) || args.iter().any(newer)
            }
            _ => false,
        }
    }
    parse_formula(formula, EvalLimits::default().max_depth).is_ok_and(|expr| newer(&expr))
}

/// Whether a function takes this argument as a whole, not one cell of it at a time.
fn takes_whole(name: &str, index: usize) -> bool {
    match name {
        "SUM" | "AVERAGE" | "MIN" | "MAX" | "MEDIAN" | "COUNT" | "COUNTA" | "COUNTBLANK"
        | "PRODUCT" | "SUMPRODUCT" | "AND" | "OR" | "XOR" | "CONCAT" | "TEXTJOIN" | "ROWS"
        | "COLUMNS" | "SINGLE" => true,
        "SUBTOTAL" => index > 0,
        "COUNTIF" | "INDEX" => index == 0,
        "SUMIF" | "AVERAGEIF" => index != 1,
        "VLOOKUP" | "MATCH" => index == 1,
        _ => false,
    }
}

fn is_reference(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::CellRef { .. } | Expr::RangeRef { .. } | Expr::Spilled(_)
    )
}

/// Whether an argument is a name that stands for cells.
fn names_cells(wb: &Workbook, at: CellCoord, expr: &Expr) -> bool {
    let Expr::Name(name) = expr else {
        return false;
    };
    wb.resolve_name(at.0, name)
        .and_then(|(_, def)| parse_formula(def, EvalLimits::default().max_depth).ok())
        .is_some_and(|def| is_reference(&def))
}

/// Whether an argument has to be worked out as a block even where one value is expected.
pub(super) fn has_blocks(expr: &Expr) -> bool {
    match expr {
        Expr::Array(_) | Expr::Spilled(_) => true,
        Expr::Unary { expr, .. } => has_blocks(expr),
        Expr::Binary { left, right, .. } => has_blocks(left) || has_blocks(right),
        Expr::Call { name, args } => {
            matches!(name.as_str(), "LET" | "XLOOKUP" | "XMATCH")
                || SPILLING.contains(&name.as_str())
                || args.iter().any(has_blocks)
        }
        _ => false,
    }
}

/// Whether a formula that somebody types fills more than its own cell, or has to work
/// with blocks on its way. Whole columns alone stay one value, that of the same row.
pub(crate) fn gives_block(wb: &Workbook, at: CellCoord, formula: &str) -> bool {
    let Ok(mut expr) = parse_formula(formula, EvalLimits::default().max_depth) else {
        return false;
    };
    tables::resolve(wb, at, &mut expr);
    block(wb, at, &expr, &mut Vec::new(), 0)
}

fn block(
    wb: &Workbook,
    at: CellCoord,
    expr: &Expr,
    names: &mut Vec<(String, bool)>,
    depth: usize,
) -> bool {
    match expr {
        Expr::Array(grid) => grid.cells.len() > 1,
        Expr::Spilled(_) => true,
        Expr::RangeRef {
            start_row,
            start_col,
            end_row,
            end_col,
            ..
        } => {
            (start_row, start_col) != (end_row, end_col)
                && (*start_row, *end_row) != (0, MAX_EXCEL_ROWS - 1)
                && (*start_col, *end_col) != (0, MAX_EXCEL_COLS - 1)
        }
        Expr::Name(name) => {
            if let Some((_, block)) = names.iter().rev().find(|(n, _)| same_name(n, name)) {
                return *block;
            }
            let Some((scope, def)) = wb.resolve_name(at.0, name).filter(|_| depth < 8) else {
                return false;
            };
            let Ok(mut def) = parse_formula(def, EvalLimits::default().max_depth) else {
                return false;
            };
            let at = (scope, at.1, at.2);
            tables::resolve(wb, at, &mut def);
            block(wb, at, &def, &mut Vec::new(), depth + 1)
        }
        Expr::Unary { expr, .. } => block(wb, at, expr, names, depth),
        Expr::Binary { left, right, .. } => {
            block(wb, at, left, names, depth) || block(wb, at, right, names, depth)
        }
        Expr::Call { name, args } => match name.as_str() {
            "LET" => {
                let known = names.len();
                let mut found = false;
                for (i, arg) in args.iter().enumerate() {
                    if i % 2 == 0 && i + 1 < args.len() {
                        continue;
                    }
                    let is_block = block(wb, at, arg, names, depth);
                    match args.get(i.wrapping_sub(1)) {
                        Some(Expr::Name(name)) if i % 2 == 1 => {
                            names.push((name.clone(), is_block));
                            found |= has_blocks(arg) && is_block;
                        }
                        _ => found |= is_block,
                    }
                }
                names.truncate(known);
                found
            }
            "XLOOKUP" => {
                let wide = |arg: &Expr| {
                    matches!(arg, Expr::RangeRef { start_row, start_col, end_row, end_col, .. }
                        if start_row != end_row && start_col != end_col)
                };
                args.iter().any(has_spilling_call)
                    || args
                        .first()
                        .is_some_and(|arg| block(wb, at, arg, names, depth))
                    || args.get(2).is_some_and(wide)
            }
            "XMATCH" => {
                args.iter().any(has_spilling_call)
                    || args
                        .first()
                        .is_some_and(|arg| block(wb, at, arg, names, depth))
            }
            // These two work with blocks in every version of Excel.
            "SUMPRODUCT" | "SINGLE" => args.iter().any(has_spilling_call),
            "INDEX" if args.iter().skip(1).any(|arg| *arg == Expr::Number(0.)) => true,
            _ if SPILLING.contains(&name.as_str()) => true,
            _ => args.iter().enumerate().any(|(i, arg)| {
                // `SUM(A1:A3)` is one value and no work for this, `SUM(A1:A3*2)` is.
                let plain = is_reference(arg) || matches!(arg, Expr::Name(_) | Expr::Array(_));
                !(plain && takes_whole(name, i) && !matches!(arg, Expr::Spilled(_)))
                    && block(wb, at, arg, names, depth)
            }),
        },
        _ => false,
    }
}

fn has_spilling_call(expr: &Expr) -> bool {
    match expr {
        Expr::Spilled(_) => true,
        Expr::Unary { expr, .. } => has_spilling_call(expr),
        Expr::Binary { left, right, .. } => has_spilling_call(left) || has_spilling_call(right),
        Expr::Call { name, args } => {
            SPILLING.contains(&name.as_str()) || args.iter().any(has_spilling_call)
        }
        _ => false,
    }
}

fn same_name(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || (!a.is_ascii() && a.to_lowercase() == b.to_lowercase())
}

/// A value as a part of a formula.
pub(super) fn literal(value: &CellValue) -> Expr {
    match value {
        CellValue::Number(n) => Expr::Number(*n),
        CellValue::Text(text) => Expr::Text(text.to_string()),
        CellValue::Bool(b) => Expr::Bool(*b),
        CellValue::Error(error) => Expr::Error(*error),
        CellValue::Empty | CellValue::RichText(_) => {
            Expr::Array(Arc::new(Grid::one(value.clone())))
        }
    }
}

/// Put `value` where a formula uses `name`, and count the parts that were looked at.
fn substitute(expr: &mut Expr, name: &str, value: &Expr, work: &mut u64) {
    *work += 1;
    match expr {
        Expr::Name(n) if same_name(n, name) => *expr = value.clone(),
        Expr::Unary { expr, .. } => substitute(expr, name, value, work),
        Expr::Binary { left, right, .. } => {
            substitute(left, name, value, work);
            substitute(right, name, value, work);
        }
        Expr::Call { name: call, args } => {
            let is_let = call == "LET";
            let last = args.len().saturating_sub(1);
            let mut again = false;
            for (i, arg) in args.iter_mut().enumerate() {
                if is_let && i % 2 == 0 && i < last {
                    // From its own value on, the inner name is what counts.
                    again |= matches!(arg, Expr::Name(n) if same_name(n, name));
                    continue;
                }
                substitute(arg, name, value, work);
                if again {
                    break;
                }
            }
        }
        _ => {}
    }
}

/// The order of `SORT`: numbers, texts, FALSE and TRUE, errors. Blank cells are always
/// at the end.
#[derive(PartialEq, Clone)]
enum SortKey {
    Number(f64),
    Text(String),
    Bool(bool),
    Error,
    Blank,
}

impl SortKey {
    fn of(value: &CellValue) -> Self {
        match value {
            CellValue::Empty => Self::Blank,
            CellValue::Number(n) => Self::Number(*n),
            CellValue::Bool(b) => Self::Bool(*b),
            CellValue::Error(_) => Self::Error,
            text => Self::Text(text.to_plain_string().to_lowercase()),
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Number(_) => 0,
            Self::Text(_) => 1,
            Self::Bool(_) => 2,
            Self::Error => 3,
            Self::Blank => 4,
        }
    }

    fn order(&self, other: &Self, down: bool) -> std::cmp::Ordering {
        use std::cmp::Ordering::Equal;
        let order = match (self, other) {
            (Self::Number(a), Self::Number(b)) if a == b => Equal,
            (Self::Number(a), Self::Number(b)) => a.total_cmp(b),
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        };
        if down && *self != Self::Blank && *other != Self::Blank {
            order.reverse()
        } else {
            order
        }
    }
}

/// The rows of a block in the order of their keys, the first key first.
fn sorted(rows: usize, keys: &[(Vec<SortKey>, bool)]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..rows).collect();
    order.sort_by(|&a, &b| {
        keys.iter()
            .map(|(key, down)| key[a].order(&key[b], *down))
            .find(|order| order.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    order
}

/// What makes two rows the same for `UNIQUE`, which does not see upper and lower case.
fn row_key(row: &[CellValue]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for value in row {
        let _ = match value {
            CellValue::Empty => write!(out, "e;"),
            CellValue::Number(n) => write!(out, "n{};", snap_to_15_significant_digits(*n) + 0.),
            CellValue::Bool(b) => write!(out, "b{b};"),
            CellValue::Error(e) => write!(out, "x{e};"),
            text => {
                let text = text.to_plain_string().to_lowercase();
                write!(out, "t{}:{text};", text.len())
            }
        };
    }
    out
}

/// A block, or the cells that hold it. Large ranges are only read where they are needed.
enum Source {
    Cells(RangeKey),
    Block(Grid),
}

impl Source {
    fn size(&self) -> (usize, usize) {
        match self {
            Self::Cells((_, r1, c1, r2, c2)) => ((r2 - r1) as usize + 1, (c2 - c1) as usize + 1),
            Self::Block(grid) => (grid.rows, grid.cols),
        }
    }
}

type Attempt<T> = std::result::Result<T, CellError>;

impl EvalCtx<'_, '_> {
    /// Everything that a formula gives, where [`Self::eval_expr`] gives one value.
    pub(super) fn grid(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Grid {
        if let Some(error) = self.tick() {
            return Grid::error(error);
        }
        self.depth += 1;
        let grid = if self.depth > self.limits.max_depth {
            Grid::error(self.hit_limit())
        } else {
            self.grid_inner(wb, at, expr)
        };
        self.depth -= 1;
        grid
    }

    fn grid_inner(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Grid {
        match expr {
            Expr::Array(grid) => (**grid).clone(),
            Expr::RangeRef { .. } | Expr::Spilled(_) => {
                match self.resolve_range_bounds(wb, at.0, expr) {
                    Some(range) => self.cells(wb, range),
                    None => Grid::error(CellError::Ref),
                }
            }
            Expr::Name(name) => {
                let named = wb.resolve_name(at.0, name).and_then(|(scope, def)| {
                    let mut def = parse_formula(def, self.limits.max_depth).ok()?;
                    let at = (scope, at.1, at.2);
                    tables::resolve(wb, at, &mut def);
                    Some((at, def))
                });
                match named {
                    Some((at, def)) => self.grid(wb, at, &def),
                    None => Grid::one(self.eval_expr(wb, at.0, at.1, at.2, expr)),
                }
            }
            Expr::Unary { op, expr } => {
                let mut grid = self.grid(wb, at, expr);
                for value in &mut grid.cells {
                    if let Some(error) = self.tick() {
                        return Grid::error(error);
                    }
                    *value = eval_unary(*op, value);
                }
                grid
            }
            Expr::Binary { op, left, right } => {
                let left = self.grid(wb, at, left);
                let right = self.grid(wb, at, right);
                self.each(&[&left, &right], |_, values| {
                    match (&values[0], &values[1]) {
                        (CellValue::Error(e), _) | (_, CellValue::Error(e)) => CellValue::Error(*e),
                        _ => eval_binary(*op, values[0].clone(), values[1].clone()),
                    }
                })
            }
            Expr::Call { name, args } => self.call(wb, at, name, args),
            _ => Grid::one(self.eval_expr(wb, at.0, at.1, at.2, expr)),
        }
    }

    /// The values of a range. One that reaches the edge of the sheet ends with the data.
    fn cells(&mut self, wb: &Workbook, range: RangeKey) -> Grid {
        let (sheet, r1, c1, r2, c2) = range;
        let (r2, c2) = used_end(wb, r2, c2);
        if r2 < r1 || c2 < c1 {
            return Grid::one(CellValue::Empty);
        }
        let expr = Expr::RangeRef {
            sheet: None,
            start_row: r1,
            start_col: c1,
            end_row: r2,
            end_col: c2,
        };
        let cells = self.collect_range_values(wb, sheet, &expr, true);
        let (rows, cols) = ((r2 - r1) as usize + 1, (c2 - c1) as usize + 1);
        if cells.len() == rows * cols {
            Grid { rows, cols, cells }
        } else {
            Grid::one(cells.into_iter().next().unwrap_or_default())
        }
    }

    /// Work out one value for each place, with a single row, column or value repeated.
    fn each(
        &mut self,
        grids: &[&Grid],
        mut value: impl FnMut(&mut Self, &[CellValue]) -> CellValue,
    ) -> Grid {
        let rows = grids.iter().map(|g| g.rows).max().unwrap_or(1);
        let cols = grids.iter().map(|g| g.cols).max().unwrap_or(1);
        if rows.saturating_mul(cols) > self.limits.max_range_elements {
            return Grid::error(self.hit_limit());
        }
        let mut cells = Vec::with_capacity(rows * cols);
        let mut values = Vec::with_capacity(grids.len());
        for row in 0..rows {
            for col in 0..cols {
                if let Some(error) = self.tick() {
                    return Grid::error(error);
                }
                values.clear();
                values.extend(grids.iter().map(|grid| grid.repeated(row, col)));
                cells.push(value(self, &values));
            }
        }
        Grid { rows, cols, cells }
    }

    /// The value of a function that gives a block, where one value is expected.
    pub(super) fn first_of_call(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> CellValue {
        self.call(wb, at, name, args).first()
    }

    fn call(&mut self, wb: &Workbook, at: CellCoord, name: &str, args: &[Expr]) -> Grid {
        let result = match name {
            "FILTER" => self.filter(wb, at, args),
            "SORT" => self.sort(wb, at, args),
            "SORTBY" => self.sort_by(wb, at, args),
            "UNIQUE" => self.unique(wb, at, args),
            "SEQUENCE" => self.sequence(wb, at, args),
            "RANDARRAY" => self.rand_array(wb, at, args),
            "TRANSPOSE" => match args {
                [arg] => Ok(self.grid(wb, at, arg).transposed()),
                _ => Err(CellError::Value),
            },
            "LET" => match self.without_names(wb, at, args) {
                Ok(expr) => Ok(self.grid(wb, at, &expr)),
                Err(error) => Err(error),
            },
            "XLOOKUP" => self.xlookup(wb, at, args),
            "XMATCH" => self.xmatch(wb, at, args),
            "INDEX" if (2..=3).contains(&args.len()) => self.index(wb, at, args),
            "IF" if (2..=3).contains(&args.len()) => {
                let test = self.grid(wb, at, &args[0]);
                if test.cells.len() > 1 {
                    return self.one_by_one(wb, at, name, args);
                }
                let test = test.first();
                match coerce_bool(&test) {
                    Ok(true) => Ok(self.grid(wb, at, &args[1])),
                    Ok(false) => Ok(match args.get(2) {
                        Some(arg) => self.grid(wb, at, arg),
                        None => Grid::one(CellValue::Bool(false)),
                    }),
                    Err(error) => Err(error),
                }
            }
            "ROW" | "COLUMN" => match args {
                [arg] => match self.resolve_range_bounds(wb, at.0, arg) {
                    Some((_, r1, c1, r2, c2)) => {
                        let (r2, c2) = used_end(wb, r2, c2);
                        let (from, to) = if name == "ROW" { (r1, r2) } else { (c1, c2) };
                        let cells: Vec<_> = (from..=to.max(from))
                            .take(self.limits.max_range_elements)
                            .map(|i| CellValue::Number(f64::from(i) + 1.))
                            .collect();
                        let column = Grid {
                            rows: cells.len(),
                            cols: 1,
                            cells,
                        };
                        Ok(if name == "ROW" {
                            column
                        } else {
                            column.transposed()
                        })
                    }
                    None => Err(CellError::Ref),
                },
                _ => return Grid::one(self.eval_function(wb, at.0, at.1, at.2, name, args)),
            },
            _ => return self.one_by_one(wb, at, name, args),
        };
        result.unwrap_or_else(Grid::error)
    }

    /// Call a function that knows nothing of blocks, once for each value.
    fn one_by_one(&mut self, wb: &Workbook, at: CellCoord, name: &str, args: &[Expr]) -> Grid {
        let mut given: Vec<Expr> = Vec::with_capacity(args.len());
        let mut places = Vec::new();
        let mut grids = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            if takes_whole(name, i) {
                given.push(if is_reference(arg) || names_cells(wb, at, arg) {
                    arg.clone()
                } else {
                    let grid = self.grid(wb, at, arg);
                    // Text and TRUE count in a function, but not in a block.
                    match grid.cells.as_slice() {
                        [value] if !has_blocks(arg) => literal(value),
                        _ => Expr::Array(Arc::new(grid)),
                    }
                });
                continue;
            }
            let grid = self.grid(wb, at, arg);
            given.push(literal(&grid.first()));
            if grid.cells.len() > 1 {
                places.push(i);
                grids.push(grid);
            }
        }
        if grids.is_empty() {
            return Grid::one(self.eval_function(wb, at.0, at.1, at.2, name, &given));
        }
        let grids: Vec<&Grid> = grids.iter().collect();
        self.each(&grids, |ctx, values| {
            for (&place, value) in places.iter().zip(values) {
                given[place] = literal(value);
            }
            ctx.eval_function(wb, at.0, at.1, at.2, name, &given)
        })
    }

    /// A number that a function is told, or what it is without one.
    fn setting(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
        index: usize,
        default: f64,
    ) -> Attempt<f64> {
        match args.get(index) {
            None | Some(Expr::Missing) => Ok(default),
            Some(arg) => coerce_number(&self.grid(wb, at, arg).first()),
        }
    }

    fn filter(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        let ([from, include] | [from, include, _]) = args else {
            return Err(CellError::Value);
        };
        let from = self.grid(wb, at, from);
        let include = self.grid(wb, at, include);
        if let [CellValue::Error(error)] = include.cells.as_slice() {
            return Err(*error);
        }
        let by_row = include.cols == 1 && include.rows == from.rows;
        if !by_row && !(include.rows == 1 && include.cols == from.cols) {
            return Err(CellError::Value);
        }
        let mut kept = Vec::new();
        for (i, value) in include.cells.iter().enumerate() {
            if coerce_bool(value)? {
                kept.push(i);
            }
        }
        if kept.is_empty() {
            return match args.get(2) {
                Some(arg) if *arg != Expr::Missing => Ok(self.grid(wb, at, arg)),
                _ => Err(CellError::Calc),
            };
        }
        Ok(if by_row {
            from.rows_at(&kept)
        } else {
            from.transposed().rows_at(&kept).transposed()
        })
    }

    fn sort(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if args.is_empty() || args.len() > 4 {
            return Err(CellError::Value);
        }
        let by_col = self.setting(wb, at, args, 3, 0.)? != 0.;
        let mut from = self.grid(wb, at, &args[0]);
        if by_col {
            from = from.transposed();
        }
        let list = |ctx: &mut Self, i: usize| match args.get(i) {
            None | Some(Expr::Missing) => Ok(vec![1.]),
            Some(arg) => {
                let grid = ctx.grid(wb, at, arg);
                grid.cells.iter().map(coerce_number).collect::<Attempt<_>>()
            }
        };
        let columns: Vec<f64> = list(self, 1)?;
        let orders: Vec<f64> = list(self, 2)?;
        if orders.len() != 1 && orders.len() != columns.len() {
            return Err(CellError::Value);
        }
        let mut keys = Vec::new();
        for (i, column) in columns.iter().enumerate() {
            let down = descending(*orders.get(i).unwrap_or(&orders[0]))?;
            if !(1. ..from.cols as f64 + 1.).contains(column) {
                return Err(CellError::Value);
            }
            if let Some(error) = self.charge_work(from.rows as u64) {
                return Err(error);
            }
            let column = *column as usize - 1;
            let key = (0..from.rows).map(|row| SortKey::of(from.at(row, column)));
            keys.push((key.collect(), down));
        }
        let sorted = from.rows_at(&sorted(from.rows, &keys));
        Ok(if by_col { sorted.transposed() } else { sorted })
    }

    fn sort_by(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        let [from, by @ ..] = args else {
            return Err(CellError::Value);
        };
        let from = self.grid(wb, at, from);
        let mut keys = Vec::new();
        let mut by_row = None;
        for pair in by.chunks(2) {
            let key = self.grid(wb, at, &pair[0]);
            let down = descending(self.setting(wb, at, pair, 1, 1.)?)?;
            let is_rows = key.cols == 1 && key.rows == from.rows;
            if !is_rows && !(key.rows == 1 && key.cols == from.cols)
                || by_row.is_some_and(|by| by != is_rows)
            {
                return Err(CellError::Value);
            }
            by_row = Some(is_rows);
            keys.push((key.cells.iter().map(SortKey::of).collect(), down));
        }
        match by_row {
            Some(true) => Ok(from.rows_at(&sorted(from.rows, &keys))),
            Some(false) => {
                let order = sorted(from.cols, &keys);
                Ok(from.transposed().rows_at(&order).transposed())
            }
            None => Err(CellError::Value),
        }
    }

    fn unique(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if args.is_empty() || args.len() > 3 {
            return Err(CellError::Value);
        }
        let by_col = self.setting(wb, at, args, 1, 0.)? != 0.;
        let once = self.setting(wb, at, args, 2, 0.)? != 0.;
        let mut from = self.grid(wb, at, &args[0]);
        if by_col {
            from = from.transposed();
        }
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut firsts: Vec<(usize, usize)> = Vec::new();
        for (i, row) in from.cells.chunks(from.cols).enumerate() {
            let next = firsts.len();
            let index = *seen.entry(row_key(row)).or_insert(next);
            match firsts.get_mut(index) {
                Some((_, count)) => *count += 1,
                None => firsts.push((i, 1)),
            }
        }
        let rows: Vec<usize> = firsts
            .into_iter()
            .filter(|&(_, count)| !once || count == 1)
            .map(|(row, _)| row)
            .collect();
        if rows.is_empty() {
            return Err(CellError::Calc);
        }
        let unique = from.rows_at(&rows);
        Ok(if by_col { unique.transposed() } else { unique })
    }

    /// The size that `SEQUENCE` and `RANDARRAY` are told.
    fn size(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<(usize, usize)> {
        let rows = self.setting(wb, at, args, 0, 1.)?.trunc();
        let cols = self.setting(wb, at, args, 1, 1.)?.trunc();
        let fits = (0. ..=f64::from(MAX_EXCEL_ROWS)).contains(&rows)
            && (0. ..=f64::from(MAX_EXCEL_COLS)).contains(&cols);
        if !fits {
            return Err(CellError::Value);
        }
        let (rows, cols) = (rows as usize, cols as usize);
        if rows * cols == 0 {
            return Err(CellError::Calc);
        }
        if rows * cols > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        Ok((rows, cols))
    }

    fn sequence(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if args.is_empty() || args.len() > 4 {
            return Err(CellError::Value);
        }
        let (rows, cols) = self.size(wb, at, args)?;
        let start = self.setting(wb, at, args, 2, 1.)?;
        let step = self.setting(wb, at, args, 3, 1.)?;
        let mut cells = Vec::with_capacity(rows * cols);
        for i in 0..rows * cols {
            if let Some(error) = self.tick() {
                return Err(error);
            }
            let value = start + step * i as f64;
            cells.push(if value.is_finite() {
                CellValue::Number(value)
            } else {
                CellValue::Error(CellError::Num)
            });
        }
        Ok(Grid { rows, cols, cells })
    }

    fn rand_array(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if args.len() > 5 {
            return Err(CellError::Value);
        }
        let (rows, cols) = self.size(wb, at, args)?;
        let from = self.setting(wb, at, args, 2, 0.)?;
        let to = self.setting(wb, at, args, 3, 1.)?;
        let whole = self.setting(wb, at, args, 4, 0.)? != 0.;
        if from > to || whole && (from.fract() != 0. || to.fract() != 0.) {
            return Err(CellError::Value);
        }
        // The same for each time that one recalculation comes by this cell.
        let place = ((at.0 as u64) << 40) ^ (u64::from(at.1) << 16) ^ u64::from(at.2);
        let mut state = self.seed ^ place.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut cells = Vec::with_capacity(rows * cols);
        for _ in 0..rows * cols {
            if let Some(error) = self.tick() {
                return Err(error);
            }
            // SplitMix64.
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut bits = state;
            bits = (bits ^ (bits >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            bits = (bits ^ (bits >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            bits ^= bits >> 31;
            let part = (bits >> 11) as f64 / (1u64 << 53) as f64;
            cells.push(CellValue::Number(if whole {
                (from + (part * (to - from + 1.)).floor()).min(to)
            } else {
                from + part * (to - from)
            }));
        }
        Ok(Grid { rows, cols, cells })
    }

    /// `LET(x,1,y,x+1,x*y)` with the values in the place of the names. A reference stays
    /// one, so `LET(sales,B2:B9,SUM(sales))` reads the cells as `SUM` always does.
    pub(super) fn without_names(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
    ) -> Attempt<Expr> {
        if args.len() < 3 || args.len().is_multiple_of(2) {
            return Err(CellError::Value);
        }
        let mut args = args.to_vec();
        for i in (0..args.len() - 1).step_by(2) {
            let Expr::Name(name) = args[i].clone() else {
                return Err(CellError::Name);
            };
            let mut earlier = args[..i].iter().step_by(2);
            if earlier.any(|arg| matches!(arg, Expr::Name(n) if same_name(n, &name))) {
                return Err(CellError::Value);
            }
            let value = if is_reference(&args[i + 1]) {
                args[i + 1].clone()
            } else {
                let value = args[i + 1].clone();
                let grid = self.grid(wb, at, &value);
                match grid.cells.as_slice() {
                    [value] => literal(value),
                    _ => Expr::Array(Arc::new(grid)),
                }
            };
            let mut work = 0;
            let last = args.len() - 1;
            for (j, arg) in args.iter_mut().enumerate().skip(i + 2) {
                // The others are names. The last one is the result.
                if j % 2 == 1 || j == last {
                    substitute(arg, &name, &value, &mut work);
                }
            }
            if let Some(error) = self.charge_work(work) {
                return Err(error);
            }
        }
        args.pop().ok_or(CellError::Value)
    }

    fn source(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Source {
        match self.resolve_range_bounds(wb, at.0, expr) {
            Some((sheet, r1, c1, r2, c2)) => {
                let (r2, c2) = used_end(wb, r2, c2);
                Source::Cells((sheet, r1, c1, r2.max(r1), c2.max(c1)))
            }
            None => Source::Block(self.grid(wb, at, expr)),
        }
    }

    /// Some rows and columns of a block, from the first to the last ones.
    fn part(
        &mut self,
        wb: &Workbook,
        source: &Source,
        rows: std::ops::RangeInclusive<usize>,
        cols: std::ops::RangeInclusive<usize>,
    ) -> Grid {
        match source {
            Source::Cells((sheet, r1, c1, _, _)) => self.cells(
                wb,
                (
                    *sheet,
                    r1 + *rows.start() as u32,
                    c1 + *cols.start() as u32,
                    r1 + *rows.end() as u32,
                    c1 + *cols.end() as u32,
                ),
            ),
            Source::Block(grid) => {
                let cells = rows
                    .clone()
                    .flat_map(|row| cols.clone().map(move |col| (row, col)))
                    .map(|(row, col)| grid.at(row, col).clone())
                    .collect();
                Grid {
                    rows: rows.count(),
                    cols: cols.count(),
                    cells,
                }
            }
        }
    }

    fn index(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        let source = self.source(wb, at, &args[0]);
        let (height, width) = source.size();
        let mut row = self.grid(wb, at, &args[1]);
        let mut col = match args.get(2) {
            Some(arg) => self.grid(wb, at, arg),
            None => Grid::one(CellValue::Number(if height == 1 { 1. } else { 0. })),
        };
        if args.len() == 2 && height == 1 {
            // One number for a single row counts its columns.
            std::mem::swap(&mut row, &mut col);
        } else if args.len() == 2 && width == 1 {
            col = Grid::one(CellValue::Number(1.));
        }
        let place = |value: &CellValue, size: usize| {
            let n = coerce_number(value)?.trunc();
            if n < 0. {
                Err(CellError::Value)
            } else if n > size as f64 {
                Err(CellError::Ref)
            } else {
                Ok(n as usize)
            }
        };
        if row.cells.len() * col.cells.len() > 1 {
            return Ok(self.each(&[&row, &col], |ctx, values| {
                match (place(&values[0], height), place(&values[1], width)) {
                    (Ok(row), Ok(col)) => {
                        let (row, col) = (row.max(1) - 1, col.max(1) - 1);
                        ctx.part(wb, &source, row..=row, col..=col).first()
                    }
                    (Err(error), _) | (_, Err(error)) => CellValue::Error(error),
                }
            }));
        }
        let row = place(&row.first(), height)?;
        let col = place(&col.first(), width)?;
        // Zero is all of them.
        let span = |n: usize, size: usize| if n == 0 { 0..=size - 1 } else { n - 1..=n - 1 };
        Ok(self.part(wb, &source, span(row, height), span(col, width)))
    }

    /// Where a value is in a list, as `XLOOKUP` and `XMATCH` look for it.
    fn find(
        &mut self,
        value: &CellValue,
        list: &[CellValue],
        kind: f64,
        direction: f64,
    ) -> Attempt<Option<usize>> {
        if let CellValue::Error(error) = value {
            return Err(*error);
        }
        if ![-1., 0., 1., 2.].contains(&kind) || ![-2., -1., 1., 2.].contains(&direction) {
            return Err(CellError::Value);
        }
        if let Some(error) = self.charge_work(list.len() as u64) {
            return Err(error);
        }
        let pattern = match value {
            CellValue::Text(_) | CellValue::RichText(_) if kind == 2. => {
                let text: String = lower_chars(&value.to_plain_string()).into_iter().collect();
                Some(parse_wildcard_pattern(&text))
            }
            _ => None,
        };
        let mut near: Option<usize> = None;
        for step in 0..list.len() {
            let i = if direction == -1. {
                list.len() - 1 - step
            } else {
                step
            };
            let candidate = &list[i];
            if let Some(pattern) = &pattern {
                if type_rank(candidate) != 2 {
                    continue;
                }
                let text = lower_chars(&candidate.to_plain_string());
                let mut work = text.len() as u64;
                let hit = wildcard_match(pattern, &text, &mut work, self.work_allowance());
                if let Some(error) = self.charge_work(work) {
                    return Err(error);
                }
                match hit {
                    Some(true) => return Ok(Some(i)),
                    Some(false) => continue,
                    None => {
                        self.timed_out = true;
                        return Err(self.hit_limit());
                    }
                }
            }
            if values_equal(candidate, value) {
                return Ok(Some(i));
            }
            if kind == -1. || kind == 1. {
                let on_its_side =
                    compare_same_type(candidate, value).is_some_and(|o| f64::from(o) * kind > 0.);
                let nearer = near.is_none_or(|near| {
                    compare_same_type(candidate, &list[near])
                        .is_some_and(|o| f64::from(o) * kind < 0.)
                });
                if on_its_side && nearer {
                    near = Some(i);
                }
            }
        }
        Ok(near)
    }

    fn xmatch(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if !(2..=4).contains(&args.len()) {
            return Err(CellError::Value);
        }
        let wanted = self.grid(wb, at, &args[0]);
        let list = self.grid(wb, at, &args[1]);
        let kind = self.setting(wb, at, args, 2, 0.)?;
        let direction = self.setting(wb, at, args, 3, 1.)?;
        if list.rows > 1 && list.cols > 1 {
            return Err(CellError::Value);
        }
        Ok(self.each(&[&wanted], |ctx, values| {
            match ctx.find(&values[0], &list.cells, kind, direction) {
                Ok(Some(i)) => CellValue::Number(i as f64 + 1.),
                Ok(None) => CellValue::Error(CellError::Na),
                Err(error) => CellValue::Error(error),
            }
        }))
    }

    fn xlookup(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if !(3..=6).contains(&args.len()) {
            return Err(CellError::Value);
        }
        let wanted = self.grid(wb, at, &args[0]);
        let list = self.grid(wb, at, &args[1]);
        if let [CellValue::Error(error)] = list.cells.as_slice() {
            return Err(*error);
        }
        let results = self.source(wb, at, &args[2]);
        let kind = self.setting(wb, at, args, 4, 0.)?;
        let direction = self.setting(wb, at, args, 5, 1.)?;
        let (rows, cols) = results.size();
        let by_row = list.cols == 1 && list.rows == rows;
        if !by_row && !(list.rows == 1 && list.cols == cols) {
            return Err(CellError::Value);
        }
        if let [value] = wanted.cells.as_slice() {
            return Ok(match self.find(value, &list.cells, kind, direction)? {
                Some(i) if by_row => self.part(wb, &results, i..=i, 0..=cols - 1),
                Some(i) => self.part(wb, &results, 0..=rows - 1, i..=i),
                None => match args.get(3) {
                    Some(arg) if *arg != Expr::Missing => self.grid(wb, at, arg),
                    _ => Grid::error(CellError::Na),
                },
            });
        }
        let missing = match args.get(3) {
            Some(arg) if *arg != Expr::Missing => self.grid(wb, at, arg).first(),
            _ => CellValue::Error(CellError::Na),
        };
        Ok(self.each(&[&wanted], |ctx, values| {
            match ctx.find(&values[0], &list.cells, kind, direction) {
                Ok(Some(i)) if by_row => ctx.part(wb, &results, i..=i, 0..=0).first(),
                Ok(Some(i)) => ctx.part(wb, &results, 0..=0, i..=i).first(),
                Ok(None) => missing.clone(),
                Err(error) => CellValue::Error(error),
            }
        }))
    }
}

fn descending(order: f64) -> Attempt<bool> {
    match order {
        1. => Ok(false),
        -1. => Ok(true),
        _ => Err(CellError::Value),
    }
}
