// SPDX-License-Identifier: MPL-2.0
//! The formulas of formatting rules, which are worked out for the cells on the screen. As
//! Excel does, they work with all cells of a range one by one.
use super::*;

/// How long the rules of one screen may take.
const TIME: Duration = Duration::from_secs(1);

/// What was read for one formula and helps the next ones.
#[derive(Default)]
pub(crate) struct Shared {
    totals: HashMap<RangeKey, RangeTotals>,
    blocks: HashMap<(usize, u32, u32), conditions::Blocks>,
    too_long: Vec<RangeKey>,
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

    /// The result of a formula in a cell, or `None` if it is not known.
    pub fn value(&mut self, at: CellCoord, formula: &str) -> Option<CellValue> {
        let wb = self.wb;
        let mut expr = wb.parse_formula(formula, self.limits.max_depth).ok()?;
        tables::resolve(wb, at, &mut expr);
        let mut settled = expr.clone();
        settle_lines(wb, at, &mut settled, None);
        let is_single = settled == expr;
        if !is_single {
            settle_lines(wb, at, &mut expr, Some(1));
        }
        let mut ctx = EvalCtx {
            limits: &self.limits,
            now: self.now,
            deadline: &mut self.deadline,
            steps: self.steps,
            skips: 0,
            work_carry: 0,
            depth: 0,
            timed_out: false,
            unsupported: false,
            limit_hit: self.now.is_none() && formula.contains("()"),
            limit_coords: BTreeSet::new(),
            totals: Some(std::mem::take(&mut self.shared.totals)),
            blocks: std::mem::take(&mut self.shared.blocks),
            too_long: std::mem::take(&mut self.shared.too_long),
            circular: &self.none,
            seed: random_seed(),
        };
        let value = if is_single {
            ctx.eval_expr(wb, at.0, at.1, at.2, &expr)
        } else {
            ctx.grid(wb, at, &expr).first()
        };
        let is_known = !ctx.unsupported && !ctx.limit_hit && !unknown(&value);
        self.steps = ctx.steps.max(self.steps + 1);
        self.cells += ctx.skips;
        self.late |= ctx.timed_out;
        self.shared.totals = ctx.totals.take().unwrap_or_default();
        self.shared.blocks = std::mem::take(&mut ctx.blocks);
        self.shared.too_long = std::mem::take(&mut ctx.too_long);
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
        (is_known && !is_ours).then_some(value)
    }
}

/// Whether two values compare as a formula says, such as `>=`. An error does not.
pub(crate) fn holds(a: &CellValue, op: BinaryOp, b: &CellValue) -> bool {
    if matches!(a, CellValue::Error(_)) || matches!(b, CellValue::Error(_)) {
        return false;
    }
    eval_binary(op, a.clone(), b.clone()) == CellValue::Bool(true)
}
