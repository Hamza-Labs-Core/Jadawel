use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDateTime, Timelike};
use tracing::{debug, warn};

use crate::clock::{CalcClock, CivilDate, ClockError, MonotonicDeadline, SystemClock};
use crate::decimal::{self, Rounding};
use crate::error::Result;
use crate::formula::ast::{
    BinaryOp, CellCoord, DependencyGraph, Expr, Grid, Loose, UnaryOp, TOO_MUCH,
};
use crate::formula::cells::{FormulaCells, RangeKey};
use crate::formula::over_sheets::{is_one_block, Allowance};
use crate::formula::tables;
use crate::hijri::{self, HijriDate, HijriLang};
use crate::model::{
    Cell, CellError, CellValue, MergedRange, Workbook, WorkedOut, MAX_CELL_TEXT_CHARS,
    MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use crate::numfmt;
use crate::security::SecurityLimits;

mod aggregate;
mod arrays;
mod conditions;
mod database;
mod dates;
mod engineering;
mod info;
mod inputs;
mod lines;
mod lookup;
mod math;
mod matrix;
mod moving;
mod old_results;
mod patterns;
mod places;
mod rules;
mod sparse;
pub(crate) mod spill;
mod statistics;
mod text_order;
mod texts;
mod what_if;
use arrays::{
    can_be_blank, can_be_error, has_blocks, is_error, is_open_truth, known_gaps, literal,
    may_fill_array, unknown, Goal,
};
pub(crate) use arrays::{can_give_block, gives_block, is_always_one, is_newer, keeps_list};
pub(super) use arrays::{defined_lambda, without_user_defined};
pub(crate) use dates::{month_named, names_month, MonthName};
pub(crate) use inputs::{note as note_inputs, text_number, WAS_OLD};
use lines::{array_cells, settle_lines};
pub use old_results::{OldResult, OldResults};
pub(crate) use rules::{holds, Checks, Shared};
use spill::Spills;
pub(crate) use what_if::{lacks_result, shows_unresolved};

/// Strict safety bounds for formula evaluation on untrusted spreadsheets.
#[derive(Debug, Clone)]
pub struct EvalLimits {
    /// Maximum AST/call/graph evaluation steps across a recalculation run.
    pub max_steps: usize,
    /// Maximum AST & call recursion depth.
    pub max_depth: usize,
    /// Wall-clock deadline for recalculating a workbook.
    /// On wasm32 only zero-duration preflights expire. Work is bounded by steps instead.
    pub max_duration: Duration,
    /// Maximum materialized range elements inspected in a single range operation.
    pub max_range_elements: usize,
    /// The same for `SUM`, `COUNT`, `COUNTA`, `AVERAGE`, `MIN` and `MAX` of one range, which
    /// go through its cells without a copy of them. `None` is [`Self::max_range_elements`].
    pub max_aggregate_elements: Option<usize>,
}

impl EvalLimits {
    /// The limits for a workbook with these ones. If it may have more cells than one that
    /// nobody chose to open, a total may go through all of them. Everything else that a
    /// formula does with a range is as limited as in [`Self::default`].
    pub fn for_security_limits(limits: &SecurityLimits) -> Self {
        let usual = Self::default();
        let cells = limits.max_materialized_cells;
        if cells <= SecurityLimits::default().max_materialized_cells {
            return usual;
        }
        Self {
            // Several formulas may each need all cells.
            max_steps: cells.saturating_mul(4).max(usual.max_steps),
            max_duration: Duration::from_secs(10),
            max_aggregate_elements: Some(cells),
            ..usual
        }
    }
}

impl Default for EvalLimits {
    fn default() -> Self {
        Self {
            max_steps: 500_000,
            max_depth: 64,
            max_duration: Duration::from_secs(2),
            max_range_elements: 200_000,
            max_aggregate_elements: None,
        }
    }
}

/// Summary of a workbook recalculation pass.
///
/// Marked `#[non_exhaustive]`: read the fields, but do not build or exhaustively
/// destructure the struct outside this crate, so counters can be added later.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct RecalcReport {
    pub evaluated_cells: usize,
    pub circular_cells: usize,
    pub steps_used: usize,
    pub timed_out: bool,
    /// Formula cells without a result of their own because something in them is
    /// unsupported: they kept a cached value, or show `#UNKNOWN!` if there was none.
    pub unsupported_cells: usize,
    /// Formulas that an edit replaced by their results, because a table header only
    /// holds text.
    pub formulas_as_values: usize,
    /// Formatting rules that a fill could not take along.
    pub rules_left: usize,
    /// The same for rules that say what may be typed.
    pub entries_left: usize,
    /// The filled cells keep the rules they had, because these could not be changed.
    pub rules_kept: bool,
    /// Formula cells evaluated to a fresh result in this pass.
    pub evaluated_coords: BTreeSet<CellCoord>,
    /// Formula cells participating in a circular reference cycle.
    pub circular_coords: BTreeSet<CellCoord>,
    /// Formulas with a `#SPILL!` of their own: other content is in the way of their results,
    /// they would go over the edge of the sheet, or their size still changes after many
    /// passes. A formula that only passes on the error of another one is not among them.
    pub blocked_coords: BTreeSet<CellCoord>,
    /// Formula cells that kept a cached value due to unsupported syntax/functions/clock/limits,
    /// or that show `#UNKNOWN!` because there was none.
    pub unsupported_coords: BTreeSet<CellCoord>,
    /// Formula cells skipped or aborted after step or monotonic-deadline exhaustion.
    pub timed_out_coords: BTreeSet<CellCoord>,
    /// The cells whose result may be out of date, those included that are worked out from
    /// one that is.
    pub old_results: OldResults,
}

impl RecalcReport {
    /// Cached formula values may no longer match their inputs, or there is none.
    pub fn incomplete(&self) -> bool {
        self.timed_out || self.unsupported_cells != 0
    }
}

/// Bounded preflight checking whether materializing array follower cells would exceed
/// [`Workbook::max_cells`]. Respects `limits.max_steps` and `limits.max_duration`, deduplicates
/// overlapping follower coordinates, and exits immediately once the cap is exceeded.
///
/// Returns `Ok(true)` if within budget, `Ok(false)` if work/time limits were exhausted, or
/// `Err(SecurityLimit)` if the materialized workbook would exceed [`Workbook::max_cells`].
pub(crate) fn preflight_array_cell_budget(
    wb: &Workbook,
    array_anchors: &[(CellCoord, crate::model::MergedRange, Arc<str>)],
    limits: &EvalLimits,
    deadline: &mut MonotonicDeadline<'_>,
    steps: &mut usize,
) -> Result<bool> {
    if deadline.check_expired()? {
        return Ok(false);
    }
    let existing_total: usize = wb
        .sheets
        .iter()
        .map(|s| s.cells.len())
        .fold(0usize, usize::saturating_add);
    let mut new_coords: HashSet<CellCoord> = HashSet::new();
    for &((s, ar_r, ar_c), range, _) in array_anchors {
        *steps = steps.saturating_add(1);
        if *steps > limits.max_steps || deadline.check_expired()? {
            return Ok(false);
        }
        let rows = range
            .end_row
            .saturating_sub(range.start_row)
            .saturating_add(1) as usize;
        let cols = range
            .end_col
            .saturating_sub(range.start_col)
            .saturating_add(1) as usize;
        if rows.saturating_mul(cols) > 4096 {
            continue;
        }
        if let Some(sh) = wb.sheets.get(s) {
            for r in range.start_row..=range.end_row {
                for c in range.start_col..=range.end_col {
                    *steps = steps.saturating_add(1);
                    if *steps > limits.max_steps
                        || (*steps & 0xFF == 0 && deadline.check_expired()?)
                    {
                        return Ok(false);
                    }
                    if !(r == ar_r && c == ar_c) && sh.get_cell(r, c).is_none() {
                        new_coords.insert((s, r, c));
                        if existing_total.saturating_add(new_coords.len()) > wb.max_cells() {
                            return Err(crate::error::JadawelError::SecurityLimit(
                                "array formula materialization exceeded session cell budget"
                                    .to_string(),
                            ));
                        }
                    }
                }
            }
        }
    }
    Ok(!deadline.check_expired()?)
}

pub(crate) fn local_now() -> Option<NaiveDateTime> {
    SystemClock.local_datetime().ok()
}

/// Evaluates and updates formula cells in `wb` in dependency order.
///
/// - Opt-in (loading stays cache-first).
/// - Dependency graph construction and evaluation both run under [`EvalLimits`].
/// - Circular references are marked `#CIRC!`.
/// - Other workbooks are never read. A formula with a link to one keeps the value cached in
///   the file, and is `#UNKNOWN!` if there is none.
/// - Budget exhaustion (`#LIMIT!`) **never overwrites an existing cached value**.
/// - A formula that uses a function or name this engine does not implement keeps the
///   value cached in the file, so its dependents are computed from that value. It only
///   becomes `#NAME?` when the file carried no cached value for it.
///
/// Recalculate using local time on native targets. On wasm32, use
/// [`recalculate_workbook_with_clock`] or [`recalculate_workbook_with_date_and_clock`].
pub fn recalculate_workbook(wb: &mut Workbook, limits: &EvalLimits) -> Result<RecalcReport> {
    recalculate_workbook_with_clock(wb, limits, &SystemClock)
}

/// Use one timestamp for the entire pass with the default platform monotonic clock.
/// With no clock, preserve cached results for clock-dependent formulas and report them
/// as unsupported.
pub fn recalculate_workbook_at(
    wb: &mut Workbook,
    limits: &EvalLimits,
    now: Option<NaiveDateTime>,
) -> Result<RecalcReport> {
    recalculate_workbook_inner(wb, limits, now, &SystemClock)
}

/// Recalculate using an injected monotonic and civil-date [`CalcClock`].
///
/// Samples `clock.local_datetime()` once for the entire pass and enforces
/// `limits.max_duration` across preflight, dependency graph construction, and evaluation.
pub fn recalculate_workbook_with_clock(
    wb: &mut Workbook,
    limits: &EvalLimits,
    clock: &dyn CalcClock,
) -> Result<RecalcReport> {
    let now = match clock.local_datetime() {
        Ok(dt) => Some(dt),
        Err(ClockError::Unavailable) => None,
        Err(err) => return Err(err.into()),
    };
    recalculate_workbook_inner(wb, limits, now, clock)
}

/// Recalculate with an explicit journaled [`CivilDate`] and an injected monotonic [`CalcClock`].
///
/// Replaying a journaled edit across midnight passes the original [`CivilDate`] here while
/// enforcing fresh monotonic deadlines from `clock`.
pub fn recalculate_workbook_with_date_and_clock(
    wb: &mut Workbook,
    limits: &EvalLimits,
    date: Option<CivilDate>,
    clock: &dyn CalcClock,
) -> Result<RecalcReport> {
    let now = match date {
        Some(d) => Some(d.to_naive_datetime().ok_or(ClockError::InvalidDate)?),
        None => None,
    };
    recalculate_workbook_inner(wb, limits, now, clock)
}

#[tracing::instrument(skip(wb, limits, now, clock), fields(sheets = wb.sheets.len()))]
fn recalculate_workbook_inner(
    wb: &mut Workbook,
    limits: &EvalLimits,
    now: Option<NaiveDateTime>,
    clock: &dyn CalcClock,
) -> Result<RecalcReport> {
    let mut deadline = MonotonicDeadline::start(clock, limits.max_duration)?;
    let seed = clock.random_seed().unwrap_or_else(random_seed);
    let mut rounded = (!wb.calculation.full_precision).then(|| wb.clone());
    let target = rounded.as_mut().unwrap_or(wb);
    target.round_inputs();
    let tables = target.calculation.mode != crate::calculation::Mode::AutoNoTable
        && target.sheets.iter().any(|s| {
            s.cells
                .busy()
                .any(|(_, c)| crate::what_if::DataTable::of(c).is_some())
        });
    let report = if tables {
        what_if::calculate(target, limits, now, seed, &mut deadline)?
    } else if let Some((told, missing)) = what_if::without_result(target, limits.max_steps) {
        let before = target.old_results.clone();
        // What a file leaves out takes its share of the work as well. It is counted once, and then
        // all passes together have what is left.
        let whole = (missing > 0).then(|| target.clone());
        let budget = EvalLimits {
            max_steps: limits.max_steps.saturating_sub(missing),
            ..limits.clone()
        };
        let mut report = spill::settle(
            target,
            &budget,
            &mut deadline,
            |wb, limits, deadline, spills| {
                let mut told = told.clone();
                recalculate_once(wb, limits, now, seed, deadline, spills, &mut told)
            },
        )?;
        report.steps_used = report.steps_used.saturating_add(missing);
        match whole.filter(|_| report.timed_out) {
            // Nobody gets a mixture of old and new results, as with tables that are worked out.
            Some(whole) => {
                *target = whole;
                what_if::not_begun(target, limits)
            }
            None => {
                what_if::mark_kept(target, &told, &before, &mut report);
                report
            }
        }
    } else {
        what_if::not_begun(target, limits)
    };
    if let Some(rounded) = rounded {
        *wb = rounded;
    }
    wb.needs_calculation = report.timed_out;
    wb.old_results = report.old_results.clone();
    Ok(report)
}

/// Where the numbers of `RANDARRAY` start, another place each time. See also
/// [`CalcClock::random_seed`].
fn random_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let clock = local_now().map_or(0, |now| now.and_utc().timestamp_micros() as u64);
    let hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.finish() ^ clock.wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// Before this, `unknown` has the cells without a formula of their own for which there is no
/// result. After it, it has all cells without one, also if they show an error that says so.
fn recalculate_once(
    wb: &mut Workbook,
    limits: &EvalLimits,
    now: Option<NaiveDateTime>,
    seed: u64,
    deadline: &mut MonotonicDeadline<'_>,
    spills: &mut Spills,
    unknown: &mut BTreeSet<CellCoord>,
) -> Result<RecalcReport> {
    let mut parsed: HashMap<CellCoord, Expr> = HashMap::new();
    let mut parse_errors: Vec<(CellCoord, CellError)> = Vec::new();
    let mut array_anchors: Vec<(CellCoord, crate::model::MergedRange, Arc<str>)> = Vec::new();
    let mut loose = Loose::default();
    let spilled = spills.expected().len() / 64;
    let mut over_sheets = Allowance::for_workbook(limits, spilled);
    let mut blocks: HashMap<CellCoord, Expr> = HashMap::new();

    for (s_idx, sheet) in wb.sheets.iter().enumerate() {
        for (&(r, c), cell) in sheet.cells.busy() {
            if let Some(formula) = &cell.formula {
                if crate::what_if::DataTable::of(cell).is_some() {
                    continue;
                }
                let area = cell
                    .array_range
                    .filter(|ar| ar.end_row > ar.start_row || ar.end_col > ar.start_col);
                if let Some(ar) = area {
                    array_anchors.push(((s_idx, r, c), ar, formula.clone()));
                }
                match wb.parse_formula(formula, limits.max_depth) {
                    Ok(mut expr) => {
                        let cells = area.map_or(1, |ar| {
                            let rows = ar.end_row.saturating_sub(ar.start_row) as usize + 1;
                            rows.saturating_mul(
                                ar.end_col.saturating_sub(ar.start_col) as usize + 1,
                            )
                        });
                        tables::resolve_one(wb, (s_idx, r, c), &mut expr, cells, &mut over_sheets);
                        if area.is_some() {
                            blocks.insert((s_idx, r, c), expr.clone());
                        }
                        let reads = inputs::loose(wb, (s_idx, r, c), formula, Some(&expr));
                        if !reads.is_empty() {
                            loose.reads.push(((s_idx, r, c), reads));
                        }
                        spills.moving.hold(wb, (s_idx, r, c), &expr);
                        // One that fills other cells works with blocks as it is.
                        if !spills.holds((s_idx, r, c)) {
                            settle_lines(wb, (s_idx, r, c), &mut expr, array_cells(cell));
                        }
                        parsed.insert((s_idx, r, c), expr);
                    }
                    Err(_) => {
                        // The error text can quote the formula, so only its position is logged.
                        warn!(sheet = s_idx, row = r, col = c, "formula parse error");
                        parse_errors.push(((s_idx, r, c), CellError::Value));
                        let reads = inputs::loose(wb, (s_idx, r, c), formula, None);
                        loose.unread.push((s_idx, r, c));
                        loose.reads.push(((s_idx, r, c), reads));
                    }
                }
            }
        }
    }

    // What the sums over several sheets take is not taken from the other formulas.
    let limits = &EvalLimits {
        max_steps: limits.max_steps.saturating_add(over_sheets.spent()),
        ..limits.clone()
    };

    // Run bounded array-follower preflight BEFORE mutating any cell in `wb`.
    let mut preflight_steps = 0usize;
    if !preflight_array_cell_budget(wb, &array_anchors, limits, deadline, &mut preflight_steps)? {
        let late: BTreeSet<CellCoord> = parsed.keys().copied().collect();
        let report = RecalcReport {
            evaluated_cells: 0,
            circular_cells: 0,
            steps_used: preflight_steps,
            timed_out: true,
            formulas_as_values: 0,
            rules_left: 0,
            entries_left: 0,
            rules_kept: false,
            unsupported_cells: 0,
            evaluated_coords: BTreeSet::new(),
            circular_coords: BTreeSet::new(),
            blocked_coords: BTreeSet::new(),
            unsupported_coords: BTreeSet::new(),
            old_results: old_results::all_late(wb, &late),
            timed_out_coords: late,
        };
        warn!(
            ?report,
            "array preflight exceeded budget; preserving cached values"
        );
        return Ok(report);
    }

    if !spills.moving.guessed {
        preflight_steps += moving::guess(wb, limits, deadline, now, &mut spills.moving);
    }

    let areas: Vec<(CellCoord, crate::model::MergedRange)> = array_anchors
        .iter()
        .map(|&(at, area, _)| (at, area))
        .collect();
    loose.areas = &areas;
    let (graph, graph_steps, graph_timed_out) = DependencyGraph::build_with_deadline(
        wb,
        &parsed,
        spills.expected(),
        &spills.moving.told(wb),
        &loose,
        deadline,
        limits.max_steps.saturating_sub(preflight_steps),
        true,
    )?;
    if graph_timed_out {
        let mut unsupported_coords: BTreeSet<CellCoord> = BTreeSet::new();
        for ((s, r, c), _) in &parse_errors {
            if wb
                .sheets
                .get(*s)
                .and_then(|sh| sh.get_cell(*r, *c))
                .is_some_and(|cell| !cell.value.is_empty())
            {
                unsupported_coords.insert((*s, *r, *c));
            }
        }
        let mut late: BTreeSet<CellCoord> = parsed.keys().copied().collect();
        late.extend(&unsupported_coords);
        let report = RecalcReport {
            evaluated_cells: 0,
            circular_cells: 0,
            steps_used: preflight_steps.saturating_add(graph_steps),
            timed_out: true,
            formulas_as_values: 0,
            rules_left: 0,
            entries_left: 0,
            rules_kept: false,
            unsupported_cells: unsupported_coords.len(),
            evaluated_coords: BTreeSet::new(),
            circular_coords: BTreeSet::new(),
            blocked_coords: BTreeSet::new(),
            unsupported_coords,
            old_results: old_results::all_late(wb, &late),
            timed_out_coords: late,
        };
        warn!(
            ?report,
            "dependency graph exceeded budget; preserving cached values"
        );
        return Ok(report);
    }
    // Nobody knows what these have to wait for, or whether they wait for themselves. They have no
    // new result, and neither has what reads them. All the others are worked out.
    for &at in &graph.incomplete {
        let expr = Expr::Call {
            name: TOO_MUCH.into(),
            args: Vec::new(),
        };
        spills.moving.replace(at, &expr);
        if let Some(block) = blocks.get_mut(&at) {
            *block = expr.clone();
        }
        parsed.insert(at, expr);
    }

    // Snapshot formula cells and sheet extents before any mutation so an invalid/regressing
    // monotonic reading mid-pass (including during array spill) leaves workbook state untouched.
    let initial_extents: Vec<(u32, u32)> =
        wb.sheets.iter().map(|s| (s.max_row, s.max_col)).collect();
    let mut pre_pass_snapshot: HashMap<CellCoord, Option<Cell>> = HashMap::new();
    for &coord in parsed.keys() {
        let cell = wb
            .sheets
            .get(coord.0)
            .and_then(|sh| sh.get_cell(coord.1, coord.2))
            .cloned();
        pre_pass_snapshot.insert(coord, cell);
    }
    for &(coord, _) in &parse_errors {
        pre_pass_snapshot.entry(coord).or_insert_with(|| {
            wb.sheets
                .get(coord.0)
                .and_then(|sh| sh.get_cell(coord.1, coord.2))
                .cloned()
        });
    }

    let mut unsupported_coords: BTreeSet<CellCoord> = BTreeSet::new();
    let mut unknown_coords: BTreeSet<CellCoord> = BTreeSet::new();
    for ((s, r, c), err) in parse_errors {
        if let Some(cell) = wb.sheets.get_mut(s).and_then(|sh| sh.get_cell_mut(r, c)) {
            let is_new = cell.value.is_empty();
            if is_new || cell.worked_out.0 {
                cell.set_result(CellValue::Error(err));
                unknown_coords.insert((s, r, c));
            }
            if !is_new {
                unsupported_coords.insert((s, r, c));
            }
        }
    }

    unknown_coords.extend(spills.stuck());
    unknown_coords.extend(unknown.iter());

    let nodes: Vec<CellCoord> = parsed.keys().copied().collect();
    let (mut order, pending) = graph.topo_sort(&nodes);
    let mut circular = HashSet::new();
    let mut repeats = HashMap::new();
    let mut path = Vec::new();
    let settings = wb.calculation;
    if !pending.is_empty() {
        for mut group in graph.components(&pending) {
            let cyclic = group.len() > 1
                || graph
                    .deps
                    .get(&group[0])
                    .is_some_and(|d| d.contains(&group[0]));
            if cyclic && !settings.iterate {
                if path.is_empty() {
                    path = graph.cycle(&group);
                }
                circular.extend(group.into_iter().filter(|&n| pending.contains(&n)));
                continue;
            }
            group.retain(|n| pending.contains(n));
            if cyclic && !group.is_empty() {
                repeats.insert(order.len(), group.len());
                for &(s, r, c) in &group {
                    if let Some(cell) = wb.sheets[s].get_cell_mut(r, c) {
                        if !matches!(cell.value, CellValue::Number(_)) {
                            cell.set_result(CellValue::Number(0.));
                        }
                    }
                }
            }
            order.extend(group);
        }
    }

    for &(s, r, c) in &circular {
        spills.is_circular((s, r, c));
        if let Some(cell) = wb.sheets.get_mut(s).and_then(|sh| sh.get_cell_mut(r, c)) {
            cell.set_result(CellValue::Error(CellError::Circular));
        }
    }

    let mut ctx = EvalCtx {
        audit: None,
        limits,
        now,
        deadline,
        steps: preflight_steps.saturating_add(graph_steps),
        skips: 0,
        work_carry: 0,
        depth: 0,
        lambda_calls: 0,
        lambda_depth: 0,
        timed_out: false,
        unsupported: false,
        filling: None,
        goal: Goal::Result,
        limit_hit: false,
        no_clock: false,
        limit_coords: BTreeSet::new(),
        limit_areas: BTreeMap::new(),
        unknown_coords,
        lacks: Default::default(),
        totals: Some(HashMap::new()),
        blocks: HashMap::new(),
        too_long: Vec::new(),
        fillers: HashMap::new(),
        ranks: Default::default(),
        patterns: Default::default(),
        circular: &circular,
        seed,
        draw: 0,
    };

    // Snapshot original cached values of formula and array cells before Pass 1 when arrays
    // exist so Pass 2 and array projection can restore the true pre-recalc cache if an
    // array follower later acquires a limit (instead of keeping a provisional Pass-1 overwrite).
    let original_values: HashMap<CellCoord, Original> = if array_anchors.is_empty() {
        HashMap::new()
    } else {
        let mut snap: HashMap<CellCoord, Original> = order
            .iter()
            .filter_map(|&coord| {
                let original = wb
                    .sheets
                    .get(coord.0)
                    .and_then(|sh| sh.get_cell(coord.1, coord.2))
                    .map(Original::of)?;
                (!original.value.is_empty()).then_some((coord, original))
            })
            .collect();
        for &((s, _, _), range, _) in &array_anchors {
            let rows = range
                .end_row
                .saturating_sub(range.start_row)
                .saturating_add(1) as usize;
            let cols = range
                .end_col
                .saturating_sub(range.start_col)
                .saturating_add(1) as usize;
            if rows.saturating_mul(cols) > 4096 {
                continue;
            }
            if let Some(sh) = wb.sheets.get(s) {
                for r in range.start_row..=range.end_row {
                    for c in range.start_col..=range.end_col {
                        if let Some(cell) = sh.get_cell(r, c) {
                            if !cell.value.is_empty() {
                                snap.entry((s, r, c)).or_insert_with(|| Original::of(cell));
                            }
                        }
                    }
                }
            }
        }
        snap
    };

    let mut evaluated_coords: BTreeSet<CellCoord> = BTreeSet::new();
    let mut timed_out_coords: BTreeSet<CellCoord> = BTreeSet::new();
    // Array formulas whose results may still have changed when the time was up.
    let mut unsettled: BTreeSet<CellCoord> = BTreeSet::new();
    let mut start = 0;
    while start < order.len() {
        let size = repeats.get(&start).copied();
        let end = start + size.unwrap_or(1);
        let rounds = if size.is_some() {
            settings.count.max(1)
        } else {
            1
        };
        for _ in 0..rounds {
            let mut stable = true;
            for &coord in &order[start..end] {
                if ctx.is_exhausted() {
                    ctx.timed_out = true;
                    timed_out_coords.insert(coord);
                    // Never overwrite an existing cached value with `#LIMIT!`.
                    if let Some(cell) = wb
                        .sheets
                        .get_mut(coord.0)
                        .and_then(|sh| sh.get_cell_mut(coord.1, coord.2))
                    {
                        if cell.value.is_empty() {
                            cell.set_result(CellValue::Error(CellError::Limit));
                        }
                    }
                    continue;
                }
                let Some(expr) = parsed.get(&coord) else {
                    continue;
                };
                ctx.begin();
                let placed = ctx.placed(wb, coord, spills, cells_of(wb, coord));
                let expr = placed.as_ref().unwrap_or(expr);
                let val = if spills.holds(coord) {
                    ctx.eval_spill(wb, coord, expr, spills)
                } else {
                    ctx.eval_cell(wb, coord, expr)
                };
                if ctx.deadline.clock_error().is_some() {
                    break;
                }
                ctx.note_lack(coord);
                let val = wb.round_result(coord, val);
                let used_unsupported = ctx.unsupported;
                let hit_limit = ctx.limit_hit;
                if let Some(cell) = wb
                    .sheets
                    .get_mut(coord.0)
                    .and_then(|sh| sh.get_cell_mut(coord.1, coord.2))
                {
                    let stays = Original::of(cell).stays(ctx.ran_out());
                    if hit_limit {
                        // Keep valid cached value when evaluation budget or range limit runs out,
                        // and record incompleteness even when IFERROR/ISERROR swallowed `#LIMIT!`.
                        ctx.limit_coords.insert(coord);
                        unsupported_coords.insert(coord);
                        if ctx.timed_out {
                            timed_out_coords.insert(coord);
                        }
                        if stays {
                            continue;
                        }
                    } else if used_unsupported && stays {
                        // The formula needs something this engine cannot compute: whatever the
                        // authoring application cached is the only trustworthy result.
                        unsupported_coords.insert(coord);
                        continue;
                    } else {
                        ctx.limit_coords.remove(&coord);
                        evaluated_coords.insert(coord);
                    }
                    ctx.mark_unknown(coord, used_unsupported);
                    let result = ctx.without_result(val);
                    // Nothing is known about it, as about one that kept an older value.
                    if used_unsupported && result == CellValue::Error(CellError::Unknown) {
                        unsupported_coords.insert(coord);
                    } else if !hit_limit {
                        unsupported_coords.remove(&coord);
                    }
                    if size.is_some() {
                        stable &= match (&cell.value, &result) {
                            (CellValue::Number(a), CellValue::Number(b)) => {
                                (a - b).abs() <= settings.delta
                            }
                            (a, b) => a == b,
                        };
                    }
                    cell.set_result(result);
                    let id = cell.style_id;
                    if let Some(format) =
                        crate::typing::sum_format(wb, coord, expr, ctx.limits.max_range_elements)
                    {
                        let style = crate::edit::with_format(wb, id, format);
                        if let Some(cell) = wb.sheets[coord.0].get_cell_mut(coord.1, coord.2) {
                            cell.style_id = style;
                        }
                    }
                }
            }
            if stable || ctx.timed_out || ctx.deadline.clock_error().is_some() {
                break;
            }
        }
        start = end;
        if ctx.deadline.clock_error().is_some() {
            break;
        }
    }

    if let Some(clock_err) = ctx.deadline.clock_error() {
        restore_pre_pass_snapshot(wb, pre_pass_snapshot, &initial_extents);
        return Err(clock_err.into());
    }

    let mut evaluated = evaluated_coords.len();
    // Evaluate CSE / dynamic array follower cells and converge array-to-array and
    // array-to-ordinary dependency chains in a bounded topological fixed-point loop.
    if !array_anchors.is_empty() {
        // From here on cells change after they were read.
        ctx.totals = None;
        if ctx.is_exhausted() {
            ctx.timed_out = true;
        } else {
            let topo_rank: HashMap<CellCoord, usize> = order
                .iter()
                .enumerate()
                .map(|(idx, &coord)| (coord, idx))
                .collect();
            array_anchors
                .sort_by_key(|&(coord, _, _)| topo_rank.get(&coord).copied().unwrap_or(usize::MAX));
            let anchor_coords: HashSet<CellCoord> =
                array_anchors.iter().map(|&(coord, _, _)| coord).collect();
            let mut parsed_anchors: Vec<(CellCoord, crate::model::MergedRange, Expr, bool)> =
                Vec::new();
            let mut too_large: HashMap<CellCoord, MergedRange> = HashMap::new();
            for (coord, range, _) in array_anchors {
                let rows = range
                    .end_row
                    .saturating_sub(range.start_row)
                    .saturating_add(1) as usize;
                let cols = range
                    .end_col
                    .saturating_sub(range.start_col)
                    .saturating_add(1) as usize;
                if rows.saturating_mul(cols) > 4096 {
                    // Skipping an oversized array leaves its cached followers stale.
                    unsupported_coords.insert(coord);
                    too_large.insert(coord, range);
                    continue;
                }
                if let Some(mut expr) = blocks.remove(&coord) {
                    settle_lines(wb, coord, &mut expr, Some(rows as u64 * cols as u64));
                    // `INDEX(B:B,A1)` is a block only for a zero.
                    let may_fill = !has_blocks(&expr) && may_fill_array(wb, coord, &expr);
                    parsed_anchors.push((coord, range, expr, may_fill));
                } else {
                    // Skipping an unparseable multi-cell array leaves its follower range
                    // unevaluated, so cached followers can become stale even when the anchor
                    // itself had no cached value.
                    unsupported_coords.insert(coord);
                }
            }

            // Without a result for the first cell there is none for the others, and what reads one of
            // them may have been worked out before that was known.
            for (&coord, &range) in &too_large {
                if ctx.limit_coords.contains(&coord) {
                    ctx.limit_areas.insert(coord, range);
                }
            }
            let mut has_new_areas = !ctx.limit_areas.is_empty();
            if !parsed_anchors.is_empty() || has_new_areas {
                for &((s, _, _), range, _, _) in &parsed_anchors {
                    for r in range.start_row..=range.end_row {
                        for c in range.start_col..=range.end_col {
                            let cell = wb.sheets.get(s).and_then(|sh| sh.get_cell(r, c));
                            spills.note_older((s, r, c), cell);
                            pre_pass_snapshot
                                .entry((s, r, c))
                                .or_insert_with(|| cell.cloned());
                        }
                    }
                }
                let original_extents: Vec<(u32, u32)> =
                    wb.sheets.iter().map(|s| (s.max_row, s.max_col)).collect();
                let mut materialized_followers: HashSet<CellCoord> = HashSet::new();
                let mut discarded_sheets: HashSet<usize> = HashSet::new();
                let more_passes = if has_new_areas {
                    too_large.len() + 1
                } else {
                    0
                };
                let max_passes = (parsed_anchors.len() + 1 + more_passes).min(33);
                let mut converged = false;

                for _pass in 0..max_passes {
                    if ctx.is_exhausted() {
                        ctx.timed_out = true;
                        break;
                    }
                    let mut any_array_changed = std::mem::take(&mut has_new_areas);
                    for &((s, ar_r, ar_c), range, ref base_expr, may_fill) in &parsed_anchors {
                        if ctx.is_exhausted() {
                            ctx.timed_out = true;
                            break;
                        }
                        // The older way to enter such a function: a range with its result.
                        ctx.begin();
                        let placed =
                            ctx.placed(wb, (s, ar_r, ar_c), spills, cells_of(wb, (s, ar_r, ar_c)));
                        let base_expr = placed.as_ref().unwrap_or(base_expr);
                        let has_grid = has_blocks(base_expr);
                        let is_sure = !ctx.unsupported && !ctx.limit_hit;
                        let mut whole = (has_grid || may_fill)
                            .then(|| ctx.grid(wb, (s, ar_r, ar_c), base_expr));
                        if !has_grid && is_sure && (ctx.unsupported || ctx.limit_hit) {
                            // Each cell can still have the one value that it has for a number.
                            whole = None;
                            ctx.begin();
                        }
                        let whole_missing = (ctx.unsupported, ctx.limit_hit);
                        let whole_lack = ctx.lacks.clone_now();
                        for r in range.start_row..=range.end_row {
                            for c in range.start_col..=range.end_col {
                                if ctx.is_exhausted() {
                                    ctx.timed_out = true;
                                    break;
                                }
                                let dr = r.saturating_sub(range.start_row);
                                let dc = c.saturating_sub(range.start_col);
                                let is_follower = !(r == ar_r && c == ar_c);
                                if is_follower {
                                    let already_has_formula = wb
                                        .sheets
                                        .get(s)
                                        .and_then(|sh| sh.get_cell(r, c))
                                        .is_some_and(|cell| cell.formula.is_some());
                                    if already_has_formula {
                                        continue;
                                    }
                                }
                                let elem_expr = match &whole {
                                    Some(grid) => {
                                        let place = (dr as usize, dc as usize);
                                        literal(&grid.given(place.0, place.1, (false, false)))
                                    }
                                    None => project_array_expr(base_expr, dr, dc),
                                };
                                let was_limited = ctx.limit_coords.contains(&(s, r, c));
                                ctx.begin();
                                let val = ctx.eval_cell(wb, (s, r, c), &elem_expr);
                                if whole.is_some() || placed.is_some() {
                                    ctx.unsupported |= whole_missing.0;
                                    ctx.limit_hit |= whole_missing.1;
                                    ctx.lacks.also(&whole_lack);
                                }
                                if ctx.deadline.clock_error().is_some() {
                                    break;
                                }
                                ctx.note_lack((s, r, c));
                                let hit_limit = ctx.limit_hit;
                                let val = ctx.without_result(val);
                                let original = original_values
                                    .get(&(s, r, c))
                                    .filter(|_| hit_limit || ctx.unsupported)
                                    .filter(|original| original.stays(ctx.ran_out()));
                                let is_unknown = ctx.unsupported && original.is_none();
                                // What read the cell before took its old value for one
                                // that is known.
                                any_array_changed |= ctx.mark_unknown((s, r, c), is_unknown);
                                if let Some(sh) = wb.sheets.get_mut(s) {
                                    if hit_limit && materialized_followers.remove(&(s, r, c)) {
                                        sh.cells.remove(&(r, c));
                                        spills.drops_cell();
                                        discarded_sheets.insert(s);
                                        ctx.limit_coords.insert((s, r, c));
                                        unsupported_coords.insert((s, r, c));
                                        any_array_changed = true;
                                    } else if let Some(existing) = sh.get_cell_mut(r, c) {
                                        if hit_limit {
                                            ctx.limit_coords.insert((s, r, c));
                                        } else {
                                            ctx.limit_coords.remove(&(s, r, c));
                                        }
                                        if hit_limit || ctx.unsupported {
                                            unsupported_coords.insert((s, r, c));
                                        } else {
                                            unsupported_coords.remove(&(s, r, c));
                                        }
                                        any_array_changed |= hit_limit != was_limited;
                                        if let Some(original) = original {
                                            any_array_changed |= original.put_back(existing);
                                        } else {
                                            any_array_changed |= existing.value != val;
                                            existing.set_result(val);
                                        }
                                    } else if hit_limit {
                                        ctx.limit_coords.insert((s, r, c));
                                        unsupported_coords.insert((s, r, c));
                                        if !was_limited {
                                            any_array_changed = true;
                                        }
                                    } else if spills.room() > 0 {
                                        ctx.limit_coords.remove(&(s, r, c));
                                        if ctx.unsupported {
                                            unsupported_coords.insert((s, r, c));
                                        } else {
                                            unsupported_coords.remove(&(s, r, c));
                                        }
                                        sh.set_cell(
                                            r,
                                            c,
                                            Cell {
                                                value: val,
                                                worked_out: WorkedOut(true, false),
                                                ..Default::default()
                                            },
                                        );
                                        materialized_followers.insert((s, r, c));
                                        spills.adds_cell();
                                        any_array_changed = true;
                                    } else {
                                        // Newer results took the room after the count at the
                                        // start. What reads this cell has no result then.
                                        ctx.limit_coords.insert((s, r, c));
                                        unsupported_coords.insert((s, r, c));
                                        any_array_changed |= !was_limited;
                                    }
                                }
                                if is_follower {
                                    evaluated += 1;
                                }
                            }
                        }
                    }

                    if ctx.is_exhausted() {
                        ctx.timed_out = true;
                        break;
                    }
                    if !any_array_changed {
                        converged = true;
                        break;
                    }

                    // Re-evaluate dependent ordinary formulas in topological order whenever any array cell changed.
                    let mut any_ordinary_changed = false;
                    for &coord in &order {
                        // One that is too large only has to be worked out again if another one
                        // that it reads can be without a result.
                        let area = too_large
                            .get(&coord)
                            .filter(|_| !ctx.limit_areas.is_empty());
                        if anchor_coords.contains(&coord) && area.is_none() {
                            continue;
                        }
                        if ctx.is_exhausted() {
                            ctx.timed_out = true;
                            break;
                        }
                        let Some(expr) = parsed.get(&coord) else {
                            continue;
                        };
                        let was_limited = ctx.limit_coords.contains(&coord);
                        ctx.begin();
                        let placed = ctx.placed(wb, coord, spills, cells_of(wb, coord));
                        let expr = placed.as_ref().unwrap_or(expr);
                        let val = if spills.holds(coord) {
                            let val = ctx.eval_spill(wb, coord, expr, spills);
                            any_ordinary_changed |= spills.touched;
                            val
                        } else {
                            ctx.eval_cell(wb, coord, expr)
                        };
                        if ctx.deadline.clock_error().is_some() {
                            break;
                        }
                        ctx.note_lack(coord);
                        let used_unsupported = ctx.unsupported;
                        let hit_limit = ctx.limit_hit;
                        if let Some(&area) = area {
                            let had_none = ctx.limit_areas.contains_key(&coord);
                            if hit_limit {
                                ctx.limit_areas.insert(coord, area);
                            } else {
                                ctx.limit_areas.remove(&coord);
                            }
                            has_new_areas |= had_none != hit_limit;
                            any_ordinary_changed |= had_none != hit_limit;
                        }
                        if let Some(cell) = wb
                            .sheets
                            .get_mut(coord.0)
                            .and_then(|sh| sh.get_cell_mut(coord.1, coord.2))
                        {
                            let original = original_values
                                .get(&coord)
                                .filter(|original| original.stays(ctx.ran_out()));
                            any_ordinary_changed |=
                                ctx.mark_unknown(coord, used_unsupported && original.is_none());
                            if hit_limit {
                                ctx.limit_coords.insert(coord);
                                unsupported_coords.insert(coord);
                                if !was_limited {
                                    any_ordinary_changed = true;
                                }
                                if let Some(original) = original {
                                    any_ordinary_changed |= original.put_back(cell);
                                    continue;
                                }
                            } else if used_unsupported {
                                if was_limited {
                                    ctx.limit_coords.remove(&coord);
                                    any_ordinary_changed = true;
                                }
                                unsupported_coords.insert(coord);
                                if let Some(original) = original {
                                    any_ordinary_changed |= original.put_back(cell);
                                    continue;
                                }
                            } else {
                                if was_limited {
                                    ctx.limit_coords.remove(&coord);
                                    any_ordinary_changed = true;
                                }
                                unsupported_coords.remove(&coord);
                            }
                            let val = ctx.without_result(val);
                            if cell.value != val {
                                any_ordinary_changed = true;
                            }
                            cell.set_result(val);
                        }
                        evaluated += 1;
                    }
                    if ctx.is_exhausted() {
                        ctx.timed_out = true;
                        break;
                    }
                    if parsed_anchors.len() <= 1 && !any_ordinary_changed {
                        converged = true;
                        break;
                    }
                }
                for s in discarded_sheets {
                    if let (Some(sh), Some(&(orig_r, orig_c))) =
                        (wb.sheets.get_mut(s), original_extents.get(s))
                    {
                        let mut max_r = orig_r;
                        let mut max_c = orig_c;
                        for &(ms, mr, mc) in &materialized_followers {
                            if ms == s {
                                max_r = max_r.max(mr);
                                max_c = max_c.max(mc);
                            }
                        }
                        sh.max_row = max_r;
                        sh.max_col = max_c;
                    }
                }
                if !converged {
                    ctx.timed_out = true;
                    unsettled.extend(&anchor_coords);
                }
                unsupported_coords.extend(too_large.keys());
            }
        }
    }

    if let Some(clock_err) = ctx.deadline.clock_error() {
        restore_pre_pass_snapshot(wb, pre_pass_snapshot, &initial_extents);
        return Err(clock_err.into());
    }

    if spills.moving.possible {
        let expected = spills.expected();
        let formulas = FormulaCells::new(wb.sheets.len(), &parsed).with_spilled(expected);
        ctx.find_late(&mut spills.moving, &formulas, &order);
    }

    unsettled.extend(&timed_out_coords);
    let pass = old_results::Pass {
        graph: &graph,
        order: &order,
        without: &unsupported_coords,
        late: &unsettled,
        told: unknown,
        areas: &areas,
    };
    let old_results = ctx.old_results(wb, &pass);
    *unknown = std::mem::take(&mut ctx.unknown_coords);
    unknown.append(&mut ctx.limit_coords);
    ctx.add_limit_areas(wb, unknown);
    wb.circular_path = path;
    let report = RecalcReport {
        evaluated_cells: evaluated,
        circular_cells: circular.len(),
        steps_used: ctx.steps,
        timed_out: ctx.timed_out,
        formulas_as_values: 0,
        rules_left: 0,
        entries_left: 0,
        rules_kept: false,
        unsupported_cells: unsupported_coords.len(),
        evaluated_coords,
        circular_coords: circular.into_iter().collect(),
        blocked_coords: BTreeSet::new(),
        unsupported_coords,
        timed_out_coords,
        old_results,
    };
    debug!(?report, "recalculated workbook");
    Ok(report)
}

/// The cells of an older array formula in this cell.
fn cells_of(wb: &Workbook, at: CellCoord) -> Option<u64> {
    let cell = wb.sheets.get(at.0)?.get_cell(at.1, at.2)?;
    array_cells(cell)
}

fn restore_pre_pass_snapshot(
    wb: &mut Workbook,
    snapshot: HashMap<CellCoord, Option<Cell>>,
    initial_extents: &[(u32, u32)],
) {
    for ((s, r, c), orig) in snapshot {
        if let Some(sh) = wb.sheets.get_mut(s) {
            match orig {
                Some(cell) => {
                    sh.cells.insert((r, c), cell);
                }
                None => {
                    sh.cells.remove(&(r, c));
                }
            }
        }
    }
    for (sh, &(max_r, max_c)) in wb.sheets.iter_mut().zip(initial_extents.iter()) {
        sh.max_row = max_r;
        sh.max_col = max_c;
    }
}

/// Evaluates a single ad-hoc formula string against a read-only [`Workbook`].
pub fn evaluate_formula_str(
    wb: &Workbook,
    sheet_idx: usize,
    row: u32,
    col: u32,
    formula: &str,
    limits: &EvalLimits,
) -> CellValue {
    evaluate_formula_str_at(wb, sheet_idx, row, col, formula, limits, local_now())
}

/// Evaluate with an explicit local timestamp. `None` yields `#N/A` for
/// TODAY, HIJRI.TODAY and NOW, as on wasm32 without an injected clock.
pub fn evaluate_formula_str_at(
    wb: &Workbook,
    sheet_idx: usize,
    row: u32,
    col: u32,
    formula: &str,
    limits: &EvalLimits,
    now: Option<NaiveDateTime>,
) -> CellValue {
    evaluate_with_steps(wb, (sheet_idx, row, col), formula, limits, now, None)
}

pub(super) fn evaluate_with_steps(
    wb: &Workbook,
    (sheet_idx, row, col): CellCoord,
    formula: &str,
    limits: &EvalLimits,
    now: Option<NaiveDateTime>,
    audit: Option<&mut Vec<String>>,
) -> CellValue {
    let mut expr = match wb.parse_formula(formula, limits.max_depth) {
        Ok(e) => e,
        Err(_) => return CellValue::Error(CellError::Value),
    };
    tables::resolve(wb, (sheet_idx, row, col), &mut expr);
    let at = (sheet_idx, row, col);
    let written = moving::moves(wb, at, &expr, true).then(|| expr.clone());
    settle_lines(wb, at, &mut expr, None);
    let Ok(mut deadline) = MonotonicDeadline::start(&SystemClock, limits.max_duration) else {
        return CellValue::Error(CellError::Limit);
    };
    let empty = HashSet::new();
    let mut ctx = EvalCtx {
        audit,
        limits,
        now,
        deadline: &mut deadline,
        steps: 0,
        skips: 0,
        work_carry: 0,
        depth: 0,
        lambda_calls: 0,
        lambda_depth: 0,
        timed_out: false,
        unsupported: false,
        filling: None,
        goal: Goal::Result,
        limit_hit: false,
        no_clock: false,
        limit_coords: BTreeSet::new(),
        limit_areas: BTreeMap::new(),
        unknown_coords: BTreeSet::new(),
        lacks: Default::default(),
        totals: Some(HashMap::new()),
        blocks: HashMap::new(),
        too_long: Vec::new(),
        fillers: HashMap::new(),
        ranks: Default::default(),
        patterns: Default::default(),
        circular: &empty,
        seed: random_seed(),
        draw: 0,
    };
    if let Some(written) = written {
        expr = ctx.place(wb, at, &written, true).0;
        settle_lines(wb, at, &mut expr, None);
    }
    ctx.eval_expr(wb, sheet_idx, row, col, &expr)
}

/// Evaluate a single ad-hoc formula string with an explicit optional [`CivilDate`]
/// and an injected monotonic [`CalcClock`].
#[allow(clippy::too_many_arguments)]
pub fn evaluate_formula_str_with_clock(
    wb: &Workbook,
    sheet_idx: usize,
    row: u32,
    col: u32,
    formula: &str,
    limits: &EvalLimits,
    date: Option<CivilDate>,
    clock: &dyn CalcClock,
) -> Result<CellValue> {
    let now = match date {
        Some(d) => Some(d.to_naive_datetime().ok_or(ClockError::InvalidDate)?),
        None => match clock.local_datetime() {
            Ok(dt) => Some(dt),
            Err(ClockError::Unavailable) => None,
            Err(err) => return Err(err.into()),
        },
    };
    let mut deadline = MonotonicDeadline::start(clock, limits.max_duration)?;
    let mut expr = match wb.parse_formula(formula, limits.max_depth) {
        Ok(e) => e,
        Err(_) => return Ok(CellValue::Error(CellError::Value)),
    };
    tables::resolve(wb, (sheet_idx, row, col), &mut expr);
    let at = (sheet_idx, row, col);
    let written = moving::moves(wb, at, &expr, true).then(|| expr.clone());
    settle_lines(wb, at, &mut expr, None);
    let empty = HashSet::new();
    let mut ctx = EvalCtx {
        audit: None,
        limits,
        now,
        deadline: &mut deadline,
        steps: 0,
        skips: 0,
        work_carry: 0,
        depth: 0,
        lambda_calls: 0,
        lambda_depth: 0,
        timed_out: false,
        unsupported: false,
        filling: None,
        goal: Goal::Result,
        limit_hit: false,
        no_clock: false,
        limit_coords: BTreeSet::new(),
        limit_areas: BTreeMap::new(),
        unknown_coords: BTreeSet::new(),
        lacks: Default::default(),
        totals: Some(HashMap::new()),
        blocks: HashMap::new(),
        too_long: Vec::new(),
        fillers: HashMap::new(),
        ranks: Default::default(),
        patterns: Default::default(),
        circular: &empty,
        seed: clock.random_seed().unwrap_or_else(random_seed),
        draw: 0,
    };
    if let Some(written) = written {
        expr = ctx.place(wb, at, &written, true).0;
        settle_lines(wb, at, &mut expr, None);
    }
    let value = ctx.eval_expr(wb, sheet_idx, row, col, &expr);
    if let Some(err) = ctx.deadline.clock_error() {
        return Err(err.into());
    }
    Ok(value)
}

/// What a cell had before anything was worked out.
#[derive(Clone)]
struct Original {
    value: CellValue,
    worked_out: WorkedOut,
}

impl Original {
    fn of(cell: &Cell) -> Self {
        Self {
            value: cell.value.clone(),
            worked_out: cell.worked_out,
        }
    }

    /// Whether the formula keeps this if it has no new result. What was worked out here
    /// belongs to other cells than there are now, unless only the time `ran_out`.
    fn stays(&self, ran_out: bool) -> bool {
        !self.value.is_empty() && (ran_out || !self.worked_out.0)
    }

    /// Put it back in the cell, and say whether there was something else.
    fn put_back(&self, cell: &mut Cell) -> bool {
        cell.worked_out.0 = self.worked_out.0;
        let changed = cell.value != self.value;
        if changed {
            cell.value = self.value.clone();
        }
        changed
    }
}

fn bounded_text(s: String) -> CellValue {
    if s.chars().count() > MAX_CELL_TEXT_CHARS {
        CellValue::Error(CellError::Value)
    } else {
        CellValue::Text(Arc::from(s))
    }
}

struct EvalCtx<'a, 'c> {
    audit: Option<&'a mut Vec<String>>,
    limits: &'a EvalLimits,
    now: Option<NaiveDateTime>,
    deadline: &'a mut MonotonicDeadline<'c>,
    steps: usize,
    /// Cells walked past without being evaluated (outside a range's columns).
    skips: usize,
    /// Inner-loop iterations (wildcard matching) not yet converted into steps.
    work_carry: u64,
    depth: usize,
    lambda_calls: usize,
    lambda_depth: usize,
    timed_out: bool,
    /// Set when the formula being evaluated used an unknown function or name.
    unsupported: bool,
    /// Set whenever a range-element, depth, work limit, or missing wall-clock
    /// timestamp fired during the current formula, even if a wrapper like
    /// `IFERROR` later swallowed the resulting error.
    limit_hit: bool,
    /// Coordinates whose current values came from an evaluator-generated limit
    /// or missing wall-clock error (as opposed to a user-entered error literal),
    /// so dependent formulas preserve their cached values instead of overwriting them.
    limit_coords: BTreeSet<CellCoord>,
    /// The same for all cells of older array formulas that are too large to be worked out, by the
    /// cell with the formula. Most of these cells may not even be there.
    limit_areas: BTreeMap<CellCoord, MergedRange>,
    /// Set when a formula needed the time of day and there is no clock.
    no_clock: bool,
    /// Cells whose own formula is not supported and that have no saved result. What another
    /// formula makes of them, such as `ISERROR`, is not known either.
    unknown_coords: BTreeSet<CellCoord>,
    lacks: old_results::Lacks,
    /// What the ranges that were read add up to. Every cell of a range is worked out
    /// before the first formula that reads it, so the next one can use the same totals.
    totals: Option<HashMap<RangeKey, RangeTotals>>,
    /// The cells that conditions are for, by sheet, first and last column. They are kept
    /// from one formula to the next as long as there are totals.
    blocks: HashMap<(usize, u32, u32), conditions::Blocks>,
    /// Ranges with more cells than conditions may read, so that they are only tried once.
    too_long: Vec<RangeKey>,
    /// By sheet, the cells whose formulas fill other cells or may do so.
    fillers: HashMap<usize, Arc<[(u32, u32)]>>,
    /// Kept as long as there are totals.
    ranks: statistics::Ranks,
    patterns: patterns::Patterns,
    circular: &'a HashSet<CellCoord>,
    /// See [`random_seed`].
    seed: u64,
    draw: u64,
    /// The cell of the formula that can fill others, while it is worked out.
    filling: Option<CellCoord>,
    /// Whether only the size of a part is asked for.
    goal: Goal,
}

/// What `SUM`, `AVERAGE`, `MIN`, `MAX`, `COUNT` and `COUNTA` need of a range.
#[derive(Clone, Copy, Default)]
struct RangeTotals {
    /// Whether there is a cell with no known result.
    unsure: bool,
    error: Option<CellError>,
    sum: f64,
    numbers: usize,
    filled: usize,
    min: Option<f64>,
    max: Option<f64>,
}

impl<'a, 'c> EvalCtx<'a, 'c> {
    fn check_deadline(&mut self) -> bool {
        self.deadline.check_expired().unwrap_or(true)
    }

    fn hit_limit(&mut self) -> CellError {
        self.limit_hit = true;
        CellError::Limit
    }

    /// Whether there was too little time for the formula, or no clock.
    fn ran_out(&self) -> bool {
        self.limit_hit && (self.timed_out || self.no_clock)
    }

    /// What a cell shows for a formula that has no saved result and cannot be worked out
    /// for sure. A number or an error would look right, and nothing would ever change it.
    fn without_result(&self, value: CellValue) -> CellValue {
        match value {
            // These say themselves that there is no result.
            CellValue::Error(CellError::Limit | CellError::Name | CellError::Circular) => value,
            CellValue::Error(CellError::Na) if self.no_clock => value,
            _ if self.limit_hit => CellValue::Error(CellError::Limit),
            _ if self.unsupported => CellValue::Error(CellError::Unknown),
            _ => value,
        }
    }

    /// Returns whether that is new.
    fn mark_unknown(&mut self, at: CellCoord, is_unknown: bool) -> bool {
        if is_unknown {
            self.unknown_coords.insert(at)
        } else {
            self.unknown_coords.remove(&at)
        }
    }

    /// Take note of a cell that a formula reads.
    fn reads(&mut self, at: CellCoord) {
        let (sheet, row, col) = at;
        self.limit_hit |=
            self.limit_coords.contains(&at) || self.is_in_limit_area((sheet, row, col, row, col));
        self.unsupported |= self.unknown_coords.contains(&at);
    }

    /// Take note of a range that a formula reads.
    fn reads_range(&mut self, (s, r1, c1, r2, c2): RangeKey) {
        self.limit_hit |= self.range_has(true, s, r1, c1, r2, c2);
        self.unsupported |= self.range_has(false, s, r1, c1, r2, c2);
    }

    /// Add the cells of [`Self::limit_areas`] that are there.
    fn add_limit_areas(&mut self, wb: &Workbook, to: &mut BTreeSet<CellCoord>) {
        for (&(s, _, _), area) in &std::mem::take(&mut self.limit_areas) {
            let Some(sheet) = wb.sheets.get(s) else {
                continue;
            };
            let first = (area.start_row, area.start_col);
            for (&(r, c), _) in sheet.cells.scan_range(first..=(area.end_row, area.end_col)) {
                if self.charge_work(1).is_some() {
                    return;
                }
                if (area.start_col..=area.end_col).contains(&c) {
                    to.insert((s, r, c));
                }
            }
        }
    }

    /// Whether a range has a cell of [`Self::limit_areas`].
    fn is_in_limit_area(&mut self, (s, r1, c1, r2, c2): RangeKey) -> bool {
        if self.limit_areas.is_empty() {
            return false;
        }
        if self.charge_work(self.limit_areas.len() as u64).is_some() {
            return true;
        }
        let mut areas = self.limit_areas.range((s, 0, 0)..=(s, u32::MAX, u32::MAX));
        areas.any(|(_, area)| {
            area.start_row <= r2 && area.end_row >= r1 && area.start_col <= c2 && area.end_col >= c1
        })
    }

    /// Returns `true` if any coordinate in `(s, r1..=r2, c1..=c2)` currently holds an
    /// evaluator-generated limit or missing-clock error, or if not `limited` a result that
    /// is not known — including unmaterialized array followers that are absent from
    /// `sheet.cells`. Uses the ordered index and charges scanned entries against the work
    /// budget so wide ranges stay bounded.
    fn range_has(&mut self, limited: bool, s: usize, r1: u32, c1: u32, r2: u32, c2: u32) -> bool {
        if limited && self.is_in_limit_area((s, r1, c1, r2, c2)) {
            return true;
        }
        let is_empty = match limited {
            true => self.limit_coords.is_empty(),
            false => self.unknown_coords.is_empty(),
        };
        if is_empty || r1 > r2 || c1 > c2 {
            return false;
        }
        let allowance = self.work_allowance();
        let mut scanned = 0u64;
        let mut hit = false;
        let mut exhausted = false;
        let coords = match limited {
            true => &self.limit_coords,
            false => &self.unknown_coords,
        };
        for &(_, _, lc) in coords.range((s, r1, c1)..=(s, r2, c2)) {
            scanned += 1;
            if lc >= c1 && lc <= c2 {
                hit = true;
                break;
            }
            if scanned > allowance {
                exhausted = true;
                break;
            }
        }
        if scanned > 0 && self.charge_work(scanned).is_some() {
            return true;
        }
        if exhausted {
            self.timed_out = true;
            let _ = self.hit_limit();
            return true;
        }
        hit
    }

    fn tick(&mut self) -> Option<CellError> {
        self.steps += 1;
        if self.steps > self.limits.max_steps {
            self.timed_out = true;
            return Some(self.hit_limit());
        }
        if self.steps.is_multiple_of(256) && self.check_deadline() {
            self.timed_out = true;
            return Some(self.hit_limit());
        }
        None
    }

    /// Cheap bookkeeping for a cell a range scan walks past without using it: on wasm32
    /// it also charges against the inner-loop work budget, and everywhere it checks the
    /// monotonic deadline regularly.
    fn tick_skip(&mut self) -> Option<CellError> {
        #[cfg(target_arch = "wasm32")]
        {
            if let Some(err) = self.charge_work(1) {
                return Some(err);
            }
        }
        self.skips = self.skips.wrapping_add(1);
        if self.skips.is_multiple_of(4096) && self.check_deadline() {
            self.timed_out = true;
            return Some(self.hit_limit());
        }
        None
    }

    /// Charges inner-loop work that happens inside one step, such as the iterations of a
    /// wildcard match: every [`WORK_PER_STEP`] iterations cost one step, so a pattern
    /// that makes each comparison expensive runs into the same step and time budget as
    /// everything else.
    fn charge_work(&mut self, work: u64) -> Option<CellError> {
        let total = self.work_carry.saturating_add(work);
        let whole = total / WORK_PER_STEP;
        self.work_carry = total % WORK_PER_STEP;
        if whole == 0 {
            return None;
        }
        self.steps = self
            .steps
            .saturating_add(usize::try_from(whole).unwrap_or(usize::MAX));
        if self.steps > self.limits.max_steps || self.check_deadline() {
            self.timed_out = true;
            return Some(self.hit_limit());
        }
        None
    }

    /// Inner-loop iterations the step budget still allows.
    fn work_allowance(&self) -> u64 {
        let steps_left = self.limits.max_steps.saturating_sub(self.steps) as u64;
        steps_left
            .saturating_add(1)
            .saturating_mul(WORK_PER_STEP)
            .saturating_sub(self.work_carry)
    }

    /// Tests one value against a criterion, charging the matching work to the budget.
    fn criteria_matches(
        &mut self,
        crit: &Criteria,
        val: &CellValue,
    ) -> std::result::Result<bool, CellError> {
        if let (CriteriaTarget::Text { numbers, .. }, CellValue::Number(n)) = (&crit.target, val) {
            // As a text it does not match the number, and that could be wrong.
            let is_order = !matches!(crit.op, CriteriaOp::Eq | CriteriaOp::Ne);
            let is_near = |other: &f64| is_order || numbers_equal(*n, *other);
            self.unsupported |= numbers.iter().any(is_near);
        }
        let mut work = 0u64;
        let hit = crit.matches(val, &mut work, self.work_allowance());
        if let Some(err) = self.charge_work(work) {
            return Err(err);
        }
        match hit {
            Some(hit) => Ok(hit),
            None => {
                self.timed_out = true;
                Err(self.hit_limit())
            }
        }
    }

    fn is_exhausted(&mut self) -> bool {
        self.timed_out || self.steps > self.limits.max_steps || self.check_deadline()
    }

    /// What a formula puts in its cell. A blank cell that is passed on becomes 0.
    fn eval_cell(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> CellValue {
        match self.eval_expr(wb, at.0, at.1, at.2, expr) {
            CellValue::Empty => CellValue::Number(0.),
            value => {
                self.unsupported |= unknown(&value);
                value
            }
        }
    }

    fn eval_expr(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        cur_row: u32,
        cur_col: u32,
        expr: &Expr,
    ) -> CellValue {
        if let Some(err) = self.tick() {
            return CellValue::Error(err);
        }
        self.depth += 1;
        if self.depth > self.limits.max_depth {
            self.depth -= 1;
            return CellValue::Error(self.hit_limit());
        }
        let val = self.eval_expr_inner(wb, sheet_idx, cur_row, cur_col, expr);
        if let Some(log) = self.audit.as_deref_mut() {
            super::audit::record(log, expr, &val);
        }
        self.depth -= 1;
        val
    }

    fn eval_expr_inner(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        cur_row: u32,
        cur_col: u32,
        expr: &Expr,
    ) -> CellValue {
        match expr {
            Expr::Number(n) => CellValue::Number(*n),
            Expr::Text(s) if s.chars().count() > MAX_CELL_TEXT_CHARS => {
                CellValue::Error(CellError::Value)
            }
            Expr::Text(s) => CellValue::Text(s.clone()),
            Expr::Bool(b) => CellValue::Bool(*b),
            Expr::Error(e) => CellValue::Error(*e),
            Expr::ExternalInert(raw) => {
                if let Some(values) = wb.link_values(raw, 1) {
                    return values[0].clone();
                }
                self.lacks_file();
                CellValue::Error(CellError::Ref)
            }
            Expr::Missing => CellValue::Empty,
            Expr::Array(grid) => grid.first(),
            Expr::Spilled(_) => self.grid(wb, (sheet_idx, cur_row, cur_col), expr).first(),
            Expr::StructuredRef(raw) => {
                self.unsupported = true;
                CellValue::Error(if raw == tables::NOT_KNOWN {
                    CellError::Unknown
                } else {
                    CellError::Name
                })
            }
            Expr::Name(name) => {
                let at = (sheet_idx, cur_row, cur_col);
                if let Some((scope, def)) = tables::definition(wb, at, name, self.limits.max_depth)
                {
                    self.eval_expr(wb, scope, cur_row, cur_col, &def)
                } else if wb.resolve_name(sheet_idx, name).is_some() {
                    self.unsupported = true;
                    CellValue::Error(CellError::Name)
                } else {
                    self.lacks_name(name);
                    CellValue::Error(CellError::Name)
                }
            }
            Expr::CellRef { sheet, row, col } => {
                let s_idx = match sheet {
                    Some(name) => match self.sheet_named(wb, name) {
                        Some(idx) => idx,
                        None => return CellValue::Error(CellError::Ref),
                    },
                    None => sheet_idx,
                };
                if self.circular.contains(&(s_idx, *row, *col)) {
                    return CellValue::Error(CellError::Circular);
                }
                self.reads((s_idx, *row, *col));
                wb.sheets
                    .get(s_idx)
                    .and_then(|s| s.get_cell(*row, *col))
                    .map(|c| c.value.clone())
                    .unwrap_or(CellValue::Empty)
            }
            // Only an array formula still has one here. This is for its first cell.
            Expr::RangeRef {
                sheet,
                start_row,
                start_col,
                ..
            } => {
                let first = Expr::CellRef {
                    sheet: sheet.clone(),
                    row: *start_row,
                    col: *start_col,
                };
                self.eval_expr(wb, sheet_idx, cur_row, cur_col, &first)
            }
            Expr::Unary { op, expr } => {
                let v = self.eval_expr(wb, sheet_idx, cur_row, cur_col, expr);
                self.changed(wb, *op, &v)
            }
            Expr::Binary { left, rest } => {
                let mut lv = self.eval_expr(wb, sheet_idx, cur_row, cur_col, left);
                // Avoid copying the entire accumulated string at each ampersand.
                if rest.iter().all(|(op, _)| *op == BinaryOp::Concat) && !rest.is_empty() {
                    if matches!(lv, CellValue::Error(_)) {
                        return lv;
                    }
                    if unknown(&lv) {
                        // A number that is not known has no text.
                        return self.one_of(wb, (sheet_idx, cur_row, cur_col), expr);
                    }
                    let mut text = lv.to_plain_string();
                    let mut len = text.chars().count();
                    for (_, right) in rest {
                        let value = self.eval_expr(wb, sheet_idx, cur_row, cur_col, right);
                        if matches!(value, CellValue::Error(_)) {
                            return value;
                        }
                        if unknown(&value) {
                            return self.one_of(wb, (sheet_idx, cur_row, cur_col), expr);
                        }
                        let next = value.to_plain_string();
                        len = len.saturating_add(next.chars().count());
                        if len > MAX_CELL_TEXT_CHARS {
                            return CellValue::Error(CellError::Value);
                        }
                        text.push_str(&next);
                    }
                    return CellValue::Text(text.into());
                }
                for (op, right) in rest {
                    if let CellValue::Error(e) = lv {
                        return CellValue::Error(e);
                    }
                    let rv = self.eval_expr(wb, sheet_idx, cur_row, cur_col, right);
                    if let CellValue::Error(e) = rv {
                        return CellValue::Error(e);
                    }
                    lv = if unknown(&lv) || unknown(&rv) {
                        self.combined(wb, *op, &lv, &rv)
                    } else {
                        self.eval_binary(wb, *op, lv, rv)
                    };
                }
                lv
            }
            // No name is looked up for this. It says itself that there is no result.
            Expr::Call { name, .. } if name == TOO_MUCH => CellValue::Error(self.hit_limit()),
            Expr::Call { name, .. }
                if has_blocks(expr)
                    || arrays::named_lambda(wb, (sheet_idx, cur_row, cur_col), name).is_some() =>
            {
                self.one_of(wb, (sheet_idx, cur_row, cur_col), expr)
            }
            Expr::Call { name, args } => {
                self.unsupported |= !known_gaps(name, args);
                self.eval_function(wb, sheet_idx, cur_row, cur_col, name, args)
            }
        }
    }

    fn collect_arg_values(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        cur_row: u32,
        cur_col: u32,
        expr: &Expr,
        include_empty: bool,
    ) -> Vec<CellValue> {
        self.collect_arg_values_ex(wb, sheet_idx, cur_row, cur_col, expr, include_empty)
            .0
    }

    /// Collects an argument's values and reports whether they were reached through a
    /// reference (a cell, a range, or a defined name that is one). Aggregates treat the
    /// two differently: `SUM("5", TRUE)` is 6, but text and booleans found in referenced
    /// cells are ignored.
    fn collect_arg_values_ex(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        cur_row: u32,
        cur_col: u32,
        expr: &Expr,
        include_empty: bool,
    ) -> (Vec<CellValue>, bool) {
        if has_blocks(expr) {
            let mut cells = self.grid(wb, (sheet_idx, cur_row, cur_col), expr).cells;
            if !include_empty {
                cells.retain(|value| !value.is_empty());
            }
            return (cells, true);
        }
        match expr {
            Expr::ExternalInert(raw) => {
                if let Some(mut values) = wb.link_values(raw, self.limits.max_range_elements) {
                    if !include_empty {
                        values.retain(|v| !v.is_empty());
                    }
                    return (values, true);
                }
                self.lacks_file();
                (vec![CellValue::Error(CellError::Ref)], true)
            }
            Expr::RangeRef { .. } => (
                self.collect_range_values(wb, sheet_idx, expr, include_empty),
                true,
            ),
            Expr::CellRef { .. } => (
                vec![self.eval_expr(wb, sheet_idx, cur_row, cur_col, expr)],
                true,
            ),
            Expr::Name(name) => {
                let at = (sheet_idx, cur_row, cur_col);
                match tables::definition(wb, at, name, self.limits.max_depth) {
                    Some((scope, sub @ Expr::RangeRef { .. })) => (
                        self.collect_range_values(wb, scope, &sub, include_empty),
                        true,
                    ),
                    Some((scope, sub @ Expr::CellRef { .. })) => (
                        vec![self.eval_expr(wb, scope, cur_row, cur_col, &sub)],
                        true,
                    ),
                    _ => (
                        vec![self.eval_expr(wb, sheet_idx, cur_row, cur_col, expr)],
                        false,
                    ),
                }
            }
            _ => (
                vec![self.eval_expr(wb, sheet_idx, cur_row, cur_col, expr)],
                false,
            ),
        }
    }

    /// Gathers the numbers an aggregate (`SUM`, `AVERAGE`, `MIN`, ...) works on.
    ///
    /// Values reached through a reference count only when they are numbers. Values written
    /// directly in the formula are coerced: `TRUE` is 1, `"5"` is 5, and text that is not
    /// a number is `#VALUE!`. Errors always propagate.
    fn numeric_args(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        cur_row: u32,
        cur_col: u32,
        args: &[Expr],
    ) -> std::result::Result<Vec<f64>, CellError> {
        let mut out = Vec::new();
        for arg in args {
            let (vals, by_ref) =
                self.collect_arg_values_ex(wb, sheet_idx, cur_row, cur_col, arg, false);
            for v in &vals {
                match v {
                    CellValue::Error(e) => return Err(*e),
                    CellValue::Number(n) => {
                        // The least of some numbers would pass over it.
                        self.unsupported |= unknown(v);
                        out.push(*n);
                    }
                    CellValue::Bool(b) if !by_ref => out.push(if *b { 1.0 } else { 0.0 }),
                    CellValue::Text(_) | CellValue::RichText(_) if !by_ref => {
                        match self.coerce_number(wb, v) {
                            Ok(n) => out.push(n),
                            Err(_) => return Err(CellError::Value),
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(out)
    }

    fn collect_range_values(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        expr: &Expr,
        include_empty: bool,
    ) -> Vec<CellValue> {
        let Expr::RangeRef {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
        } = expr
        else {
            return Vec::new();
        };
        let s_idx = match sheet {
            Some(name) => match self.sheet_named(wb, name) {
                Some(idx) => idx,
                None => return vec![CellValue::Error(CellError::Ref)],
            },
            None => sheet_idx,
        };
        let Some(sh) = wb.sheets.get(s_idx) else {
            return vec![CellValue::Error(CellError::Ref)];
        };

        let mut out = Vec::new();
        self.reads_range((s_idx, *start_row, *start_col, *end_row, *end_col));
        if !include_empty {
            for (&(r, c), cell) in sh.cells.scan_range((*start_row, 0)..=(*end_row, u32::MAX)) {
                if c < *start_col || c > *end_col {
                    if let Some(err) = self.tick_skip() {
                        return vec![CellValue::Error(err)];
                    }
                    continue;
                }
                if let Some(err) = self.tick() {
                    return vec![CellValue::Error(err)];
                }
                if out.len() >= self.limits.max_range_elements {
                    return vec![CellValue::Error(self.hit_limit())];
                }
                if self.circular.contains(&(s_idx, r, c)) {
                    out.push(CellValue::Error(CellError::Circular));
                } else {
                    self.reads((s_idx, r, c));
                    out.push(cell.value.clone());
                }
            }
        } else {
            let range = (s_idx, *start_row, *start_col, *end_row, *end_col);
            let (end_row, end_col) = &self.used_range_end(wb, range);
            let rows = (end_row.saturating_sub(*start_row)).saturating_add(1) as usize;
            let cols = (end_col.saturating_sub(*start_col)).saturating_add(1) as usize;
            if rows.saturating_mul(cols) > self.limits.max_range_elements {
                return vec![CellValue::Error(self.hit_limit())];
            }
            for r in *start_row..=*end_row {
                for c in *start_col..=*end_col {
                    if let Some(err) = self.tick() {
                        return vec![CellValue::Error(err)];
                    }
                    self.reads((s_idx, r, c));
                    let val = sh
                        .get_cell(r, c)
                        .map(|cell| cell.value.clone())
                        .unwrap_or(CellValue::Empty);
                    out.push(val);
                }
            }
        }
        out
    }

    /// The totals of a function with one range for its argument, or with the same cells of
    /// several sheets.
    fn range_totals(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Option<RangeTotals> {
        match args {
            [arg @ Expr::RangeRef { .. }] => self.totals_of(wb, at, arg),
            [Expr::Name(name)] => match tables::definition(wb, at, name, self.limits.max_depth)? {
                (scope, range @ Expr::RangeRef { .. }) => {
                    self.totals_of(wb, (scope, at.1, at.2), &range)
                }
                _ => None,
            },
            _ if is_one_block(args) => {
                let mut all = self.totals_of(wb, at, &args[0])?;
                for arg in &args[1..] {
                    let one = self.totals_of(wb, at, arg)?;
                    all.unsure |= one.unsure;
                    all.error = all.error.or(one.error);
                    all.sum += one.sum;
                    all.numbers += one.numbers;
                    all.filled += one.filled;
                    all.min = all.min.into_iter().chain(one.min).reduce(f64::min);
                    all.max = all.max.into_iter().chain(one.max).reduce(f64::max);
                }
                Some(all)
            }
            _ => None,
        }
    }

    fn totals_of(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Option<RangeTotals> {
        let key = self.resolve_range_bounds(wb, at, arg)?;
        // While arrays are worked out nothing is known for long, so each formula looks again.
        if let Some(totals) = self.totals.as_ref().and_then(|known| known.get(&key)) {
            let totals = *totals;
            self.unsupported |= totals.unsure;
            return Some(totals);
        }
        let before = std::mem::take(&mut self.unsupported);
        let mut totals = self
            .scan_totals(wb, key)
            .unwrap_or_else(|error| RangeTotals {
                error: Some(error),
                ..RangeTotals::default()
            });
        totals.unsure = self.unsupported;
        self.unsupported |= before;
        // A limit has to be met again by each formula that reads the range.
        if !self.limit_hit {
            if let Some(known) = &mut self.totals {
                known.insert(key, totals);
            }
        }
        Some(totals)
    }

    /// Go through the cells of a range. Only one of them is looked at at a time, so this takes
    /// no more memory for a million cells than for ten.
    fn scan_totals(
        &mut self,
        wb: &Workbook,
        key: RangeKey,
    ) -> std::result::Result<RangeTotals, CellError> {
        let (s, r1, c1, r2, c2) = key;
        let sheet = wb.sheets.get(s).ok_or(CellError::Ref)?;
        let most = self.limits.max_aggregate_elements;
        let most = most.unwrap_or(self.limits.max_range_elements);
        let mut totals = RangeTotals::default();
        let mut seen = 0;
        self.reads_range(key);
        for (&(row, col), cell) in sheet.cells.scan_range((r1, 0)..=(r2, u32::MAX)) {
            if col < c1 || col > c2 {
                if let Some(error) = self.tick_skip() {
                    return Err(error);
                }
                continue;
            }
            if let Some(error) = self.tick() {
                return Err(error);
            }
            if seen >= most {
                tracing::debug!(cells = seen, most, "a range is too long for a total");
                return Err(self.hit_limit());
            }
            seen += 1;
            if self.circular.contains(&(s, row, col)) {
                totals.filled += 1;
                totals.error = totals.error.or(Some(CellError::Circular));
                continue;
            }
            self.reads((s, row, col));
            match &cell.value {
                CellValue::Number(number) => {
                    totals.sum += number;
                    totals.numbers += 1;
                    totals.min = Some(totals.min.map_or(*number, |min| min.min(*number)));
                    totals.max = Some(totals.max.map_or(*number, |max| max.max(*number)));
                }
                CellValue::Error(error) => totals.error = totals.error.or(Some(*error)),
                _ => {}
            }
            totals.filled += usize::from(!cell.value.is_empty());
        }
        if seen > self.limits.max_range_elements {
            tracing::debug!(cells = seen, most, "went through a long range for a total");
        }
        Ok(totals)
    }

    /// The sheet with this name. No sheet can have some names: they mean several sheets, as
    /// `'Jan 1:Mar 3'!B2` does, or a file. What is there is not known, so it is no `#REF!`.
    fn sheet_named(&mut self, wb: &Workbook, name: &str) -> Option<usize> {
        let index = wb.sheet_index_by_name(name);
        self.unsupported |= index.is_none() && name.contains([':', '\\', '/', '?', '*', '[', ']']);
        index
    }

    /// The cells that are meant. Nobody knows how many `A1#` are if A1 is not known, so
    /// that counts as reading A1.
    fn resolve_range_bounds(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &Expr,
    ) -> Option<(usize, u32, u32, u32, u32)> {
        match expr {
            Expr::RangeRef {
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
            } => {
                let s = match sheet {
                    Some(name) => self.sheet_named(wb, name)?,
                    None => at.0,
                };
                Some((s, *start_row, *start_col, *end_row, *end_col))
            }
            Expr::CellRef { sheet, row, col } => {
                let s = match sheet {
                    Some(name) => self.sheet_named(wb, name)?,
                    None => at.0,
                };
                Some((s, *row, *col, *row, *col))
            }
            Expr::Spilled(cell) => {
                let (s, row, col, _, _) = self.resolve_range_bounds(wb, at, cell)?;
                self.reads((s, row, col));
                let cell = wb.sheets.get(s)?.get_cell(row, col)?;
                cell.spill.as_ref()?;
                let (end_row, end_col) = cell
                    .array_range
                    .map_or((row, col), |range| (range.end_row, range.end_col));
                Some((s, row, col, end_row, end_col))
            }
            Expr::Name(name) => {
                let (scope, def) = tables::definition(wb, at, name, self.limits.max_depth)?;
                match def {
                    def @ (Expr::RangeRef { .. }
                    | Expr::CellRef { .. }
                    | Expr::Spilled(_)
                    | Expr::StructuredRef(_)
                    | Expr::ExternalInert(_)) => {
                        self.resolve_range_bounds(wb, (scope, at.1, at.2), &def)
                    }
                    _ => None,
                }
            }
            Expr::ExternalInert(_) => {
                self.lacks_file();
                None
            }
            // Where a name is that cannot be worked out here.
            Expr::StructuredRef(raw) => {
                self.unsupported |= raw == tables::NOT_KNOWN;
                None
            }
            _ => None,
        }
    }

    fn eval_function(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        cur_row: u32,
        cur_col: u32,
        name: &str,
        args: &[Expr],
    ) -> CellValue {
        match self.function_value(wb, sheet_idx, cur_row, cur_col, name, args) {
            // Too large for a number. No file can hold it. What is not a number at all
            // stands for a value that is not known, and keeps the saved result.
            CellValue::Number(n) if n.is_infinite() => CellValue::Error(CellError::Num),
            value => value,
        }
    }

    fn function_value(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        cur_row: u32,
        cur_col: u32,
        name: &str,
        args: &[Expr],
    ) -> CellValue {
        let at = (sheet_idx, cur_row, cur_col);
        if matches!(name, "SUM" | "AVERAGE" | "MIN" | "MAX" | "COUNT" | "COUNTA") {
            if let Some(totals) = self.range_totals(wb, at, args) {
                let number = match (name, totals.error) {
                    // Only a part of the range was counted.
                    (_, Some(error @ CellError::Limit)) if self.limit_hit => {
                        return CellValue::Error(error);
                    }
                    ("COUNT", _) => totals.numbers as f64,
                    ("COUNTA", _) => totals.filled as f64,
                    (_, Some(error)) => return CellValue::Error(error),
                    ("SUM", _) => totals.sum,
                    ("MIN", _) => totals.min.unwrap_or(0.),
                    ("MAX", _) => totals.max.unwrap_or(0.),
                    _ if totals.numbers == 0 => return CellValue::Error(CellError::Div0),
                    _ => totals.sum / totals.numbers as f64,
                };
                return CellValue::Number(number);
            }
        }
        // From here on, each function has one name.
        let Some(name) = crate::formula::functions::built_in(name) else {
            self.lacks_function(name);
            return CellValue::Error(CellError::Name);
        };
        match name {
            "SUBTOTAL" | "AGGREGATE" => self
                .subtotal(wb, at, name == "AGGREGATE", args)
                .unwrap_or_else(CellValue::Error),
            // === Aggregation ===
            "SUM" => match self.numeric_args(wb, sheet_idx, cur_row, cur_col, args) {
                Ok(nums) => CellValue::Number(nums.iter().sum()),
                Err(e) => CellValue::Error(e),
            },
            "AVERAGE" => match self.numeric_args(wb, sheet_idx, cur_row, cur_col, args) {
                Ok(nums) if nums.is_empty() => CellValue::Error(CellError::Div0),
                Ok(nums) => CellValue::Number(nums.iter().sum::<f64>() / nums.len() as f64),
                Err(e) => CellValue::Error(e),
            },
            "MIN" => match self.numeric_args(wb, sheet_idx, cur_row, cur_col, args) {
                Ok(nums) => CellValue::Number(nums.iter().copied().reduce(f64::min).unwrap_or(0.0)),
                Err(e) => CellValue::Error(e),
            },
            "MAX" => match self.numeric_args(wb, sheet_idx, cur_row, cur_col, args) {
                Ok(nums) => CellValue::Number(nums.iter().copied().reduce(f64::max).unwrap_or(0.0)),
                Err(e) => CellValue::Error(e),
            },
            "MEDIAN" => {
                let mut nums = match self.numeric_args(wb, sheet_idx, cur_row, cur_col, args) {
                    Ok(nums) => nums,
                    Err(e) => return CellValue::Error(e),
                };
                if nums.is_empty() {
                    return CellValue::Error(CellError::Num);
                }
                nums.sort_by(|a, b| a.total_cmp(b));
                let mid = nums.len() / 2;
                let res = if nums.len() % 2 == 1 {
                    nums[mid]
                } else {
                    (nums[mid - 1] + nums[mid]) / 2.0
                };
                CellValue::Number(res)
            }
            "COUNT" => {
                let mut count = 0usize;
                for arg in args {
                    let (values, from_block) =
                        self.collect_arg_values_ex(wb, sheet_idx, cur_row, cur_col, arg, false);
                    for v in values {
                        if self.limit_hit && v == CellValue::Error(CellError::Limit) {
                            return v;
                        }
                        if is_open_truth(&v) {
                            // In a block it is no number. Excel counts one that is there alone.
                            self.unsupported |= !from_block;
                        } else if matches!(v, CellValue::Number(_)) && !is_error(&v) {
                            // Nobody knows whether this one is a number.
                            self.unsupported |= can_be_error(&v);
                            count += 1;
                        }
                    }
                }
                CellValue::Number(count as f64)
            }
            "COUNTA" => {
                let mut count = 0usize;
                for arg in args {
                    for v in self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, arg, false) {
                        if self.limit_hit && v == CellValue::Error(CellError::Limit) {
                            return v;
                        }
                        if !v.is_empty() {
                            self.unsupported |= can_be_blank(&v);
                            count += 1;
                        }
                    }
                }
                CellValue::Number(count as f64)
            }
            "COUNTBLANK" => {
                if args.len() != 1 {
                    return CellValue::Error(CellError::Value);
                }
                let Some((s, r1, c1, r2, c2)) = self.range_arg(wb, at, &args[0]) else {
                    return CellValue::Error(CellError::Value);
                };
                let total = (r2.saturating_sub(r1).saturating_add(1)) as u64
                    * (c2.saturating_sub(c1).saturating_add(1)) as u64;
                let mut non_empty = 0u64;
                let mut scanned = 0usize;
                self.reads_range((s, r1, c1, r2, c2));
                if let Some(sh) = wb.sheets.get(s) {
                    for (&(r, c), cell) in sh.cells.scan_range((r1, 0)..=(r2, u32::MAX)) {
                        if c < c1 || c > c2 {
                            if let Some(err) = self.tick_skip() {
                                return CellValue::Error(err);
                            }
                            continue;
                        }
                        // Every inspected cell counts against the step and time budget
                        // and against the per-range element cap, like any other range.
                        if let Some(err) = self.tick() {
                            return CellValue::Error(err);
                        }
                        scanned += 1;
                        if scanned > self.limits.max_range_elements {
                            return CellValue::Error(self.hit_limit());
                        }
                        self.reads((s, r, c));
                        // A formula that gives "" is blank here.
                        let blank = match &cell.value {
                            CellValue::Text(text) => text.is_empty(),
                            value => value.is_empty(),
                        };
                        if !blank {
                            non_empty += 1;
                        }
                    }
                }
                CellValue::Number((total.saturating_sub(non_empty)) as f64)
            }
            "PRODUCT" => match self.numeric_args(wb, sheet_idx, cur_row, cur_col, args) {
                Ok(nums) if nums.is_empty() => CellValue::Number(0.0),
                Ok(nums) => CellValue::Number(nums.iter().product()),
                Err(e) => CellValue::Error(e),
            },
            "COUNTIF" => {
                if args.len() != 2 {
                    return CellValue::Error(CellError::Value);
                }
                let criteria = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[1]);
                let crit = match Criteria::parse(&criteria) {
                    Ok(crit) => crit,
                    Err(e) => return CellValue::Error(e),
                };
                // Cells that hold nothing can satisfy a criterion too (`""`, `"<>x"`).
                let empty_matches = match self.criteria_matches(&crit, &CellValue::Empty) {
                    Ok(hit) => hit,
                    Err(e) => return CellValue::Error(e),
                };
                if let Some((s, r1, c1, r2, c2)) = self.range_arg(wb, at, &args[0]) {
                    if self.totals.is_some()
                        && !empty_matches
                        && matches!(crit.target, CriteriaTarget::Number(_))
                        && !matches!(crit.op, CriteriaOp::Eq | CriteriaOp::Ne)
                    {
                        return self
                            .ordered_count(wb, (s, r1, c1, r2, c2), crit)
                            .map_or_else(CellValue::Error, CellValue::Number);
                    }
                    // Only the cells that exist are visited: the ones that do not are
                    // counted as area minus stored cells, like COUNTBLANK, so a criterion
                    // that matches blanks works on a whole column without walking it.
                    let area = (r2.saturating_sub(r1).saturating_add(1)) as u64
                        * (c2.saturating_sub(c1).saturating_add(1)) as u64;
                    let mut stored = 0u64;
                    let mut hits = 0u64;
                    let circular_value = CellValue::Error(CellError::Circular);
                    self.reads_range((s, r1, c1, r2, c2));
                    if let Some(sh) = wb.sheets.get(s) {
                        for (&(r, c), cell) in sh.cells.scan_range((r1, 0)..=(r2, u32::MAX)) {
                            if c < c1 || c > c2 {
                                if let Some(err) = self.tick_skip() {
                                    return CellValue::Error(err);
                                }
                                continue;
                            }
                            if let Some(err) = self.tick() {
                                return CellValue::Error(err);
                            }
                            stored += 1;
                            if stored > self.limits.max_range_elements as u64 {
                                return CellValue::Error(self.hit_limit());
                            }
                            self.reads((s, r, c));
                            let value = if self.circular.contains(&(s, r, c)) {
                                &circular_value
                            } else {
                                &cell.value
                            };
                            match self.criteria_matches(&crit, value) {
                                Ok(true) => hits += 1,
                                Ok(false) => {}
                                Err(e) => return CellValue::Error(e),
                            }
                        }
                    }
                    if empty_matches {
                        hits = hits.saturating_add(area.saturating_sub(stored));
                    }
                    return CellValue::Number(hits as f64);
                }
                let vals = self.collect_arg_values(
                    wb,
                    sheet_idx,
                    cur_row,
                    cur_col,
                    &args[0],
                    empty_matches,
                );
                if let [CellValue::Error(CellError::Limit)] = vals.as_slice() {
                    return CellValue::Error(CellError::Limit);
                }
                let mut count = 0u64;
                for v in &vals {
                    if let Some(err) = self.tick() {
                        return CellValue::Error(err);
                    }
                    match self.criteria_matches(&crit, v) {
                        Ok(true) => count += 1,
                        Ok(false) => {}
                        Err(e) => return CellValue::Error(e),
                    }
                }
                CellValue::Number(count as f64)
            }
            "SUMIF" | "AVERAGEIF" => {
                if args.len() < 2 || args.len() > 3 {
                    return CellValue::Error(CellError::Value);
                }
                let criteria = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[1]);
                let crit = match Criteria::parse(&criteria) {
                    Ok(crit) => crit,
                    Err(e) => return CellValue::Error(e),
                };
                let Some((cs, cr1, cc1, cr2, cc2)) = self.range_arg(wb, at, &args[0]) else {
                    return CellValue::Error(CellError::Value);
                };
                let (ss, sr1, sc1) = if args.len() == 3 {
                    match self.range_arg(wb, at, &args[2]) {
                        Some((s, r1, c1, _, _)) => (s, r1, c1),
                        None => return CellValue::Error(CellError::Value),
                    }
                } else {
                    (cs, cr1, cc1)
                };
                // Criteria cells that hold nothing can satisfy the criterion too (`""`,
                // `"<>x"`), exactly as in COUNTIF.
                let empty_matches = match self.criteria_matches(&crit, &CellValue::Empty) {
                    Ok(hit) => hit,
                    Err(e) => return CellValue::Error(e),
                };
                let mut sum = 0.0;
                let mut count = 0usize;
                let mut scanned = 0usize;
                let sum_r2 = sr1.saturating_add(cr2.saturating_sub(cr1));
                let sum_c2 = sc1.saturating_add(cc2.saturating_sub(cc1));
                self.reads_range((cs, cr1, cc1, cr2, cc2));
                if let (Some(c_sheet), Some(s_sheet)) = (wb.sheets.get(cs), wb.sheets.get(ss)) {
                    let mut sum_limits: Vec<(u32, u32)> = Vec::new();
                    let has_none = self.limit_coords.is_empty() && self.unknown_coords.is_empty();
                    if !has_none && sr1 <= sum_r2 && sc1 <= sum_c2 {
                        let allowance = self.work_allowance();
                        let mut limit_scanned = 0u64;
                        let mut limit_exhausted = false;
                        let cells = (ss, sr1, sc1)..=(ss, sum_r2, sum_c2);
                        let limited = self.limit_coords.range(cells.clone());
                        for &(_, lr, lc) in limited.chain(self.unknown_coords.range(cells)) {
                            limit_scanned += 1;
                            if lc >= sc1 && lc <= sum_c2 {
                                sum_limits.push((lr, lc));
                            }
                            if limit_scanned > allowance {
                                limit_exhausted = true;
                                break;
                            }
                        }
                        if let Some(e) = self.charge_work(limit_scanned) {
                            return CellValue::Error(e);
                        }
                        if limit_exhausted {
                            self.timed_out = true;
                            return CellValue::Error(self.hit_limit());
                        }
                    }
                    let empty_val = CellValue::Empty;
                    for (lr, lc) in sum_limits {
                        if let Some(e) = self.charge_work(1) {
                            return CellValue::Error(e);
                        }
                        let crit_r = cr1.saturating_add(lr - sr1);
                        let crit_c = cc1.saturating_add(lc - sc1);
                        let crit_value = c_sheet
                            .get_cell(crit_r, crit_c)
                            .map(|x| &x.value)
                            .unwrap_or(&empty_val);
                        match self.criteria_matches(&crit, crit_value) {
                            Ok(true) => self.reads((ss, lr, lc)),
                            Ok(false) => {}
                            Err(e) => return CellValue::Error(e),
                        }
                    }
                    if empty_matches {
                        // Cells that are not there can have a result that nobody knows.
                        self.limit_hit |= self.is_in_limit_area((ss, sr1, sc1, sum_r2, sum_c2));
                        // The criteria cells that match are then mostly cells that do
                        // not exist, so the walk is over the stored cells of the sum
                        // range instead: only a number stored there can add to the
                        // result, whatever the size of the criteria range.
                        let empty = CellValue::Empty;
                        let sr2 = sr1.saturating_add(cr2.saturating_sub(cr1));
                        let sc2 = sc1.saturating_add(cc2.saturating_sub(cc1));
                        for (&(r, c), cell) in s_sheet.cells.scan_range((sr1, 0)..=(sr2, u32::MAX))
                        {
                            if c < sc1 || c > sc2 {
                                if let Some(err) = self.tick_skip() {
                                    return CellValue::Error(err);
                                }
                                continue;
                            }
                            if let Some(err) = self.tick() {
                                return CellValue::Error(err);
                            }
                            scanned += 1;
                            if scanned > self.limits.max_range_elements {
                                return CellValue::Error(self.hit_limit());
                            }
                            if !matches!(cell.value, CellValue::Number(_) | CellValue::Error(_)) {
                                continue;
                            }
                            let crit_r = cr1.saturating_add(r - sr1);
                            let crit_c = cc1.saturating_add(c - sc1);
                            let crit_value = c_sheet
                                .get_cell(crit_r, crit_c)
                                .map(|x| &x.value)
                                .unwrap_or(&empty);
                            match self.criteria_matches(&crit, crit_value) {
                                Ok(true) => match cell.value {
                                    CellValue::Error(e) => return CellValue::Error(e),
                                    CellValue::Number(n) => {
                                        sum += n;
                                        count += 1;
                                    }
                                    _ => {}
                                },
                                Ok(false) => {}
                                Err(e) => return CellValue::Error(e),
                            }
                        }
                    } else {
                        for (&(r, c), cell) in c_sheet.cells.scan_range((cr1, 0)..=(cr2, u32::MAX))
                        {
                            if c < cc1 || c > cc2 {
                                if let Some(err) = self.tick_skip() {
                                    return CellValue::Error(err);
                                }
                                continue;
                            }
                            if let Some(err) = self.tick() {
                                return CellValue::Error(err);
                            }
                            scanned += 1;
                            if scanned > self.limits.max_range_elements {
                                return CellValue::Error(self.hit_limit());
                            }
                            self.reads((cs, r, c));
                            let hit = match self.criteria_matches(&crit, &cell.value) {
                                Ok(hit) => hit,
                                Err(e) => return CellValue::Error(e),
                            };
                            if hit {
                                let target_r = sr1.saturating_add(r.saturating_sub(cr1));
                                let target_c = sc1.saturating_add(c.saturating_sub(cc1));
                                self.reads((ss, target_r, target_c));
                                match s_sheet.get_cell(target_r, target_c).map(|x| &x.value) {
                                    Some(CellValue::Error(e)) => return CellValue::Error(*e),
                                    Some(CellValue::Number(n)) => {
                                        sum += n;
                                        count += 1;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                if name == "AVERAGEIF" {
                    if count == 0 {
                        CellValue::Error(CellError::Div0)
                    } else {
                        CellValue::Number(sum / count as f64)
                    }
                } else {
                    CellValue::Number(sum)
                }
            }
            name if database::handles(name) => self
                .database(wb, (sheet_idx, cur_row, cur_col), name, args)
                .unwrap_or_else(CellValue::Error),
            "SUMIFS" | "COUNTIFS" | "AVERAGEIFS" | "MAXIFS" | "MINIFS" => {
                self.with_conditions(wb, (sheet_idx, cur_row, cur_col), name, args)
            }
            // === Math ===
            "ABS" => self.unary_num(wb, sheet_idx, cur_row, cur_col, args, f64::abs),
            "INT" => self.unary_num(wb, sheet_idx, cur_row, cur_col, args, f64::floor),
            "SQRT" => {
                let n = match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
                    Ok(n) => n,
                    Err(error) => return CellValue::Error(error),
                };
                if n < 0.0 {
                    CellValue::Error(CellError::Num)
                } else {
                    CellValue::Number(n.sqrt())
                }
            }
            "PI" => CellValue::Number(std::f64::consts::PI),
            "EXP" => self.unary_num(wb, sheet_idx, cur_row, cur_col, args, f64::exp),
            "LN" => {
                let n = match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
                    Ok(n) => n,
                    Err(error) => return CellValue::Error(error),
                };
                if n <= 0.0 {
                    CellValue::Error(CellError::Num)
                } else {
                    CellValue::Number(n.ln())
                }
            }
            "LOG10" => {
                let n = match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
                    Ok(n) => n,
                    Err(error) => return CellValue::Error(error),
                };
                if n <= 0.0 {
                    CellValue::Error(CellError::Num)
                } else {
                    CellValue::Number(n.log10())
                }
            }
            "LOG" => {
                let n = match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
                    Ok(n) => n,
                    Err(error) => return CellValue::Error(error),
                };
                let base = if args.len() >= 2 {
                    match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1) {
                        Ok(b) => b,
                        Err(error) => return CellValue::Error(error),
                    }
                } else {
                    10.0
                };
                if n <= 0.0 || base <= 0.0 || (base - 1.0).abs() < f64::EPSILON {
                    CellValue::Error(CellError::Num)
                } else {
                    CellValue::Number(n.log(base))
                }
            }
            "SIGN" => self.unary_num(wb, sheet_idx, cur_row, cur_col, args, |x| {
                if x > 0.0 {
                    1.0
                } else if x < 0.0 {
                    -1.0
                } else {
                    0.0
                }
            }),
            "ROUND" | "ROUNDUP" | "ROUNDDOWN" | "TRUNC" => {
                let n = match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
                    Ok(n) => n,
                    Err(error) => return CellValue::Error(error),
                };
                let digits = if args.len() >= 2 {
                    match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1) {
                        Ok(d) => d.trunc() as i32,
                        Err(error) => return CellValue::Error(error),
                    }
                } else {
                    0
                };
                let rounding = match name {
                    "ROUND" => Rounding::Nearest,
                    "ROUNDUP" => Rounding::AwayFromZero,
                    _ => Rounding::TowardsZero,
                };
                let res = decimal::round(n, digits, rounding);
                if !res.is_finite() {
                    return CellValue::Error(CellError::Num);
                }
                CellValue::Number(res)
            }
            "MOD" => {
                let [n, d] = match self.eval_num_args(wb, at, args) {
                    Ok(numbers) => numbers,
                    Err(error) => return CellValue::Error(error),
                };
                if d == 0.0 {
                    CellValue::Error(CellError::Div0)
                } else {
                    CellValue::Number(n - d * (n / d).floor())
                }
            }
            "POWER" => {
                let [a, b] = match self.eval_num_args(wb, at, args) {
                    Ok(numbers) => numbers,
                    Err(error) => return CellValue::Error(error),
                };
                let r = a.powf(b);
                if r.is_finite() {
                    CellValue::Number(r)
                } else {
                    CellValue::Error(CellError::Num)
                }
            }
            // === Logical ===
            "TRUE" => CellValue::Bool(true),
            "FALSE" => CellValue::Bool(false),
            "IF" => {
                if args.len() < 2 || args.len() > 3 {
                    return CellValue::Error(CellError::Value);
                }
                let cond = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[0]);
                if let CellValue::Error(e) = cond {
                    return CellValue::Error(e);
                }
                match coerce_bool(&cond) {
                    // A result that is left out is zero.
                    Ok(true) if args[1] == Expr::Missing => CellValue::Number(0.),
                    Ok(false) if args.get(2) == Some(&Expr::Missing) => CellValue::Number(0.),
                    Ok(true) => self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[1]),
                    Ok(false) => {
                        if args.len() == 3 {
                            self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[2])
                        } else {
                            CellValue::Bool(false)
                        }
                    }
                    Err(e) => CellValue::Error(e),
                }
            }
            "IFS" => {
                if args.len() < 2 || !args.len().is_multiple_of(2) {
                    return CellValue::Error(CellError::Value);
                }
                for pair in args.as_chunks::<2>().0 {
                    let cond = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &pair[0]);
                    if let CellValue::Error(e) = cond {
                        return CellValue::Error(e);
                    }
                    if coerce_bool(&cond).unwrap_or(false) {
                        return self.eval_expr(wb, sheet_idx, cur_row, cur_col, &pair[1]);
                    }
                }
                CellValue::Error(CellError::Na)
            }
            "IFERROR" => {
                if args.len() != 2 {
                    return CellValue::Error(CellError::Value);
                }
                let v = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[0]);
                if matches!(v, CellValue::Error(_)) {
                    self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[1])
                } else {
                    v
                }
            }
            "IFNA" => {
                if args.len() != 2 {
                    return CellValue::Error(CellError::Value);
                }
                let v = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[0]);
                if matches!(v, CellValue::Error(CellError::Na)) {
                    self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[1])
                } else {
                    v
                }
            }
            "AND" | "OR" | "XOR" => {
                let mut bools = Vec::new();
                for arg in args {
                    for v in self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, arg, false) {
                        match v {
                            CellValue::Error(e) => return CellValue::Error(e),
                            CellValue::Bool(b) => bools.push(b),
                            CellValue::Number(n) => bools.push(n != 0.0),
                            _ => {}
                        }
                    }
                }
                if bools.is_empty() {
                    return CellValue::Error(CellError::Value);
                }
                let res = match name {
                    "AND" => bools.iter().all(|&b| b),
                    "OR" => bools.iter().any(|&b| b),
                    _ => bools.iter().filter(|&&b| b).count() % 2 == 1,
                };
                CellValue::Bool(res)
            }
            "NOT" => {
                if args.len() != 1 {
                    return CellValue::Error(CellError::Value);
                }
                let v = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[0]);
                match coerce_bool(&v) {
                    Ok(b) => CellValue::Bool(!b),
                    Err(e) => CellValue::Error(e),
                }
            }
            "SWITCH" => {
                if args.len() < 3 {
                    return CellValue::Error(CellError::Value);
                }
                let target = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[0]);
                let mut i = 1usize;
                while i + 1 < args.len() {
                    let cand = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[i]);
                    if values_equal(&target, &cand) {
                        return self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[i + 1]);
                    }
                    i += 2;
                }
                if i < args.len() {
                    self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[i])
                } else {
                    CellValue::Error(CellError::Na)
                }
            }

            // === Text (all bounded at MAX_CELL_TEXT_CHARS = 32,767) ===
            "CONCAT" | "CONCATENATE" => {
                let mut out = String::new();
                let mut char_count = 0usize;
                for a in args {
                    for v in self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, a, false) {
                        if let CellValue::Error(e) = v {
                            return CellValue::Error(e);
                        }
                        let piece = v.to_plain_string();
                        char_count = char_count.saturating_add(piece.chars().count());
                        if char_count > MAX_CELL_TEXT_CHARS {
                            return CellValue::Error(CellError::Value);
                        }
                        out.push_str(&piece);
                    }
                }
                CellValue::Text(Arc::from(out))
            }
            "TEXTJOIN" => {
                if args.len() < 3 {
                    return CellValue::Error(CellError::Value);
                }
                let told = self.value(wb, at, &args[0]).and_then(|delim| {
                    self.unsupported |= unknown(&delim);
                    let ignore_empty = coerce_bool(&self.value(wb, at, &args[1])?)?;
                    Ok((delim.to_plain_string(), ignore_empty))
                });
                let (delim, ignore_empty) = match told {
                    Ok(told) => told,
                    Err(error) => return CellValue::Error(error),
                };
                let delim_chars = delim.chars().count();
                let mut out = String::new();
                let mut char_count = 0usize;
                let mut first = true;
                for a in &args[2..] {
                    for v in
                        self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, a, !ignore_empty)
                    {
                        if let CellValue::Error(e) = v {
                            return CellValue::Error(e);
                        }
                        let s = v.to_plain_string();
                        if !ignore_empty || !s.is_empty() {
                            if !first {
                                char_count = char_count.saturating_add(delim_chars);
                                if char_count > MAX_CELL_TEXT_CHARS {
                                    return CellValue::Error(CellError::Value);
                                }
                                out.push_str(&delim);
                            }
                            char_count = char_count.saturating_add(s.chars().count());
                            if char_count > MAX_CELL_TEXT_CHARS {
                                return CellValue::Error(CellError::Value);
                            }
                            out.push_str(&s);
                            first = false;
                        }
                    }
                }
                CellValue::Text(Arc::from(out))
            }
            name if texts::is_known(name) => {
                self.text_function(wb, (sheet_idx, cur_row, cur_col), name, args)
            }

            // === Lookup & Reference ===
            "VLOOKUP" | "HLOOKUP" | "LOOKUP" | "INDEX" | "MATCH" => {
                let result = match name {
                    "VLOOKUP" => self.table_lookup(wb, at, args, true),
                    "HLOOKUP" => self.table_lookup(wb, at, args, false),
                    "LOOKUP" => self.lookup(wb, at, args),
                    "MATCH" => self.match_position(wb, at, args),
                    _ => self.index(wb, at, args).map(|grid| {
                        self.unsupported |= !grid.is_one();
                        grid.first()
                    }),
                };
                result.unwrap_or_else(CellValue::Error)
            }
            "SINGLE" => match args {
                [arg @ (Expr::RangeRef { .. } | Expr::Spilled(_) | Expr::Name(_))]
                    if self.resolve_range_bounds(wb, at, arg).is_some() =>
                {
                    let Some((s, r1, c1, r2, c2)) = self.resolve_range_bounds(wb, at, arg) else {
                        return CellValue::Error(CellError::Ref);
                    };
                    if r1 != r2 && c1 != c2 {
                        // Several rows and columns never meet the cell in one value.
                        return CellValue::Error(CellError::Value);
                    }
                    let row = if r1 == r2 { r1 } else { cur_row };
                    let col = if c1 == c2 { c1 } else { cur_col };
                    if !(r1..=r2).contains(&row) || !(c1..=c2).contains(&col) {
                        return CellValue::Error(CellError::Value);
                    }
                    let cell = Expr::CellRef {
                        sheet: None,
                        row,
                        col,
                    };
                    self.eval_expr(wb, s, cur_row, cur_col, &cell)
                }
                [arg] => self.eval_expr(wb, sheet_idx, cur_row, cur_col, arg),
                _ => CellValue::Error(CellError::Value),
            },
            "CHOOSE" => {
                if args.len() < 2 {
                    return CellValue::Error(CellError::Value);
                }
                let idx = match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
                    Ok(idx) => idx,
                    Err(error) => return CellValue::Error(error),
                };
                let i = idx.trunc() as usize;
                if i == 0 || i >= args.len() {
                    CellValue::Error(CellError::Value)
                } else if args[i] == Expr::Missing {
                    CellValue::Number(0.)
                } else {
                    self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[i])
                }
            }
            "ROW" => {
                if args.is_empty() {
                    CellValue::Number((cur_row + 1) as f64)
                } else if let Some((_, r1, _, _, _)) = self.range_arg(wb, at, &args[0]) {
                    CellValue::Number((r1 + 1) as f64)
                } else {
                    CellValue::Error(CellError::Ref)
                }
            }
            "COLUMN" => {
                if args.is_empty() {
                    CellValue::Number((cur_col + 1) as f64)
                } else if let Some((_, _, c1, _, _)) = self.range_arg(wb, at, &args[0]) {
                    CellValue::Number((c1 + 1) as f64)
                } else {
                    CellValue::Error(CellError::Ref)
                }
            }
            "ROWS" | "COLUMNS"
                if matches!(args, [Expr::Call { name, args }]
                    if name == "INDEX" && matches!(args.len(), 2 | 3)) =>
            {
                self.line_count(wb, at, name, &args[0])
            }
            "ROWS" => {
                if let Some((_, r1, _, r2, _)) =
                    args.first().and_then(|a| self.range_arg(wb, at, a))
                {
                    CellValue::Number((r2.saturating_sub(r1).saturating_add(1)) as f64)
                } else {
                    CellValue::Error(CellError::Ref)
                }
            }
            "COLUMNS" => {
                if let Some((_, _, c1, _, c2)) =
                    args.first().and_then(|a| self.range_arg(wb, at, a))
                {
                    CellValue::Number((c2.saturating_sub(c1).saturating_add(1)) as f64)
                } else {
                    CellValue::Error(CellError::Ref)
                }
            }

            name if math::SCALAR.contains(&name)
                || math::REDUCE.contains(&name)
                || name == "SERIESSUM" =>
            {
                self.math(wb, (sheet_idx, cur_row, cur_col), name, args)
                    .unwrap_or_else(CellValue::Error)
            }
            name if engineering::FUNCTIONS.contains(&name) => self
                .engineering(wb, (sheet_idx, cur_row, cur_col), name, args)
                .unwrap_or_else(CellValue::Error),

            // === Statistics ===
            name if statistics::is_known(name) => {
                self.statistic(wb, (sheet_idx, cur_row, cur_col), name, args)
            }

            // What could be said about them was put in their place.
            "INDIRECT" | "OFFSET" => {
                self.unsupported = true;
                CellValue::Error(CellError::Value)
            }

            // === Information ===
            name if info::FUNCTIONS.contains(&name) => {
                let result = self.about(wb, (sheet_idx, cur_row, cur_col), name, args);
                result.unwrap_or_else(CellValue::Error)
            }
            "ISBLANK" => CellValue::Bool(
                args.first()
                    .map(|a| {
                        self.eval_expr(wb, sheet_idx, cur_row, cur_col, a)
                            .is_empty()
                    })
                    .unwrap_or(false),
            ),
            "ISERROR" => CellValue::Bool(
                args.first()
                    .map(|a| {
                        matches!(
                            self.eval_expr(wb, sheet_idx, cur_row, cur_col, a),
                            CellValue::Error(_)
                        )
                    })
                    .unwrap_or(false),
            ),
            "ISNA" => CellValue::Bool(
                args.first()
                    .map(|a| {
                        matches!(
                            self.eval_expr(wb, sheet_idx, cur_row, cur_col, a),
                            CellValue::Error(CellError::Na)
                        )
                    })
                    .unwrap_or(false),
            ),
            "ISNUMBER" => CellValue::Bool(
                args.first()
                    .map(|a| {
                        matches!(
                            self.eval_expr(wb, sheet_idx, cur_row, cur_col, a),
                            CellValue::Number(_)
                        )
                    })
                    .unwrap_or(false),
            ),
            "ISTEXT" => CellValue::Bool(
                args.first()
                    .map(|a| {
                        matches!(
                            self.eval_expr(wb, sheet_idx, cur_row, cur_col, a),
                            CellValue::Text(_) | CellValue::RichText(_)
                        )
                    })
                    .unwrap_or(false),
            ),

            // === Gregorian Dates ===
            "DATE" => {
                let [y, m, d] = match self.eval_num_args(wb, at, args) {
                    Ok(numbers) => numbers,
                    Err(error) => return CellValue::Error(error),
                };
                match hijri::serial_of_parts(y, m, d, wb.date_1904) {
                    Some(serial) => CellValue::Number(serial),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "ACCRINT" | "ACCRINTM" | "AMORDEGRC" | "AMORLINC" | "COUPDAYBS" | "COUPDAYS"
            | "COUPDAYSNC" | "COUPNCD" | "COUPNUM" | "COUPPCD" | "DISC" | "DOLLARDE"
            | "DOLLARFR" | "DURATION" | "INTRATE" | "ISPMT" | "MDURATION" | "ODDFPRICE"
            | "ODDFYIELD" | "ODDLPRICE" | "ODDLYIELD" | "PRICE" | "PRICEDISC" | "PRICEMAT"
            | "RECEIVED" | "TBILLEQ" | "TBILLPRICE" | "TBILLYIELD" | "YIELD" | "YIELDDISC"
            | "YIELDMAT" | "PMT" | "IPMT" | "PPMT" | "CUMIPMT" | "CUMPRINC" | "PV" | "FV"
            | "NPER" | "RATE" | "NPV" | "IRR" | "MIRR" | "XNPV" | "XIRR" | "EFFECT" | "NOMINAL"
            | "RRI" | "PDURATION" | "FVSCHEDULE" | "SLN" | "SYD" | "DB" | "DDB" | "VDB" => {
                self.financial(wb, (sheet_idx, cur_row, cur_col), name, args)
            }
            "YEAR" | "MONTH" | "DAY" | "DAYS" | "HOUR" | "MINUTE" | "SECOND" | "TIME"
            | "DATEVALUE" | "TIMEVALUE" | "WEEKDAY" | "WEEKNUM" | "ISOWEEKNUM" | "EDATE"
            | "EOMONTH" | "DATEDIF" | "DAYS360" | "YEARFRAC" | "NETWORKDAYS"
            | "NETWORKDAYS.INTL" | "WORKDAY" | "WORKDAY.INTL" => {
                self.date_function(wb, (sheet_idx, cur_row, cur_col), name, args)
            }
            "TODAY" | "HIJRI.TODAY" | "NOW" => {
                let Some(now) = self.now else {
                    self.no_clock = true;
                    self.unsupported = true;
                    self.limit_hit = true;
                    return CellValue::Error(CellError::Na);
                };
                let mut serial = hijri::gregorian_to_excel_serial(now.date(), wb.date_1904);
                if name == "NOW" {
                    serial += (now.num_seconds_from_midnight() as f64
                        + now.nanosecond() as f64 / 1e9)
                        / 86_400.0;
                }
                CellValue::Number(serial)
            }

            // === First-class Umm al-Qura Hijri Functions ===
            "HIJRI.DATE" => {
                let [y, m, d] = match self.eval_num_args(wb, at, args) {
                    Ok(numbers) => numbers,
                    Err(error) => return CellValue::Error(error),
                };
                let h = HijriDate {
                    year: y.trunc() as i32,
                    month: m.trunc().clamp(0.0, 255.0) as u8,
                    day: d.trunc().clamp(0.0, 255.0) as u8,
                };
                match hijri::hijri_to_excel_serial(h, wb.date_1904) {
                    Some(serial) => CellValue::Number(serial),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "HIJRI.YEAR" => {
                let s = match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
                    Ok(s) => s,
                    Err(error) => return CellValue::Error(error),
                };
                match hijri::excel_serial_to_hijri(s, wb.date_1904) {
                    Some(h) => CellValue::Number(h.year as f64),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "HIJRI.MONTH" => {
                let s = match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
                    Ok(s) => s,
                    Err(error) => return CellValue::Error(error),
                };
                match hijri::excel_serial_to_hijri(s, wb.date_1904) {
                    Some(h) => CellValue::Number(h.month as f64),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "HIJRI.DAY" => {
                let s = match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
                    Ok(s) => s,
                    Err(error) => return CellValue::Error(error),
                };
                match hijri::excel_serial_to_hijri(s, wb.date_1904) {
                    Some(h) => CellValue::Number(h.day as f64),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "HIJRI.DAYS.IN.MONTH" => {
                let [y, m] = match self.eval_num_args(wb, at, args) {
                    Ok(numbers) => numbers,
                    Err(error) => return CellValue::Error(error),
                };
                match hijri::days_in_month(y.trunc() as i32, m.trunc().clamp(0.0, 255.0) as u8) {
                    Some(days) => CellValue::Number(days as f64),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "HIJRI.MONTH.NAME" => {
                let v = match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
                    Ok(v) => v,
                    Err(error) => return CellValue::Error(error),
                };
                let lang_str = if args.len() >= 2 {
                    self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 1)
                } else {
                    "ar".to_string()
                };
                let lang = if lang_str.to_ascii_lowercase().starts_with("en") {
                    HijriLang::English
                } else {
                    HijriLang::Arabic
                };
                let month = if (1.0..=12.0).contains(&v) {
                    v.trunc() as u8
                } else {
                    match hijri::excel_serial_to_hijri(v, wb.date_1904) {
                        Some(h) => h.month,
                        None => return CellValue::Error(CellError::Num),
                    }
                };
                CellValue::Text(Arc::from(hijri::month_full(month, lang)))
            }
            "HIJRI.TEXT" => {
                let s = match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
                    Ok(s) => s,
                    Err(error) => return CellValue::Error(error),
                };
                let Some(h) = hijri::excel_serial_to_hijri(s, wb.date_1904) else {
                    return CellValue::Error(CellError::Num);
                };
                if args.len() >= 2 {
                    let arg2 = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 1);
                    let lower = arg2.to_ascii_lowercase();
                    if lower == "en" {
                        return CellValue::Text(Arc::from(hijri::format_long(
                            h,
                            HijriLang::English,
                        )));
                    }
                    if lower == "ar" {
                        return CellValue::Text(Arc::from(hijri::format_long(
                            h,
                            HijriLang::Arabic,
                        )));
                    }
                    if lower == "iso" {
                        return CellValue::Text(Arc::from(hijri::format_numeric(h)));
                    }
                    let fmt = if lower.contains("b2") || lower.contains("hijri") {
                        arg2
                    } else {
                        format!("[~hijri]{arg2}")
                    };
                    return bounded_text(
                        numfmt::format_value(&CellValue::Number(s), Some(&fmt), wb.date_1904).text,
                    );
                }
                CellValue::Text(Arc::from(hijri::format_long(h, HijriLang::Arabic)))
            }

            _ => {
                self.lacks_function(name);
                CellValue::Error(CellError::Name)
            }
        }
    }

    fn unary_num(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        cur_row: u32,
        cur_col: u32,
        args: &[Expr],
        f: fn(f64) -> f64,
    ) -> CellValue {
        match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) {
            Ok(n) => CellValue::Number(f(n)),
            Err(error) => CellValue::Error(error),
        }
    }

    /// The one number that a function is told, or the error that it is instead. An argument that is
    /// not there is #VALUE!.
    fn eval_num_arg(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        cur_row: u32,
        cur_col: u32,
        args: &[Expr],
        idx: usize,
    ) -> lookup::Attempt<f64> {
        let arg = args.get(idx).ok_or(CellError::Value)?;
        let val = self.eval_expr(wb, sheet_idx, cur_row, cur_col, arg);
        // It may come from a name. No function may take it for a number out of range.
        self.unsupported |= unknown(&val);
        self.coerce_number(wb, &val)
    }

    /// The first numbers that a function gets. After an error nothing else is worked out.
    fn eval_num_args<const N: usize>(
        &mut self,
        wb: &Workbook,
        (sheet, row, col): CellCoord,
        args: &[Expr],
    ) -> lookup::Attempt<[f64; N]> {
        let mut numbers = [0.; N];
        for (index, number) in numbers.iter_mut().enumerate() {
            *number = self.eval_num_arg(wb, sheet, row, col, args, index)?;
        }
        Ok(numbers)
    }

    fn eval_text_arg(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        cur_row: u32,
        cur_col: u32,
        args: &[Expr],
        idx: usize,
    ) -> String {
        args.get(idx)
            .map(|a| {
                let val = self.eval_expr(wb, sheet_idx, cur_row, cur_col, a);
                self.unsupported |= unknown(&val);
                val.to_plain_string()
            })
            .unwrap_or_default()
    }
}

/// The number that a text is. Rust also reads `NaN` and `inf`, which are only text here.
fn number_in(text: &str) -> std::result::Result<f64, CellError> {
    let number = text.trim().parse::<f64>().ok();
    number.filter(|n| n.is_finite()).ok_or(CellError::Value)
}

fn coerce_bool(v: &CellValue) -> std::result::Result<bool, CellError> {
    match v {
        CellValue::Empty => Ok(false),
        CellValue::Bool(b) => Ok(*b),
        CellValue::Number(n) => Ok(*n != 0.0),
        CellValue::Text(s) => {
            if s.eq_ignore_ascii_case("true") {
                Ok(true)
            } else if s.eq_ignore_ascii_case("false") {
                Ok(false)
            } else {
                Err(CellError::Value)
            }
        }
        CellValue::Error(e) => Err(*e),
        _ => Err(CellError::Value),
    }
}

impl EvalCtx<'_, '_> {
    fn eval_unary(&mut self, wb: &Workbook, op: UnaryOp, v: &CellValue) -> CellValue {
        if let CellValue::Error(e) = v {
            return CellValue::Error(*e);
        }
        let Ok(n) = self.coerce_number(wb, v) else {
            return CellValue::Error(CellError::Value);
        };
        match op {
            UnaryOp::Neg => CellValue::Number(-n),
            UnaryOp::Pos => CellValue::Number(n),
            UnaryOp::Percent => CellValue::Number(n / 100.0),
        }
    }

    fn eval_binary(
        &mut self,
        wb: &Workbook,
        op: BinaryOp,
        lv: CellValue,
        rv: CellValue,
    ) -> CellValue {
        match op {
            BinaryOp::Concat => {
                let ls = lv.to_plain_string();
                let rs = rv.to_plain_string();
                if ls.chars().count().saturating_add(rs.chars().count()) > MAX_CELL_TEXT_CHARS {
                    return CellValue::Error(CellError::Value);
                }
                CellValue::Text(Arc::from(format!("{ls}{rs}")))
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Pow => {
                let (Ok(a), Ok(b)) = (self.coerce_number(wb, &lv), self.coerce_number(wb, &rv))
                else {
                    return CellValue::Error(CellError::Value);
                };
                let res = match op {
                    BinaryOp::Add => a + b,
                    BinaryOp::Sub => a - b,
                    BinaryOp::Mul => a * b,
                    BinaryOp::Div => {
                        if b == 0.0 {
                            return CellValue::Error(CellError::Div0);
                        }
                        a / b
                    }
                    BinaryOp::Pow => a.powf(b),
                    _ => unreachable!(),
                };
                if res.is_finite() {
                    CellValue::Number(res)
                } else {
                    CellValue::Error(CellError::Num)
                }
            }
            _ => compare_binary(op, &lv, &rv),
        }
    }
}

fn compare_binary(op: BinaryOp, lv: &CellValue, rv: &CellValue) -> CellValue {
    match op {
        BinaryOp::Eq => CellValue::Bool(values_equal(lv, rv)),
        BinaryOp::Neq => CellValue::Bool(!values_equal(lv, rv)),
        BinaryOp::Lt | BinaryOp::Lte | BinaryOp::Gt | BinaryOp::Gte => {
            let ord = compare_values(lv, rv);
            let res = match op {
                BinaryOp::Lt => ord < 0,
                BinaryOp::Lte => ord <= 0,
                BinaryOp::Gt => ord > 0,
                BinaryOp::Gte => ord >= 0,
                _ => false,
            };
            CellValue::Bool(res)
        }
        _ => unreachable!(),
    }
}

/// Number equality with a relative tolerance, so `0.1+0.2=0.3` holds while two different
/// tiny numbers such as `1E-13` and `2E-13` stay different.
fn numbers_equal(x: f64, y: f64) -> bool {
    if x == y {
        return true;
    }
    let scale = x.abs().max(y.abs());
    (x - y).abs() <= scale * 1e-14
}

fn compare_numbers(x: f64, y: f64) -> i32 {
    if numbers_equal(x, y) {
        0
    } else if x < y {
        -1
    } else {
        1
    }
}

fn compare_text(x: &str, y: &str) -> i32 {
    x.to_lowercase().cmp(&y.to_lowercase()) as i32
}

/// Excel's type order for comparison operators: numbers sort before text, text before
/// booleans, and errors last. `0` stands for a blank cell.
fn type_rank(v: &CellValue) -> u8 {
    match v {
        CellValue::Empty => 0,
        CellValue::Number(_) => 1,
        CellValue::Text(_) | CellValue::RichText(_) => 2,
        CellValue::Bool(_) => 3,
        CellValue::Error(_) => 4,
    }
}

/// Equality as the `=` operator and exact-match lookups see it: values of different
/// types are never equal (`1 = "1"` is `FALSE`), and a blank equals `0`, `""` and `FALSE`.
fn values_equal(a: &CellValue, b: &CellValue) -> bool {
    let (ra, rb) = (type_rank(a), type_rank(b));
    if ra == 4 || rb == 4 {
        return matches!((a, b), (CellValue::Error(x), CellValue::Error(y)) if x == y);
    }
    if ra != rb && ra != 0 && rb != 0 {
        return false;
    }
    compare_values(a, b) == 0
}

/// Total ordering used by `<`, `<=`, `>` and `>=`: same-type values compare naturally
/// (numbers with a relative tolerance, text case-insensitively), a blank takes the type of
/// the other operand, and different types follow [`type_rank`].
fn compare_values(a: &CellValue, b: &CellValue) -> i32 {
    match (a, b) {
        (CellValue::Empty, CellValue::Empty) => 0,
        (CellValue::Number(x), CellValue::Number(y)) => compare_numbers(*x, *y),
        (CellValue::Empty, CellValue::Number(y)) => compare_numbers(0.0, *y),
        (CellValue::Number(x), CellValue::Empty) => compare_numbers(*x, 0.0),
        (CellValue::Bool(x), CellValue::Bool(y)) => (*x as i32) - (*y as i32),
        (CellValue::Empty, CellValue::Bool(y)) => -(*y as i32),
        (CellValue::Bool(x), CellValue::Empty) => *x as i32,
        _ => {
            let (ra, rb) = (type_rank(a), type_rank(b));
            let a_textual = ra == 0 || ra == 2;
            let b_textual = rb == 0 || rb == 2;
            if a_textual && b_textual {
                compare_text(&a.to_plain_string(), &b.to_plain_string())
            } else {
                (ra as i32 - rb as i32).signum()
            }
        }
    }
}

/// Ordering for approximate lookups (`VLOOKUP`, `MATCH`), which skip blanks and values
/// whose type differs from the lookup value instead of ranking them.
fn compare_same_type(a: &CellValue, b: &CellValue) -> Option<i32> {
    let (ra, rb) = (type_rank(a), type_rank(b));
    if ra != rb || ra == 0 || ra == 4 {
        return None;
    }
    Some(compare_values(a, b))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CriteriaOp {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

/// One element of a `COUNTIF` / `SUMIF` text pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PatternToken {
    /// `*`: any run of characters, including none.
    AnyRun,
    /// `?`: exactly one character.
    AnyOne,
    /// A literal (already lowercased) character; `~*`, `~?` and `~~` escape to literals.
    Literal(char),
}

#[derive(Debug, Clone)]
enum CriteriaTarget {
    /// `""` (`operator == false`) or a bare operator such as `"="` / `"<>"`.
    ///
    /// The two differ on a cell that holds an empty string (typically a formula that
    /// returned `""`): the criterion `""` matches it, while `"="` only matches cells
    /// that hold nothing, so its opposite `"<>"` counts the empty string as not blank.
    Blank {
        operator: bool,
    },
    Number(f64),
    Bool(bool),
    Text {
        pattern: Vec<PatternToken>,
        lower: String,
        /// What it could mean if it is a number with commas. See [`numbers_with_commas`].
        numbers: Vec<f64>,
    },
}

/// `1,5` in a condition is one and a half in one region and nothing in another, and `1,500`
/// can be both of these numbers.
fn numbers_with_commas(text: &str) -> Vec<f64> {
    let text = text.trim();
    let (text, share) = match text.strip_suffix('%') {
        Some(text) => (text.trim_end(), 100.),
        None => (text, 1.),
    };
    let is_sign = |c: char| c.is_ascii_digit() || "+-.,e".contains(c);
    let has_digit = text.contains(|c: char| c.is_ascii_digit());
    if !text.contains(',') || !has_digit || !text.chars().all(is_sign) {
        return Vec::new();
    }
    let between_thousands = text.replace(',', "");
    let before_parts = text.replace('.', "").replace(',', ".");
    [between_thousands, before_parts]
        .iter()
        .filter_map(|text| text.parse::<f64>().ok())
        .map(|n| n / share)
        .collect()
}

/// A parsed `COUNTIF` / `SUMIF` / `AVERAGEIF` criterion.
#[derive(Debug, Clone)]
struct Criteria {
    op: CriteriaOp,
    target: CriteriaTarget,
}

fn lower_chars(s: &str) -> Vec<char> {
    s.chars().flat_map(char::to_lowercase).collect()
}

fn parse_wildcard_pattern(lower: &str) -> Vec<PatternToken> {
    let mut out = Vec::new();
    let mut chars = lower.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '~' => match chars.peek().copied() {
                Some(next) if matches!(next, '*' | '?' | '~') => {
                    chars.next();
                    out.push(PatternToken::Literal(next));
                }
                _ => out.push(PatternToken::Literal('~')),
            },
            '*' => out.push(PatternToken::AnyRun),
            '?' => out.push(PatternToken::AnyOne),
            other => out.push(PatternToken::Literal(other)),
        }
    }
    out
}

/// Longest text criterion `COUNTIF` / `SUMIF` / `AVERAGEIF` accept, in characters.
/// Excel answers `#VALUE!` for a longer one, and so does Jadawel: it also keeps a
/// pattern from being long enough to make every single comparison expensive.
pub const MAX_CRITERIA_CHARS: usize = 255;

/// Inner-loop iterations (wildcard matching, text folding) that cost one evaluation step.
pub const WORK_PER_STEP: u64 = 1_024;

/// Whole-string wildcard match (`*`, `?`) over already-lowercased characters.
///
/// A pattern such as `*aaaa...b` makes the matcher restart once per text position, so
/// the cost of one call is up to `pattern x text`. Every loop iteration is added to
/// `work`; once `work` passes `max_work` the match is abandoned and `None` is returned,
/// which the caller reports as `#LIMIT!`.
fn wildcard_match(
    pattern: &[PatternToken],
    text: &[char],
    work: &mut u64,
    max_work: u64,
) -> Option<bool> {
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        *work += 1;
        if *work > max_work {
            return None;
        }
        match pattern.get(p) {
            Some(PatternToken::AnyRun) => {
                star = Some((p, t));
                p += 1;
            }
            Some(PatternToken::AnyOne) => {
                p += 1;
                t += 1;
            }
            Some(PatternToken::Literal(c)) if *c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => match star {
                Some((star_p, star_t)) => {
                    p = star_p + 1;
                    t = star_t + 1;
                    star = Some((star_p, star_t + 1));
                }
                None => return Some(false),
            },
        }
    }
    while matches!(pattern.get(p), Some(PatternToken::AnyRun)) {
        p += 1;
    }
    Some(p == pattern.len())
}

/// A text with `*`, `?` and `~`, read once for many cells.
#[derive(Debug, Clone)]
pub(crate) enum Pattern {
    /// Only letters, with `*` before or after them, which a search finds quickly.
    Plain {
        text: String,
        before: bool,
        after: bool,
    },
    Wild(Vec<PatternToken>),
}

/// The same letters as in [`lower_chars`].
fn lower_text(text: &str) -> String {
    match text.is_ascii() {
        true => text.to_ascii_lowercase(),
        false => text.chars().flat_map(char::to_lowercase).collect(),
    }
}

impl Pattern {
    /// `None` for one that is longer than [`MAX_CRITERIA_CHARS`].
    pub(crate) fn new(text: &str) -> Option<Self> {
        if text.chars().nth(MAX_CRITERIA_CHARS).is_some() {
            return None;
        }
        let tokens = parse_wildcard_pattern(&lower_text(text));
        let is_run = |token: &PatternToken| *token == PatternToken::AnyRun;
        let before = tokens.iter().take_while(|token| is_run(token)).count();
        let after = tokens[before..].iter().rev();
        let after = after.take_while(|token| is_run(token)).count();
        let letters = tokens[before..tokens.len() - after].iter();
        let text = letters.map(|token| match token {
            PatternToken::Literal(letter) => Some(*letter),
            _ => None,
        });
        Some(match text.collect::<Option<String>>() {
            Some(text) => Self::Plain {
                text,
                before: before > 0,
                after: after > 0,
            },
            None => Self::Wild(tokens),
        })
    }

    /// Whether a text is as the pattern says, whatever the case. `None` when `work` is more
    /// than `max_work`.
    pub(crate) fn matches(&self, text: &str, work: &mut u64, max_work: u64) -> Option<bool> {
        let tokens = match self {
            Self::Plain {
                text: own,
                before,
                after,
            } => {
                let text = lower_text(text);
                return Some(match (before, after) {
                    (true, true) => text.contains(own.as_str()),
                    (false, true) => text.starts_with(own.as_str()),
                    (true, false) => text.ends_with(own.as_str()),
                    (false, false) => text == *own,
                });
            }
            Self::Wild(tokens) => tokens,
        };
        *work = work.saturating_add(text.len() as u64);
        if *work > max_work {
            return None;
        }
        wildcard_match(tokens, &lower_chars(text), work, max_work)
    }
}

impl Criteria {
    /// Parses a criterion value. A text criterion longer than [`MAX_CRITERIA_CHARS`]
    /// characters is `#VALUE!`, as in Excel.
    fn parse(criteria: &CellValue) -> std::result::Result<Self, CellError> {
        let raw = match criteria {
            CellValue::Number(n) => {
                return Ok(Self {
                    op: CriteriaOp::Eq,
                    target: CriteriaTarget::Number(*n),
                })
            }
            CellValue::Bool(b) => {
                return Ok(Self {
                    op: CriteriaOp::Eq,
                    target: CriteriaTarget::Bool(*b),
                })
            }
            // A criterion taken from an empty cell means "equal to 0".
            CellValue::Empty => {
                return Ok(Self {
                    op: CriteriaOp::Eq,
                    target: CriteriaTarget::Number(0.0),
                })
            }
            other => other.to_plain_string(),
        };
        if raw.chars().nth(MAX_CRITERIA_CHARS).is_some() {
            return Err(CellError::Value);
        }
        let trimmed = raw.trim();
        let mut op = CriteriaOp::Eq;
        let mut explicit_op = false;
        let mut rest = trimmed;
        for (prefix, candidate) in [
            (">=", CriteriaOp::Ge),
            ("<=", CriteriaOp::Le),
            ("<>", CriteriaOp::Ne),
            (">", CriteriaOp::Gt),
            ("<", CriteriaOp::Lt),
            ("=", CriteriaOp::Eq),
        ] {
            if let Some(stripped) = trimmed.strip_prefix(prefix) {
                op = candidate;
                explicit_op = true;
                rest = stripped;
                break;
            }
        }
        let rest_trimmed = rest.trim();
        let target = if rest.is_empty() {
            CriteriaTarget::Blank {
                operator: explicit_op,
            }
        } else if let Some(n) = rest_trimmed.parse::<f64>().ok().filter(|n| n.is_finite()) {
            CriteriaTarget::Number(n)
        } else if rest_trimmed.eq_ignore_ascii_case("true") {
            CriteriaTarget::Bool(true)
        } else if rest_trimmed.eq_ignore_ascii_case("false") {
            CriteriaTarget::Bool(false)
        } else {
            let lower: String = rest.chars().flat_map(char::to_lowercase).collect();
            CriteriaTarget::Text {
                pattern: parse_wildcard_pattern(&lower),
                numbers: numbers_with_commas(&lower),
                lower,
            }
        };
        Ok(Self { op, target })
    }

    /// Equality test. `None` means the wildcard match ran out of its work allowance.
    fn is_equal(&self, val: &CellValue, work: &mut u64, max_work: u64) -> Option<bool> {
        Some(match &self.target {
            CriteriaTarget::Blank { operator } => match val {
                CellValue::Empty => true,
                CellValue::Text(s) => !*operator && s.is_empty(),
                _ => false,
            },
            // `"5"` matches both the number 5 and the text "5".
            CriteriaTarget::Number(n) => match val {
                CellValue::Number(x) => numbers_equal(*x, *n),
                CellValue::Text(s) => number_in(s).is_ok_and(|x| numbers_equal(x, *n)),
                CellValue::RichText(_) => {
                    number_in(&val.to_plain_string()).is_ok_and(|x| numbers_equal(x, *n))
                }
                _ => false,
            },
            CriteriaTarget::Bool(b) => matches!(val, CellValue::Bool(x) if x == b),
            CriteriaTarget::Text { pattern, .. } => match val {
                CellValue::Text(_) | CellValue::RichText(_) => {
                    let text = lower_chars(&val.to_plain_string());
                    // Folding the text is work too, and long cells make it add up.
                    *work = work.saturating_add(text.len() as u64);
                    return wildcard_match(pattern, &text, work, max_work);
                }
                _ => false,
            },
        })
    }

    /// Tests `val` against the criterion. Loop iterations are added to `work`; `None`
    /// means more than `max_work` of them were needed and the test was abandoned.
    fn matches(&self, val: &CellValue, work: &mut u64, max_work: u64) -> Option<bool> {
        Some(match self.op {
            CriteriaOp::Eq => self.is_equal(val, work, max_work)?,
            CriteriaOp::Ne => !self.is_equal(val, work, max_work)?,
            op => {
                // Ordering criteria only ever match values of the criterion's own type.
                let ord = match (&self.target, val) {
                    (CriteriaTarget::Number(n), CellValue::Number(x)) => compare_numbers(*x, *n),
                    (CriteriaTarget::Bool(b), CellValue::Bool(x)) => (*x as i32) - (*b as i32),
                    (
                        CriteriaTarget::Text { lower, .. },
                        CellValue::Text(_) | CellValue::RichText(_),
                    ) => {
                        let text = val.to_plain_string();
                        *work = work.saturating_add(text.len() as u64);
                        compare_text(&text, lower)
                    }
                    _ => return Some(false),
                };
                match op {
                    CriteriaOp::Gt => ord > 0,
                    CriteriaOp::Ge => ord >= 0,
                    CriteriaOp::Lt => ord < 0,
                    _ => ord <= 0,
                }
            }
        })
    }
}

/// Projects an array-formula AST to element offset `(dr, dc)` inside its target array range.
/// Scalar cell references broadcast unchanged; `RangeRef` operands of elementwise unary/binary
/// operators resolve to the `(dr, dc)` cell within that range (clamping 1-row/1-col axes).
fn project_array_expr(expr: &Expr, dr: u32, dc: u32) -> Expr {
    match expr {
        Expr::RangeRef {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
        } => {
            let r_min = (*start_row).min(*end_row);
            let r_max = (*start_row).max(*end_row);
            let c_min = (*start_col).min(*end_col);
            let c_max = (*start_col).max(*end_col);
            let rr = r_min.saturating_add(dr).min(r_max);
            let cc = c_min.saturating_add(dc).min(c_max);
            Expr::CellRef {
                sheet: sheet.clone(),
                row: rr,
                col: cc,
            }
        }
        Expr::Unary { op, expr } => Expr::Unary {
            op: *op,
            expr: Box::new(project_array_expr(expr, dr, dc)),
        },
        Expr::Binary { left, rest } => Expr::Binary {
            left: Box::new(project_array_expr(left, dr, dc)),
            rest: rest
                .iter()
                .map(|(op, right)| (*op, project_array_expr(right, dr, dc)))
                .collect(),
        },
        // Keep RangeRef arguments intact inside aggregate/lookup function calls (e.g. SUM(A1:A2)).
        other => other.clone(),
    }
}
