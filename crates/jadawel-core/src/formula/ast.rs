use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use crate::clock::{CalcClock, MonotonicDeadline};
use crate::error::Result;
use crate::formula::cells::{is_shared, FormulaCells, RangeKey, SharedRanges};
use crate::formula::eval::{defined_lambda, is_always_one, keeps_list, without_user_defined};
use crate::formula::narrow::narrowed;
use crate::formula::tables;
use crate::formula::EvalStart;
use crate::model::{CellError, CellValue, MergedRange, Workbook};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Pos,
    Percent,
}

/// The number of a row or column that stands for many different ones. Like every value that is not
/// known it is none that can be compared, and its bits say that it is certainly a number, one or more
/// and less than two to the power of 21. See `eval/arrays/open.rs`.
pub(crate) const SOME_ROW: f64 = f64::from_bits(0x7ff8_0000_8001_0000 | 21);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Concat,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
}

/// Values in rows and columns. There is always at least one.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub(crate) rows: usize,
    pub(crate) cols: usize,
    pub(crate) cells: Vec<CellValue>,
    /// How many more rows there are like the last one. A whole column has nothing but blank
    /// cells after its data, and only one of them is kept.
    pub(crate) more_rows: usize,
    pub(crate) more_cols: usize,
    /// The cells that these are, if nothing was worked out with them.
    pub(crate) place: Option<RangeKey>,
    /// The first number of a row or column whose numbers go on in the ones that are not kept,
    /// as those of `ROW(A:A)` do, and whether it is a column.
    pub(crate) counts: Option<(bool, u32)>,
}

impl Grid {
    pub(crate) fn new(rows: usize, cols: usize, cells: Vec<CellValue>) -> Self {
        Self {
            rows,
            cols,
            cells,
            more_rows: 0,
            more_cols: 0,
            place: None,
            counts: None,
        }
    }

    pub(crate) fn one(value: CellValue) -> Self {
        Self::new(1, 1, vec![value])
    }

    pub(crate) fn is_one(&self) -> bool {
        self.size() == (1, 1)
    }

    /// The rows and columns, with the ones that are not kept.
    pub(crate) fn size(&self) -> (usize, usize) {
        (self.rows + self.more_rows, self.cols + self.more_cols)
    }

    /// Whether the last row or column stands for others too.
    pub(crate) fn is_cut(&self) -> bool {
        self.more_rows + self.more_cols > 0
    }

    pub(crate) fn error(error: CellError) -> Self {
        Self::one(CellValue::Error(error))
    }

    pub(crate) fn at(&self, row: usize, col: usize) -> &CellValue {
        const NOTHING: &CellValue = &CellValue::Empty;
        self.cells.get(row * self.cols + col).unwrap_or(NOTHING)
    }

    pub(crate) fn first(&self) -> CellValue {
        self.at(0, 0).clone()
    }

    /// The value for a place in a larger block. A single row or column is repeated.
    pub(crate) fn repeated(&self, row: usize, col: usize) -> CellValue {
        let within = |index: usize, len: usize, more: usize| match (len, more) {
            (1, _) => 0,
            (_, 0) => index,
            _ => index.min(len - 1),
        };
        let row = within(row, self.rows, self.more_rows);
        let col = within(col, self.cols, self.more_cols);
        if row < self.rows && col < self.cols {
            self.at(row, col).clone()
        } else {
            CellValue::Error(CellError::Na)
        }
    }

    /// The same in a block that was put together from this one and longer ones. `cut` says
    /// whether the row, and the column, stands for others there. A number that goes on is
    /// known in the rows and columns that are not kept as well.
    pub(crate) fn given(&self, row: usize, col: usize, cut: (bool, bool)) -> CellValue {
        let Some((down, first)) = self.counts else {
            return self.repeated(row, col);
        };
        let (index, is_cut, len) = if down {
            (row, cut.0, self.size().0)
        } else {
            (col, cut.1, self.size().1)
        };
        if index >= len {
            return CellValue::Error(CellError::Na);
        }
        // One value for many different ones.
        CellValue::Number(if is_cut {
            SOME_ROW
        } else {
            f64::from(first) + index as f64
        })
    }

    /// Keep up to `rows` rows, with those that are like the last one, or go on after it.
    pub(crate) fn keep_rows(&mut self, rows: usize) {
        let more = rows.saturating_sub(self.rows).min(self.more_rows);
        if more == 0 {
            return;
        }
        let last = self.cells.len().saturating_sub(self.cols);
        let old_rows = self.rows;
        self.rows += more;
        self.more_rows -= more;
        let Some((true, first)) = self.counts else {
            for _ in 0..more {
                self.cells.extend_from_within(last..last + self.cols);
            }
            return;
        };
        self.cells.truncate(last);
        for row in old_rows - 1..self.rows {
            // The last one still stands for many different ones.
            let number = if self.more_rows > 0 && row + 1 == self.rows {
                SOME_ROW
            } else {
                f64::from(first) + row as f64
            };
            let line = std::iter::repeat_n(CellValue::Number(number), self.cols);
            self.cells.extend(line);
        }
        if self.more_rows == 0 {
            self.counts = None;
        }
    }

    pub(crate) fn transposed(&self) -> Self {
        let cells = (0..self.cols)
            .flat_map(|col| (0..self.rows).map(move |row| self.at(row, col).clone()))
            .collect();
        Self {
            more_rows: self.more_cols,
            more_cols: self.more_rows,
            counts: self.counts.map(|(down, first)| (!down, first)),
            ..Self::new(self.cols, self.rows, cells)
        }
    }

    /// Some of the rows. After the ones that are kept, they are like the last one, or go on
    /// after it.
    pub(crate) fn rows_at(&self, rows: &[usize]) -> Self {
        if let Some((true, first)) = self.counts {
            let numbers = rows.iter().map(|&row| f64::from(first) + row as f64);
            let cells = numbers
                .flat_map(|n| std::iter::repeat_n(CellValue::Number(n), self.cols))
                .collect();
            return Self {
                more_cols: self.more_cols,
                ..Self::new(rows.len(), self.cols, cells)
            };
        }
        let kept = |row: usize| match self.more_rows {
            0 => row,
            _ => row.min(self.rows - 1),
        };
        let cells = rows
            .iter()
            .map(|&row| kept(row))
            .flat_map(|row| (0..self.cols).map(move |col| self.at(row, col).clone()))
            .collect();
        Self {
            more_cols: self.more_cols,
            counts: self.counts,
            ..Self::new(rows.len(), self.cols, cells)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(f64),
    /// Shared, because a formula can have many copies of a long text that was worked out.
    Text(Arc<str>),
    Bool(bool),
    Error(CellError),
    CellRef {
        sheet: Option<String>,
        row: u32,
        col: u32,
    },
    RangeRef {
        sheet: Option<String>,
        start_row: u32,
        start_col: u32,
        end_row: u32,
        end_col: u32,
    },
    /// All that the formula in a cell gives, as in `A1#`.
    Spilled(Box<Expr>),
    /// Values in a block: `{1,2;3,4}`, or what was worked out.
    Array(Arc<Grid>),
    /// An argument that is left out, as in `SORT(A1:B9,,-1)`.
    Missing,
    Name(String),
    ExternalInert(String),
    /// Structured table reference (e.g. `Table1[Amount]`, `[@Price]`, `[[#Data],[Col]]`).
    StructuredRef(String),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        left: Box<Expr>,
        /// Apply each operator and operand in source order, without a recursive left spine.
        rest: Vec<(BinaryOp, Expr)>,
    },
    Call {
        name: String,
        args: Vec<Expr>,
    },
}

/// After a name in a `LAMBDA` that was given a name itself. It is one of the workbook, whatever
/// has the same name where the function is called. Nobody can type this.
pub(crate) const OUTSIDE: char = '\u{1}';

/// After a name that `LET` or `LAMBDA` gives, where it is given and where it is used. It is never
/// one of the workbook. Nobody can type this.
pub(crate) const INSIDE: char = '\u{2}';

/// A name without [`OUTSIDE`], to look for it in the workbook.
pub(crate) fn without_outside(name: &str) -> &str {
    name.strip_suffix(OUTSIDE).unwrap_or(name)
}

/// A name as somebody typed it, without [`OUTSIDE`] and [`INSIDE`].
pub(crate) fn without_mark(name: &str) -> &str {
    name.trim_end_matches([OUTSIDE, INSIDE])
}

/// Unique coordinates of a cell inside a [`Workbook`]: `(sheet_index, row, col)`.
pub type CellCoord = (usize, u32, u32);

/// Dependency graph built from parsed formula ASTs for topological evaluation
/// and circular-reference detection.
#[derive(Debug, Default)]
pub struct DependencyGraph {
    /// `deps[cell]` = set of cells that `cell` reads from.
    pub deps: HashMap<CellCoord, Vec<CellCoord>>,
    /// `dependents[target]` = cells that depend on `target`.
    pub dependents: HashMap<CellCoord, Vec<CellCoord>>,
    /// Ranges that stand for all the formulas in them.
    shared: SharedRanges,
    /// More cells that depend on a cell. They have no part in the order of calculation.
    pub(super) loose: HashMap<CellCoord, Vec<CellCoord>>,
    /// Formulas that call too much to find all that they read. None of what they read is here, since
    /// a part of it could look like a circle. What reads them is, and they have no new result.
    pub(super) incomplete: BTreeSet<CellCoord>,
}

/// Formulas that a graph needs for the cells that depend on them, and not for the order.
#[derive(Default)]
pub(crate) struct Loose<'a> {
    /// Those that cannot be read.
    pub(crate) unread: Vec<CellCoord>,
    /// The areas of older array formulas.
    pub(crate) areas: &'a [(CellCoord, MergedRange)],
    /// Ranges that formulas read besides those that the graph finds itself.
    pub(crate) reads: Vec<(CellCoord, Vec<RangeKey>)>,
}

impl DependencyGraph {
    /// Builds a dependency graph across all formula cells in `wb`.
    ///
    /// Native targets rely on wall-clock bounding; `wasm32` callers must use
    /// [`Self::try_build`] or [`Self::build_budgeted`] so step-budget exhaustion
    /// cannot silently return a partial dependency graph. So must everybody who has to know about
    /// a formula that calls too many functions to follow: the graph ends there as well.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn build(wb: &Workbook, parsed: &HashMap<CellCoord, Expr>) -> Self {
        let (g, _, _) = Self::build_budgeted(
            wb,
            parsed,
            EvalStart::now(),
            Duration::from_secs(60),
            usize::MAX,
        );
        g
    }

    /// Builds a dependency graph across all formula cells in `wb`, returning
    /// `None` if the step or wall-clock budget is exhausted rather than a
    /// partial graph.
    pub fn try_build(wb: &Workbook, parsed: &HashMap<CellCoord, Expr>) -> Option<Self> {
        let (g, _, exhausted) = Self::build_budgeted(
            wb,
            parsed,
            EvalStart::now(),
            Duration::from_secs(60),
            if cfg!(target_arch = "wasm32") {
                crate::formula::EvalLimits::default().max_steps
            } else {
                usize::MAX
            },
        );
        (!exhausted).then_some(g)
    }

    /// Builds a dependency graph under strict step and wall-clock budgets so
    /// adversarial range-formula fan-outs (e.g. 4,000 formulas each referencing
    /// `A1:A1048576`) terminate promptly instead of hanging.
    ///
    /// Returns `(graph, steps_used, timed_out)`.
    pub fn build_budgeted(
        wb: &Workbook,
        parsed: &HashMap<CellCoord, Expr>,
        start: EvalStart,
        max_duration: Duration,
        max_steps: usize,
    ) -> (Self, usize, bool) {
        let mut graph = Self::default();
        let mut steps: usize = 0;

        // Only formula cells participate in topological ordering / cycles, so
        // pre-index formula coordinates per sheet for fast sparse range scans.
        let formula_cells = FormulaCells::new(wb.sheets.len(), parsed);
        let has_functions = has_functions(wb);

        for (&coord, expr) in parsed {
            steps += 1;
            if steps > max_steps || (steps.is_multiple_of(256) && start.elapsed() > max_duration) {
                return (graph, steps, true);
            }

            let mut cell_deps = Vec::new();
            let called = if has_functions {
                called_by(wb, coord, [expr], &mut steps)
            } else {
                Some(Vec::new())
            };
            let Some(called) = called else {
                return (graph, steps, true);
            };
            let called = called.iter().map(|(at, body)| (*at, body));
            for (at, expr) in std::iter::once((coord, expr)).chain(called) {
                if collect_expr_deps_budgeted(
                    wb,
                    &formula_cells,
                    at,
                    expr,
                    &mut cell_deps,
                    &mut steps,
                    max_steps,
                    start,
                    max_duration,
                    0,
                ) {
                    return (graph, steps, true);
                }
            }
            cell_deps.sort_unstable();
            cell_deps.dedup();
            for &dep in &cell_deps {
                graph.dependents.entry(dep).or_default().push(coord);
            }
            graph.deps.insert(coord, cell_deps);
        }

        (graph, steps, false)
    }

    /// Builds a dependency graph using an injected monotonic [`CalcClock`].
    ///
    /// Returns `Ok((graph, steps_used, timed_out))` or `Err(JadawelError::InvalidClock(_))`
    /// if the clock returns a non-finite, negative, or regressing monotonic reading.
    pub fn build_with_clock(
        wb: &Workbook,
        parsed: &HashMap<CellCoord, Expr>,
        clock: &dyn CalcClock,
        max_duration: Duration,
        max_steps: usize,
    ) -> Result<(Self, usize, bool)> {
        let mut deadline = MonotonicDeadline::start(clock, max_duration)?;
        let none = BTreeMap::new();
        Self::build_with_deadline(
            wb,
            parsed,
            Vec::new(),
            &none,
            &Loose::default(),
            &mut deadline,
            max_steps,
            false,
        )
        .map(|(graph, steps, timed_out)| {
            let is_partial = timed_out || !graph.incomplete.is_empty();
            (graph, steps, is_partial)
        })
    }

    /// `spilled` are the ranges that some of the formulas fill, and the cells of those.
    /// `also` has what formulas read besides what they say. A caller has to look at
    /// [`Self::incomplete`] as well.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_with_deadline(
        wb: &Workbook,
        parsed: &HashMap<CellCoord, Expr>,
        spilled: Vec<(RangeKey, CellCoord)>,
        also: &BTreeMap<CellCoord, Vec<Expr>>,
        loose: &Loose<'_>,
        deadline: &mut MonotonicDeadline<'_>,
        max_steps: usize,
        share_ranges: bool,
    ) -> Result<(Self, usize, bool)> {
        let mut graph = Self::default();
        let mut shared = SharedRanges::new(share_ranges);
        let mut steps: usize = 0;

        let formula_cells = FormulaCells::new(wb.sheets.len(), parsed)
            .with_spilled(spilled)
            .with_unread(loose.unread.iter().copied())
            .with_areas(loose.areas);
        let has_functions = has_functions(wb);

        for (&coord, expr) in parsed {
            steps += 1;
            if steps > max_steps || deadline.check_expired()? {
                return Ok((graph, steps, true));
            }

            let mut cell_deps = Vec::new();
            let also = also.get(&coord).into_iter().flatten();
            let said = std::iter::once(expr).chain(also);
            let called = if has_functions {
                called_by(wb, coord, said.clone(), &mut steps)
            } else {
                Some(Vec::new())
            };
            let Some(called) = called else {
                graph.incomplete.insert(coord);
                graph.deps.insert(coord, Vec::new());
                continue;
            };
            let called = called.iter().map(|(at, body)| (*at, body));
            for (at, expr) in said.map(|expr| (coord, expr)).chain(called) {
                if collect_expr_deps_with_deadline(
                    wb,
                    &formula_cells,
                    at,
                    expr,
                    &mut cell_deps,
                    &mut shared,
                    &mut steps,
                    max_steps,
                    deadline,
                    0,
                )? {
                    return Ok((graph, steps, true));
                }
            }
            cell_deps.sort_unstable();
            cell_deps.dedup();
            for &dep in &cell_deps {
                graph.dependents.entry(dep).or_default().push(coord);
            }
            graph.deps.insert(coord, cell_deps);
            for array in shared.reaching.drain(..) {
                graph.loose.entry(array).or_default().push(coord);
            }
        }
        for (coord, ranges) in &loose.reads {
            let mut cell_deps = Vec::new();
            for &range in ranges {
                if add_range_deps(
                    &formula_cells,
                    range,
                    &mut cell_deps,
                    &mut shared,
                    &mut steps,
                    max_steps,
                    deadline,
                )? {
                    return Ok((graph, steps, true));
                }
            }
            cell_deps.append(&mut shared.reaching);
            cell_deps.sort_unstable();
            cell_deps.dedup();
            for dep in cell_deps {
                graph.loose.entry(dep).or_default().push(*coord);
            }
        }
        for (node, hits) in &shared.hits {
            for &hit in hits {
                graph.dependents.entry(hit).or_default().push(*node);
            }
            graph.deps.insert(*node, hits.clone());
        }
        graph.shared = shared;

        Ok((graph, steps, false))
    }

    /// Split the unresolved tail of Kahn's ordering into strongly connected
    /// components. Iterative DFS keeps long chains off the process stack.
    pub(super) fn components(&self, pending: &HashSet<CellCoord>) -> Vec<Vec<CellCoord>> {
        let allowed = |n| pending.contains(&n) || is_shared(n);
        let mut seen = HashSet::new();
        let mut finish = Vec::new();
        for &root in pending {
            let mut stack = vec![(root, false)];
            while let Some((at, done)) = stack.pop() {
                if done {
                    finish.push(at);
                    continue;
                }
                if !seen.insert(at) {
                    continue;
                }
                stack.push((at, true));
                for &next in self.deps.get(&at).into_iter().flatten() {
                    if allowed(next) {
                        stack.push((next, false));
                    }
                }
            }
        }
        let mut groups = Vec::new();
        for root in finish.into_iter().rev() {
            if !seen.remove(&root) {
                continue;
            }
            let mut stack = vec![root];
            let mut group = Vec::new();
            while let Some(at) = stack.pop() {
                group.push(at);
                for next in self.dependents.get(&at).into_iter().flatten() {
                    if seen.remove(next) {
                        stack.push(*next);
                    }
                }
            }
            group.sort_unstable();
            groups.push(group);
        }
        groups.reverse();
        groups
    }

    /// Follow real edges until a node repeats, omitting synthetic range nodes.
    pub(super) fn cycle(&self, group: &[CellCoord]) -> Vec<CellCoord> {
        let members: HashSet<_> = group.iter().copied().collect();
        let mut path = Vec::new();
        let mut positions = HashMap::new();
        let mut at = group[0];
        loop {
            if let Some(start) = positions.insert(at, path.len()) {
                let mut cycle: Vec<_> = path[start..]
                    .iter()
                    .copied()
                    .filter(|&n| !is_shared(n))
                    .collect();
                if let Some(&first) = cycle.first() {
                    cycle.push(first);
                }
                return cycle;
            }
            path.push(at);
            let Some(next) = self
                .deps
                .get(&at)
                .into_iter()
                .flatten()
                .filter(|n| members.contains(*n))
                .min()
            else {
                return Vec::new();
            };
            at = *next;
        }
    }

    /// Computes topological evaluation order for `nodes`. Returns
    /// `(ordered_cells, circular_cells)`.
    pub fn topo_sort(&self, nodes: &[CellCoord]) -> (Vec<CellCoord>, HashSet<CellCoord>) {
        let nodes: Vec<CellCoord> = nodes.iter().copied().chain(self.shared.nodes()).collect();
        let node_set: HashSet<CellCoord> = nodes.iter().copied().collect();
        let mut in_degree: HashMap<CellCoord, usize> = HashMap::with_capacity(nodes.len());

        for &n in &nodes {
            let deg = self
                .deps
                .get(&n)
                .map(|list| list.iter().filter(|d| node_set.contains(d)).count())
                .unwrap_or(0);
            in_degree.insert(n, deg);
        }

        let mut queue: VecDeque<CellCoord> = in_degree
            .iter()
            .filter_map(|(&k, &d)| if d == 0 { Some(k) } else { None })
            .collect();

        // Start independent formulas in sheet and row order. A random first
        // prefix can otherwise load the entire column before shorter prefixes
        // get a chance to reuse the growing COUNTIFS index.
        queue.make_contiguous().sort_unstable();

        let mut order = Vec::with_capacity(nodes.len());
        while let Some(u) = queue.pop_front() {
            order.push(u);
            if let Some(readers) = self.dependents.get(&u) {
                for &v in readers {
                    if let Some(d) = in_degree.get_mut(&v) {
                        if *d > 0 {
                            *d -= 1;
                            if *d == 0 {
                                queue.push_back(v);
                            }
                        }
                    }
                }
            }
        }

        let ordered_set: HashSet<CellCoord> = order.iter().copied().collect();
        let circular: HashSet<CellCoord> = nodes
            .iter()
            .copied()
            .filter(|&n| !ordered_set.contains(&n) && !is_shared(n))
            .collect();
        order.retain(|&n| !is_shared(n));

        (order, circular)
    }
}

/// How many defined names may be followed through one another while collecting
/// dependencies (a name that refers to itself must not recurse forever).
const MAX_NAME_DEPTH: usize = 8;

/// The most names and functions that are followed for what one formula calls. One with more of them
/// has no result, see [`DependencyGraph::incomplete`].
const MAX_FUNCTIONS: usize = 256;
/// The same name can be written in several ways and on several sheets, and each of them has to be
/// looked up to know that it is the same one.
const MAX_LOOKED_UP: usize = 4 * MAX_FUNCTIONS;
/// A function that only says that the formula takes more work than there is. Nobody can type this.
pub(super) const TOO_MUCH: &str = "@LIMIT";
/// Parser nesting allowed inside a defined name's definition.
pub(super) const NAME_PARSE_DEPTH: usize = 64;

/// Whether a function only asks where these cells are, as `COLUMN(B:B)` does, and not what
/// their values are.
pub(super) fn asks_where(function: &str, args: &[Expr], index: usize) -> bool {
    match function {
        "ROW" | "COLUMN" | "ROWS" | "COLUMNS" | "AREAS" | "FORMULATEXT" | "ISFORMULA" | "ISREF"
        | "OFFSET" | "SHEET" | "SHEETS" => index == 0,
        "CELL" => {
            index == 1
                && matches!(&args[0], Expr::Text(what)
                    if ["address", "col", "row"].iter().any(|w| what.eq_ignore_ascii_case(w)))
        }
        _ => false,
    }
}

/// Which argument of a function is one that it calls for each value, as in `MAP(A1:A9,Twice)`.
fn callback_place(function: &str, count: usize) -> Option<usize> {
    match function {
        "MAP" | "REDUCE" | "SCAN" | "BYROW" | "BYCOL" | "MAKEARRAY" => count.checked_sub(1),
        "GROUPBY" => Some(2),
        "PIVOTBY" => Some(3),
        _ => None,
    }
}

/// The same if only its name is there. That is no value, so nothing in it is read where the name
/// is defined: the function is worked out for the sheet of the formula.
pub(super) fn callback(function: &str, args: &[Expr]) -> Option<usize> {
    let index = callback_place(function, args.len())?;
    matches!(args.get(index), Some(Expr::Name(_))).then_some(index)
}

/// The name of such a function without what a file puts before it.
pub(super) fn callback_name(name: &str) -> &str {
    let name = without_outside(name);
    name.strip_prefix("_xleta.").unwrap_or(name)
}

/// Whether this is a function. The name of one has no value without a call, and reads nothing.
fn is_function(expr: &Expr) -> bool {
    matches!(expr, Expr::Call { name, .. } if name == "LAMBDA")
}

/// Find the formulas in a range. Returns whether the steps or the time ran out.
fn add_range_deps(
    formula_cells: &FormulaCells,
    range: RangeKey,
    out: &mut Vec<CellCoord>,
    shared: &mut SharedRanges,
    steps: &mut usize,
    max_steps: usize,
    deadline: &mut MonotonicDeadline<'_>,
) -> Result<bool> {
    formula_cells.reaching_into(range, &mut shared.reaching);
    if let Some(node) = shared.get(&range) {
        out.push(node);
        return Ok(false);
    }
    let from = out.len();
    for (col, rows) in formula_cells.within(range) {
        *steps += 1;
        for &row in rows {
            *steps += 1;
            if *steps > max_steps || (steps.is_multiple_of(256) && deadline.check_expired()?) {
                return Ok(true);
            }
            out.push((range.0, row, col));
        }
    }
    *steps += formula_cells.spilled_steps();
    out.extend(formula_cells.spilling_into(range));
    shared.share(range, out, from);
    Ok(false)
}

/// Whether any name of the workbook can stand for a function.
fn has_functions(wb: &Workbook) -> bool {
    let is_one = |text: &String| {
        let found = text.as_bytes().windows(6);
        let mut found = found.filter(|part| part.eq_ignore_ascii_case(b"LAMBDA"));
        found.next().is_some()
    };
    let mut sheets = wb.sheets.iter();
    wb.defined_names.values().any(is_one)
        || sheets.any(|sheet| sheet.local_names.values().any(is_one))
}

/// The functions with a name in the workbook that a formula calls, directly or in another one or
/// in a name, each of them once, also if it calls itself. What they read is read by the formula,
/// with their sheet and its cell. What was looked at is added to `steps`. `None` if there are too
/// many to find all of them.
fn called_by<'a>(
    wb: &Workbook,
    at: CellCoord,
    formula: impl IntoIterator<Item = &'a Expr>,
    steps: &mut usize,
) -> Option<Vec<(CellCoord, Expr)>> {
    let mut found = Vec::new();
    let mut looked_up = HashSet::new();
    let mut counted = HashSet::new();
    let mut followed = HashSet::new();
    let mut names = Vec::new();
    let mut own = HashMap::new();
    for expr in formula {
        names_in(at.0, expr, &mut own, &mut names, steps);
    }
    while let Some((sheet, name, is_call)) = names.pop() {
        let written = without_outside(&name);
        let mut name = written;
        if is_call {
            name = without_user_defined(written);
        }
        let key = (sheet, spelling(wb, sheet, name), is_call);
        if looked_up.contains(&key) {
            continue;
        }
        let mut definition = wb.resolve_name(sheet, name);
        if definition.is_none() && is_call && name == written {
            // Only the name of a callback still has small letters.
            if let Some(rest) = in_small_letters(name) {
                name = rest;
                definition = wb.resolve_name(sheet, name);
            }
        }
        // One that is used as a value and called, or reached from two sheets, is still one.
        let meant = match definition {
            Some((_, text)) => Ok(text.as_ptr()),
            None => Err(name.to_lowercase()),
        };
        // These only hold a formula together, and the last one is put around a part of it.
        let is_form = is_call && meant.is_err() && matches!(name, "LAMBDA" | "LET" | "SINGLE");
        let is_new = !is_form && !counted.contains(&meant);
        let is_full = is_new && counted.len() >= MAX_FUNCTIONS;
        if is_full || looked_up.len() >= MAX_LOOKED_UP {
            return None;
        }
        looked_up.insert(key);
        if is_new {
            counted.insert(meant.clone());
        }
        // Written in another way, it is still the same for the same sheet.
        if !followed.insert((sheet, meant, is_call)) {
            continue;
        }
        let from = (sheet, at.1, at.2);
        if is_call {
            // A function is worked out for the sheet where it is called.
            if let Some((_, body)) = defined_lambda(wb, from, name) {
                names_in(sheet, &body, &mut own, &mut names, steps);
                found.push((from, body));
            }
        } else if let Some((scope, value)) = tables::definition(wb, from, name, NAME_PARSE_DEPTH) {
            // The cells that it means are found where it is used.
            if !is_function(&value) {
                names_in(scope, &value, &mut own, &mut names, steps);
            }
        }
    }
    Some(found)
}

/// The rest of a name that starts like one that is not of Excel, in small letters.
fn in_small_letters(name: &str) -> Option<&str> {
    let (start, rest) = name.split_at_checked("_xludf.".len())?;
    start.eq_ignore_ascii_case("_xludf.").then_some(rest)
}

/// One way to write a name for all that mean the same, and the sheet where it is looked for. A file
/// can have two names that only differ in their case, and then each of them means itself. The last
/// part says so: written in a third way, it is one of them, and nobody can tell which.
fn spelling(wb: &Workbook, sheet: usize, name: &str) -> (usize, String, bool) {
    let (sheet, name) = match name.rsplit_once('!') {
        Some((on, key)) => match wb.sheet_index_by_name(on) {
            Some(sheet) => (sheet, key),
            // There is no such name.
            None => return (usize::MAX, name.to_lowercase(), false),
        },
        None => (sheet, name),
    };
    let on_sheet = wb.sheets.get(sheet);
    let is_there = on_sheet.is_some_and(|sheet| sheet.local_names.contains_key(name))
        || wb.defined_names.contains_key(name);
    if is_there {
        (sheet, name.to_owned(), true)
    } else {
        (sheet, name.to_lowercase(), false)
    }
}

/// Whether a `LET` or `LAMBDA` around this part of a formula gives this name.
fn is_given(own: &HashMap<String, usize>, name: &str) -> bool {
    name.ends_with(INSIDE)
        || !own.is_empty() && own.contains_key(&tables::plain(name).to_lowercase())
}

/// The names in a formula, and the functions that it calls, which the last part says. `own` has how
/// often a `LET` or `LAMBDA` around this part gives a name, if nobody has marked it. Those are none
/// of the workbook, and neither is what only stands around a part, such as a call of a result.
fn names_in(
    sheet: usize,
    expr: &Expr,
    own: &mut HashMap<String, usize>,
    names: &mut Vec<(usize, String, bool)>,
    steps: &mut usize,
) {
    *steps += 1;
    match expr {
        Expr::Name(name) => {
            if !is_given(own, name) {
                names.push((sheet, name.clone(), false));
            }
        }
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => names_in(sheet, expr, own, names, steps),
        Expr::Binary { left, rest } => {
            names_in(sheet, left, own, names, steps);
            for (_, right) in rest {
                names_in(sheet, right, own, names, steps);
            }
        }
        Expr::Call { name, args } => {
            if !name.is_empty() && !name.starts_with(['@', '{']) {
                names.push((sheet, name.clone(), true));
            }
            let (is_let, is_lambda) = (name == "LET", name == "LAMBDA");
            let callback = callback(name, args);
            let mut given = Vec::new();
            let mut next = None;
            for (index, arg) in args.iter().enumerate() {
                let gives = is_let && tables::gives_name(index, args.len())
                    || is_lambda && index + 1 < args.len();
                match arg {
                    Expr::Name(name) if gives => {
                        *steps += 1;
                        if !name.ends_with(INSIDE) {
                            next = Some(tables::plain(name).to_lowercase());
                        }
                    }
                    Expr::Name(function) if callback == Some(index) => {
                        *steps += 1;
                        if !is_given(own, function) {
                            names.push((sheet, callback_name(function).to_owned(), true));
                        }
                    }
                    _ => names_in(sheet, arg, own, names, steps),
                }
                // The value in a `LET` does not know its own name yet.
                if !(is_let && gives) {
                    if let Some(name) = next.take() {
                        *own.entry(name.clone()).or_insert(0) += 1;
                        given.push(name);
                    }
                }
            }
            for name in given {
                if let Some(count) = own.get_mut(&name) {
                    *count -= 1;
                    if *count == 0 {
                        own.remove(&name);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Whether an argument is nothing but such cells, or no value at all. The formula can be in one of
/// them.
fn is_only_located(
    wb: &Workbook,
    at: CellCoord,
    function: &str,
    args: &[Expr],
    index: usize,
) -> bool {
    if callback(function, args) == Some(index) {
        return true;
    }
    asks_where(function, args, index) && is_place(wb, at, &args[index])
}

/// Whether this is a cell or a range, or a name for one.
fn is_place(wb: &Workbook, at: CellCoord, expr: &Expr) -> bool {
    match expr {
        Expr::CellRef { .. } | Expr::RangeRef { .. } => true,
        Expr::Name(name) => tables::definition(wb, at, name, NAME_PARSE_DEPTH)
            .is_some_and(|(_, def)| matches!(def, Expr::CellRef { .. } | Expr::RangeRef { .. })),
        _ => false,
    }
}

/// What a function has to know of its arguments. Of `ROWS(INDEX(B2:B4,A1))` that is A1: no value in
/// B2:B4 changes how many rows there are, so a formula in them can read this one.
fn read_parts<'a>(wb: &Workbook, at: CellCoord, function: &str, args: &'a [Expr]) -> Vec<&'a Expr> {
    if let ("ROWS" | "COLUMNS", [arg]) = (function, args) {
        let mut places = Vec::new();
        if only_told(wb, at, arg, true, &mut places) {
            return places;
        }
    }
    let parts = args.iter().enumerate();
    let parts = parts.filter(|&(index, _)| !is_only_located(wb, at, function, args, index));
    parts.map(|(_, arg)| arg).collect()
}

/// Whether this is an `INDEX` of cells, or of another such one. Then `places` gets the rows and
/// columns that it is told. One inside that is told several rows or columns gives their values and
/// not where they are, and an error that is taken out of those is the result. That cannot be if
/// this one is only counted and keeps several of them, as the evaluator does it in `indexed`.
fn only_told<'a>(
    wb: &Workbook,
    at: CellCoord,
    expr: &'a Expr,
    is_counted: bool,
    places: &mut Vec<&'a Expr>,
) -> bool {
    let Expr::Call { name, args } = expr else {
        return false;
    };
    let ([from, told @ ..], "INDEX") = (args.as_slice(), name.as_str()) else {
        return false;
    };
    if !matches!(told.len(), 1 | 2) {
        return false;
    }
    places.extend(told);
    if is_place(wb, at, from) {
        return true;
    }
    let is_counted = is_counted && keeps_list(wb, at, from, told);
    let is_one = |expr: &Expr| {
        matches!(expr, Expr::Call { args, .. }
            if args.iter().skip(1).all(|arg| is_always_one(wb, at, arg)))
    };
    (is_counted || is_one(from)) && only_told(wb, at, from, is_counted, places)
}

#[allow(clippy::too_many_arguments)]
fn collect_expr_deps_budgeted(
    wb: &Workbook,
    formula_cells: &FormulaCells,
    at: CellCoord,
    expr: &Expr,
    out: &mut Vec<CellCoord>,
    steps: &mut usize,
    max_steps: usize,
    start: EvalStart,
    max_duration: Duration,
    name_depth: usize,
) -> bool {
    *steps += 1;
    if *steps > max_steps || (steps.is_multiple_of(512) && start.elapsed() > max_duration) {
        return true;
    }

    match expr {
        Expr::CellRef { sheet, row, col } => {
            let s_idx = match sheet {
                Some(name) => match wb.sheet_index_by_name(name) {
                    Some(idx) => idx,
                    None => return false,
                },
                None => at.0,
            };
            out.push((s_idx, *row, *col));
            false
        }
        Expr::RangeRef {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
        } => {
            let s_idx = match sheet {
                Some(name) => match wb.sheet_index_by_name(name) {
                    Some(idx) => idx,
                    None => return false,
                },
                None => at.0,
            };
            // Only formula cells inside the range can create formula-to-formula
            // edges or cycles.
            let range: RangeKey = (s_idx, *start_row, *start_col, *end_row, *end_col);
            for (col, rows) in formula_cells.within(range) {
                *steps += 1;
                for &row in rows {
                    *steps += 1;
                    if *steps > max_steps
                        || (steps.is_multiple_of(512) && start.elapsed() > max_duration)
                    {
                        return true;
                    }
                    out.push((s_idx, row, col));
                }
            }
            false
        }
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => collect_expr_deps_budgeted(
            wb,
            formula_cells,
            at,
            expr,
            out,
            steps,
            max_steps,
            start,
            max_duration,
            name_depth,
        ),
        Expr::Binary { left, rest } => {
            collect_expr_deps_budgeted(
                wb,
                formula_cells,
                at,
                left,
                out,
                steps,
                max_steps,
                start,
                max_duration,
                name_depth,
            ) || rest.iter().any(|(_, right)| {
                collect_expr_deps_budgeted(
                    wb,
                    formula_cells,
                    at,
                    right,
                    out,
                    steps,
                    max_steps,
                    start,
                    max_duration,
                    name_depth,
                )
            })
        }
        Expr::Call { name, args } => {
            if let Some(narrow) = narrowed(wb, at, expr) {
                // Not the whole range that `INDEX` is told.
                for part in std::iter::once(&narrow.cells).chain(narrow.asks) {
                    if collect_expr_deps_budgeted(
                        wb,
                        formula_cells,
                        at,
                        part,
                        out,
                        steps,
                        max_steps,
                        start,
                        max_duration,
                        name_depth,
                    ) {
                        return true;
                    }
                }
                return false;
            }
            for a in read_parts(wb, at, name, args) {
                if collect_expr_deps_budgeted(
                    wb,
                    formula_cells,
                    at,
                    a,
                    out,
                    steps,
                    max_steps,
                    start,
                    max_duration,
                    name_depth,
                ) {
                    return true;
                }
            }
            false
        }
        // A defined name is a reference in disguise: follow its definition so the cell
        // is ordered after (and participates in cycles with) whatever the name points at.
        Expr::Name(name) => {
            if name_depth >= MAX_NAME_DEPTH {
                return false;
            }
            let Some((scope, sub)) = tables::definition(wb, at, name, NAME_PARSE_DEPTH) else {
                return false;
            };
            if is_function(&sub) {
                return false;
            }
            collect_expr_deps_budgeted(
                wb,
                formula_cells,
                (scope, at.1, at.2),
                &sub,
                out,
                steps,
                max_steps,
                start,
                max_duration,
                name_depth + 1,
            )
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_expr_deps_with_deadline(
    wb: &Workbook,
    formula_cells: &FormulaCells,
    at: CellCoord,
    expr: &Expr,
    out: &mut Vec<CellCoord>,
    shared: &mut SharedRanges,
    steps: &mut usize,
    max_steps: usize,
    deadline: &mut MonotonicDeadline<'_>,
    name_depth: usize,
) -> Result<bool> {
    *steps += 1;
    if *steps > max_steps || (steps.is_multiple_of(256) && deadline.check_expired()?) {
        return Ok(true);
    }

    match expr {
        Expr::CellRef { sheet, row, col } => {
            let s_idx = match sheet {
                Some(name) => match wb.sheet_index_by_name(name) {
                    Some(idx) => idx,
                    None => return Ok(false),
                },
                None => at.0,
            };
            out.push((s_idx, *row, *col));
            formula_cells.reaching_into((s_idx, *row, *col, *row, *col), &mut shared.reaching);
            *steps += formula_cells.spilled_steps();
            out.extend(formula_cells.spilling_into((s_idx, *row, *col, *row, *col)));
            Ok(false)
        }
        Expr::RangeRef {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
        } => {
            let s_idx = match sheet {
                Some(name) => match wb.sheet_index_by_name(name) {
                    Some(idx) => idx,
                    None => return Ok(false),
                },
                None => at.0,
            };
            let range: RangeKey = (s_idx, *start_row, *start_col, *end_row, *end_col);
            add_range_deps(
                formula_cells,
                range,
                out,
                shared,
                steps,
                max_steps,
                deadline,
            )
        }
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => collect_expr_deps_with_deadline(
            wb,
            formula_cells,
            at,
            expr,
            out,
            shared,
            steps,
            max_steps,
            deadline,
            name_depth,
        ),
        Expr::Binary { left, rest } => {
            if collect_expr_deps_with_deadline(
                wb,
                formula_cells,
                at,
                left,
                out,
                shared,
                steps,
                max_steps,
                deadline,
                name_depth,
            )? {
                return Ok(true);
            }
            for (_, right) in rest {
                if collect_expr_deps_with_deadline(
                    wb,
                    formula_cells,
                    at,
                    right,
                    out,
                    shared,
                    steps,
                    max_steps,
                    deadline,
                    name_depth,
                )? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Expr::Call { name, args } => {
            if let Some(narrow) = narrowed(wb, at, expr) {
                // Not the whole range that `INDEX` is told.
                for part in std::iter::once(&narrow.cells).chain(narrow.asks) {
                    if collect_expr_deps_with_deadline(
                        wb,
                        formula_cells,
                        at,
                        part,
                        out,
                        shared,
                        steps,
                        max_steps,
                        deadline,
                        name_depth,
                    )? {
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
            for a in read_parts(wb, at, name, args) {
                if collect_expr_deps_with_deadline(
                    wb,
                    formula_cells,
                    at,
                    a,
                    out,
                    shared,
                    steps,
                    max_steps,
                    deadline,
                    name_depth,
                )? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Expr::Name(name) => {
            if name_depth >= MAX_NAME_DEPTH {
                return Ok(false);
            }
            let Some((scope, sub)) = tables::definition(wb, at, name, NAME_PARSE_DEPTH) else {
                return Ok(false);
            };
            if is_function(&sub) {
                return Ok(false);
            }
            collect_expr_deps_with_deadline(
                wb,
                formula_cells,
                (scope, at.1, at.2),
                &sub,
                out,
                shared,
                steps,
                max_steps,
                deadline,
                name_depth + 1,
            )
        }
        _ => Ok(false),
    }
}
