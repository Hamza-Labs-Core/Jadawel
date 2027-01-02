// SPDX-License-Identifier: MPL-2.0
//! The formulas of formatting rules, which are worked out for the cells on the screen. As
//! Excel does, they work with all cells of a range one by one.
use super::*;
use crate::model::MergedRange;

/// How long the rules of one screen may take.
const TIME: Duration = Duration::from_millis(500);

/// What was read for one formula and helps the next ones.
#[derive(Default)]
pub(crate) struct Shared {
    totals: HashMap<RangeKey, RangeTotals>,
    blocks: HashMap<(usize, u32, u32), conditions::Blocks>,
    too_long: Vec<RangeKey>,
    fillers: HashMap<usize, Arc<[(u32, u32)]>>,
    ranks: statistics::Ranks,
    patterns: patterns::Patterns,
    /// The cells that have no known result, once they were looked for.
    in_doubt: Option<BTreeSet<CellCoord>>,
    /// There are too many of them to look at.
    is_hopeless: bool,
}

const MAX_IN_DOUBT: usize = 1_000_000;

/// The most cells that a result of unknown size is taken to fill.
const ANY_SIZE: (u32, u32) = (1000, 100);

/// The cells without a known result, and those that the results of a formula may go to.
fn in_doubt(wb: &Workbook) -> Option<BTreeSet<CellCoord>> {
    let mut found = BTreeSet::new();
    for (index, sheet) in wb.sheets.iter().enumerate() {
        for (&(row, col), cell) in sheet.cells.scan() {
            // The cells around this one have their results.
            let is_alone = cell.lacks_first_result();
            let is_unknown = match cell.value {
                CellValue::Error(CellError::Name) => cell.worked_out.0,
                CellValue::Error(error) => error.is_ours(),
                _ => false,
            };
            if !is_unknown && !is_alone {
                continue;
            }
            let at = (index, row, col);
            found.insert(at);
            if let Some(spill) = cell.spill.as_ref().filter(|_| !is_alone) {
                let size = (spill.rows.max(ANY_SIZE.0), spill.cols.max(ANY_SIZE.1));
                for area in spill::free_cells(wb, at, size, &[]) {
                    found.extend(spill::cells(at, area));
                }
            }
            if found.len() > MAX_IN_DOUBT {
                return None;
            }
        }
    }
    Some(found)
}

pub(crate) struct Checks<'a> {
    wb: &'a Workbook,
    shared: &'a mut Shared,
    now: Option<NaiveDateTime>,
    limits: EvalLimits,
    deadline: MonotonicDeadline<'static>,
    steps: usize,
    cells: usize,
    none: HashSet<CellCoord>,
    late: bool,
}

impl<'a> Checks<'a> {
    pub fn new(
        wb: &'a Workbook,
        shared: &'a mut Shared,
        now: Option<NaiveDateTime>,
    ) -> Option<Self> {
        if shared.in_doubt.is_none() {
            let found = in_doubt(wb);
            shared.is_hopeless = found.is_none();
            shared.in_doubt = Some(found.unwrap_or_default());
        }
        Some(Self {
            wb,
            shared,
            now,
            limits: EvalLimits {
                // Without a clock only the steps count.
                max_steps: if cfg!(target_arch = "wasm32") {
                    2_000_000
                } else {
                    200_000_000
                },
                max_duration: TIME,
                ..EvalLimits::default()
            },
            deadline: MonotonicDeadline::start(&SystemClock, TIME).ok()?,
            steps: 0,
            cells: 0,
            none: HashSet::new(),
            late: false,
        })
    }

    pub fn workbook(&self) -> &'a Workbook {
        self.wb
    }

    /// Whether there is no time left.
    pub fn is_late(&self) -> bool {
        self.late
    }

    /// How much was done so far.
    pub fn work(&self) -> usize {
        self.steps + self.cells / 8
    }

    /// Count a cell that is looked at. Returns whether to go on.
    pub fn look(&mut self) -> bool {
        self.cells += 1;
        if self.cells.is_multiple_of(1024) {
            self.late |= self.deadline.check_expired().unwrap_or(true)
                || self.work() > self.limits.max_steps;
        }
        !self.late
    }

    /// Whether the value of a cell is not known.
    pub fn is_unknown(&self, at: CellCoord) -> bool {
        let in_doubt = self.shared.in_doubt.as_ref();
        self.shared.is_hopeless || in_doubt.is_some_and(|cells| cells.contains(&at))
    }

    /// Whether that is so for a cell of a range.
    pub fn has_unknown(&mut self, sheet: usize, area: MergedRange) -> bool {
        let Some(in_doubt) = self.shared.in_doubt.take() else {
            return true;
        };
        let first = (sheet, area.start_row, area.start_col);
        let mut cells = in_doubt.range(first..=(sheet, area.end_row, area.end_col));
        // Without time left, nothing is known for sure.
        let found = cells
            .any(|&(_, _, col)| !self.look() || (area.start_col..=area.end_col).contains(&col));
        self.shared.in_doubt = Some(in_doubt);
        found || self.shared.is_hopeless
    }

    /// The result of a formula in a cell, or `None` if it is not known.
    pub fn value(&mut self, at: CellCoord, formula: &str) -> Option<CellValue> {
        let value = self.work_out(at, formula, |ctx, wb, mut expr| {
            let mut settled = expr.clone();
            settle_lines(wb, at, &mut settled, None);
            let is_single = settled == expr;
            if !is_single {
                settle_lines(wb, at, &mut expr, Some(1));
            }
            // A block of values has a first one here, as in Excel.
            let value = if is_single && !has_blocks(&expr) {
                ctx.eval_expr(wb, at.0, at.1, at.2, &expr)
            } else {
                ctx.grid(wb, at, &expr).first()
            };
            ctx.unsupported |= unknown(&value);
            value
        })?;
        // Excel has no such errors, or has a value where there is no sheet here.
        let is_ours = matches!(
            value,
            CellValue::Error(
                CellError::Ref
                    | CellError::Name
                    | CellError::Limit
                    | CellError::Circular
                    | CellError::Unknown
            )
        );
        (!is_ours).then_some(value)
    }

    /// All that a formula in a cell gives, such as the cells of a range. `None` if that is
    /// not known, or is an error.
    pub fn grid(&mut self, at: CellCoord, formula: &str) -> Option<Grid> {
        let grid = self.work_out(at, formula, |ctx, wb, expr| ctx.grid(wb, at, &expr))?;
        let is_error = grid.is_one() && matches!(grid.first(), CellValue::Error(_));
        (!is_error).then_some(grid)
    }

    /// `None` if the formula cannot be read, or something in it is not known.
    fn work_out<T>(
        &mut self,
        at: CellCoord,
        formula: &str,
        run: impl FnOnce(&mut EvalCtx<'_, '_>, &Workbook, Expr) -> T,
    ) -> Option<T> {
        if self.shared.is_hopeless {
            return None;
        }
        let wb = self.wb;
        let mut expr = wb.parse_formula(formula, self.limits.max_depth).ok()?;
        tables::resolve(wb, at, &mut expr);
        let mut ctx = EvalCtx {
            audit: None,
            limits: &self.limits,
            now: self.now,
            deadline: &mut self.deadline,
            steps: self.steps,
            skips: 0,
            work_carry: 0,
            depth: 0,
            lambda_depth: 0,
            lambda_calls: 0,
            timed_out: false,
            unsupported: false,
            limit_hit: false,
            no_clock: false,
            reads_unknown: false,
            limit_coords: BTreeSet::new(),
            unknown_coords: self.shared.in_doubt.take().unwrap_or_default(),
            lacks: Default::default(),
            totals: Some(std::mem::take(&mut self.shared.totals)),
            blocks: std::mem::take(&mut self.shared.blocks),
            too_long: std::mem::take(&mut self.shared.too_long),
            fillers: std::mem::take(&mut self.shared.fillers),
            ranks: std::mem::take(&mut self.shared.ranks),
            patterns: std::mem::take(&mut self.shared.patterns),
            circular: &self.none,
            seed: random_seed(),
            draw: 0,
        };
        if moving::moves(wb, at, &expr, true) {
            expr = ctx.place(wb, at, &expr, false).0;
        }
        let result = run(&mut ctx, wb, expr);
        let is_known = !ctx.unsupported && !ctx.limit_hit && !ctx.timed_out;
        self.steps = ctx.steps.max(self.steps + 1);
        self.cells += ctx.skips;
        self.late |= ctx.timed_out;
        self.shared.totals = ctx.totals.take().unwrap_or_default();
        self.shared.in_doubt = Some(std::mem::take(&mut ctx.unknown_coords));
        self.shared.blocks = std::mem::take(&mut ctx.blocks);
        self.shared.too_long = std::mem::take(&mut ctx.too_long);
        self.shared.fillers = std::mem::take(&mut ctx.fillers);
        self.shared.ranks = std::mem::take(&mut ctx.ranks);
        self.shared.patterns = std::mem::take(&mut ctx.patterns);
        is_known.then_some(result)
    }
}

/// Whether two values compare as a formula says, such as `>=`. An error does not.
pub(crate) fn holds(a: &CellValue, op: BinaryOp, b: &CellValue) -> bool {
    if matches!(a, CellValue::Error(_)) || matches!(b, CellValue::Error(_)) {
        return false;
    }
    compare_binary(op, a, b) == CellValue::Bool(true)
}
