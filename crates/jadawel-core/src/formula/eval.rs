use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime, Timelike};
use tracing::{debug, warn};

use crate::clock::{CalcClock, CivilDate, ClockError, MonotonicDeadline, SystemClock};
use crate::error::Result;
use crate::formula::ast::{BinaryOp, CellCoord, DependencyGraph, Expr, Grid, UnaryOp};
use crate::formula::cells::RangeKey;
use crate::formula::parser::parse_formula;
use crate::formula::tables;
use crate::hijri::{self, HijriDate, HijriLang};
use crate::model::{
    Cell, CellError, CellValue, Workbook, MAX_CELL_TEXT_CHARS, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use crate::numfmt;

mod arrays;
pub(crate) mod spill;
pub(crate) use arrays::{gives_block, is_newer};
use arrays::{has_blocks, literal};
use spill::Spills;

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
}

impl Default for EvalLimits {
    fn default() -> Self {
        Self {
            max_steps: 500_000,
            max_depth: 64,
            max_duration: Duration::from_secs(2),
            max_range_elements: 200_000,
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
    /// Formula cells that kept a cached value because their syntax, function
    /// or name is unsupported.
    pub unsupported_cells: usize,
    /// Formulas that an edit replaced by their results, because a table header only
    /// holds text.
    pub formulas_as_values: usize,
    /// Formula cells evaluated to a fresh result in this pass.
    pub evaluated_coords: BTreeSet<CellCoord>,
    /// Formula cells participating in a circular reference cycle.
    pub circular_coords: BTreeSet<CellCoord>,
    /// Formula cells that kept a cached value due to unsupported syntax/functions/clock/limits.
    pub unsupported_coords: BTreeSet<CellCoord>,
    /// Formula cells skipped or aborted after step or monotonic-deadline exhaustion.
    pub timed_out_coords: BTreeSet<CellCoord>,
}

impl RecalcReport {
    /// Cached formula values may no longer match their inputs.
    pub fn incomplete(&self) -> bool {
        self.timed_out || self.unsupported_cells != 0
    }
}

/// Bounded preflight checking whether materializing array follower cells would exceed
/// `MAX_EDIT_WORKBOOK_CELLS`. Respects `limits.max_steps` and `limits.max_duration`, deduplicates
/// overlapping follower coordinates, and exits immediately once the cap is exceeded.
///
/// Returns `Ok(true)` if within budget, `Ok(false)` if work/time limits were exhausted, or
/// `Err(SecurityLimit)` if the materialized workbook would exceed `MAX_EDIT_WORKBOOK_CELLS`.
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
                        if existing_total.saturating_add(new_coords.len())
                            > crate::edit::MAX_EDIT_WORKBOOK_CELLS
                        {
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
/// - External workbook references are inert and evaluate to `#REF!`.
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
    let seed = random_seed();
    spill::settle(wb, limits, &mut deadline, |wb, limits, deadline, spills| {
        recalculate_once(wb, limits, now, seed, deadline, spills)
    })
}

/// Where the numbers of `RANDARRAY` start, another place each time.
fn random_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let clock = local_now().map_or(0, |now| now.and_utc().timestamp_micros() as u64);
    let hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.finish() ^ clock.wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

fn recalculate_once(
    wb: &mut Workbook,
    limits: &EvalLimits,
    now: Option<NaiveDateTime>,
    seed: u64,
    deadline: &mut MonotonicDeadline<'_>,
    spills: &mut Spills,
) -> Result<RecalcReport> {
    let mut parsed: HashMap<CellCoord, Expr> = HashMap::new();
    let mut parse_errors: Vec<(CellCoord, CellError)> = Vec::new();
    let mut array_anchors: Vec<(CellCoord, crate::model::MergedRange, Arc<str>)> = Vec::new();

    for (s_idx, sheet) in wb.sheets.iter().enumerate() {
        for (&(r, c), cell) in &sheet.cells {
            if let Some(formula) = &cell.formula {
                if let Some(ar) = cell.array_range {
                    if ar.end_row > ar.start_row || ar.end_col > ar.start_col {
                        array_anchors.push(((s_idx, r, c), ar, formula.clone()));
                    }
                }
                match parse_formula(formula, limits.max_depth) {
                    Ok(mut expr) => {
                        tables::resolve(wb, (s_idx, r, c), &mut expr);
                        parsed.insert((s_idx, r, c), expr);
                    }
                    Err(_) => {
                        // The error text can quote the formula, so only its position is logged.
                        warn!(sheet = s_idx, row = r, col = c, "formula parse error");
                        parse_errors.push(((s_idx, r, c), CellError::Value));
                    }
                }
            }
        }
    }

    // Run bounded array-follower preflight BEFORE mutating any cell in `wb`.
    let mut preflight_steps = 0usize;
    if !preflight_array_cell_budget(wb, &array_anchors, limits, deadline, &mut preflight_steps)? {
        let report = RecalcReport {
            evaluated_cells: 0,
            circular_cells: 0,
            steps_used: preflight_steps,
            timed_out: true,
            formulas_as_values: 0,
            unsupported_cells: 0,
            evaluated_coords: BTreeSet::new(),
            circular_coords: BTreeSet::new(),
            unsupported_coords: BTreeSet::new(),
            timed_out_coords: parsed.keys().copied().collect(),
        };
        warn!(
            ?report,
            "array preflight exceeded budget; preserving cached values"
        );
        return Ok(report);
    }

    let (graph, graph_steps, graph_timed_out) = DependencyGraph::build_with_deadline(
        wb,
        &parsed,
        spills.expected(),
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
        let report = RecalcReport {
            evaluated_cells: 0,
            circular_cells: 0,
            steps_used: preflight_steps.saturating_add(graph_steps),
            timed_out: true,
            formulas_as_values: 0,
            unsupported_cells: unsupported_coords.len(),
            evaluated_coords: BTreeSet::new(),
            circular_coords: BTreeSet::new(),
            unsupported_coords,
            timed_out_coords: parsed.keys().copied().collect(),
        };
        warn!(
            ?report,
            "dependency graph exceeded budget; preserving cached values"
        );
        return Ok(report);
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
    for ((s, r, c), err) in parse_errors {
        if let Some(cell) = wb.sheets.get_mut(s).and_then(|sh| sh.get_cell_mut(r, c)) {
            if cell.value.is_empty() {
                cell.value = CellValue::Error(err);
            } else {
                unsupported_coords.insert((s, r, c));
            }
        }
    }

    let nodes: Vec<CellCoord> = parsed.keys().copied().collect();
    let (order, circular) = graph.topo_sort(&nodes);

    for &(s, r, c) in &circular {
        spills.is_circular((s, r, c));
        if let Some(cell) = wb.sheets.get_mut(s).and_then(|sh| sh.get_cell_mut(r, c)) {
            cell.value = CellValue::Error(CellError::Circular);
        }
    }

    let mut ctx = EvalCtx {
        limits,
        now,
        deadline,
        steps: preflight_steps.saturating_add(graph_steps),
        skips: 0,
        work_carry: 0,
        depth: 0,
        timed_out: false,
        unsupported: false,
        limit_hit: false,
        limit_coords: BTreeSet::new(),
        totals: Some(HashMap::new()),
        circular: &circular,
        seed,
    };

    // Snapshot original cached values of formula and array cells before Pass 1 when arrays
    // exist so Pass 2 and array projection can restore the true pre-recalc cache if an
    // array follower later acquires a limit (instead of keeping a provisional Pass-1 overwrite).
    let original_values: HashMap<CellCoord, CellValue> = if array_anchors.is_empty() {
        HashMap::new()
    } else {
        let mut snap: HashMap<CellCoord, CellValue> = order
            .iter()
            .filter_map(|&coord| {
                let val = wb
                    .sheets
                    .get(coord.0)
                    .and_then(|sh| sh.get_cell(coord.1, coord.2))
                    .map(|c| c.value.clone())?;
                (!val.is_empty()).then_some((coord, val))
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
                                snap.entry((s, r, c)).or_insert_with(|| cell.value.clone());
                            }
                        }
                    }
                }
            }
        }
        snap
    };

    let mut evaluated = 0usize;
    let mut evaluated_coords: BTreeSet<CellCoord> = BTreeSet::new();
    let mut timed_out_coords: BTreeSet<CellCoord> = BTreeSet::new();
    for &coord in &order {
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
                    cell.value = CellValue::Error(CellError::Limit);
                }
            }
            continue;
        }
        let Some(expr) = parsed.get(&coord) else {
            continue;
        };
        ctx.unsupported = false;
        ctx.limit_hit = false;
        let val = if spills.holds(coord) {
            ctx.eval_spill(wb, coord, expr, spills)
        } else {
            ctx.eval_expr(wb, coord.0, coord.1, coord.2, expr)
        };
        if ctx.deadline.clock_error().is_some() {
            break;
        }
        let used_unsupported = ctx.unsupported;
        let hit_limit = ctx.limit_hit;
        if let Some(cell) = wb
            .sheets
            .get_mut(coord.0)
            .and_then(|sh| sh.get_cell_mut(coord.1, coord.2))
        {
            if hit_limit {
                // Keep valid cached value when evaluation budget or range limit runs out,
                // and record incompleteness even when IFERROR/ISERROR swallowed `#LIMIT!`.
                ctx.limit_coords.insert(coord);
                unsupported_coords.insert(coord);
                if ctx.timed_out {
                    timed_out_coords.insert(coord);
                }
                if !cell.value.is_empty() {
                    continue;
                }
            } else if used_unsupported && !cell.value.is_empty() {
                // The formula needs something this engine cannot compute: whatever the
                // authoring application cached is the only trustworthy result.
                unsupported_coords.insert(coord);
                continue;
            } else {
                ctx.limit_coords.remove(&coord);
                evaluated_coords.insert(coord);
            }
            cell.value = val;
        }
        evaluated += 1;
    }

    if let Some(clock_err) = ctx.deadline.clock_error() {
        restore_pre_pass_snapshot(wb, pre_pass_snapshot, &initial_extents);
        return Err(clock_err.into());
    }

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
            let mut parsed_anchors: Vec<(CellCoord, crate::model::MergedRange, Expr)> = Vec::new();
            for (coord, range, formula) in array_anchors {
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
                    continue;
                }
                if let Ok(mut expr) = parse_formula(&formula, limits.max_depth) {
                    tables::resolve(wb, coord, &mut expr);
                    parsed_anchors.push((coord, range, expr));
                } else {
                    // Skipping an unparseable multi-cell array leaves its follower range
                    // unevaluated, so cached followers can become stale even when the anchor
                    // itself had no cached value.
                    unsupported_coords.insert(coord);
                }
            }

            if !parsed_anchors.is_empty() {
                for &((s, _, _), range, _) in &parsed_anchors {
                    for r in range.start_row..=range.end_row {
                        for c in range.start_col..=range.end_col {
                            pre_pass_snapshot.entry((s, r, c)).or_insert_with(|| {
                                wb.sheets.get(s).and_then(|sh| sh.get_cell(r, c)).cloned()
                            });
                        }
                    }
                }
                let original_extents: Vec<(u32, u32)> =
                    wb.sheets.iter().map(|s| (s.max_row, s.max_col)).collect();
                let mut materialized_followers: HashSet<CellCoord> = HashSet::new();
                let mut discarded_sheets: HashSet<usize> = HashSet::new();
                let mut live_total_cells: usize = wb
                    .sheets
                    .iter()
                    .map(|s| s.cells.len())
                    .fold(0usize, usize::saturating_add);
                let max_passes = parsed_anchors.len().saturating_add(1).min(33);
                let mut converged = false;

                for _pass in 0..max_passes {
                    if ctx.is_exhausted() {
                        ctx.timed_out = true;
                        break;
                    }
                    let mut any_array_changed = false;
                    for &((s, ar_r, ar_c), range, ref base_expr) in &parsed_anchors {
                        if ctx.is_exhausted() {
                            ctx.timed_out = true;
                            break;
                        }
                        // The older way to enter such a function: a range with its result.
                        ctx.unsupported = false;
                        ctx.limit_hit = false;
                        let whole =
                            has_blocks(base_expr).then(|| ctx.grid(wb, (s, ar_r, ar_c), base_expr));
                        let whole_missing = (ctx.unsupported, ctx.limit_hit);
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
                                    Some(grid) => literal(&grid.repeated(dr as usize, dc as usize)),
                                    None => project_array_expr(base_expr, dr, dc),
                                };
                                let was_limited = ctx.limit_coords.contains(&(s, r, c));
                                ctx.unsupported = false;
                                ctx.limit_hit = false;
                                let val = ctx.eval_expr(wb, s, r, c, &elem_expr);
                                if whole.is_some() {
                                    (ctx.unsupported, ctx.limit_hit) = whole_missing;
                                }
                                if ctx.deadline.clock_error().is_some() {
                                    break;
                                }
                                let hit_limit = ctx.limit_hit;
                                let keep_cached = hit_limit || ctx.unsupported;
                                if let Some(sh) = wb.sheets.get_mut(s) {
                                    if hit_limit && materialized_followers.remove(&(s, r, c)) {
                                        sh.cells.remove(&(r, c));
                                        live_total_cells = live_total_cells.saturating_sub(1);
                                        discarded_sheets.insert(s);
                                        ctx.limit_coords.insert((s, r, c));
                                        unsupported_coords.insert((s, r, c));
                                        any_array_changed = true;
                                    } else if let Some(existing) = sh.get_cell_mut(r, c) {
                                        if !keep_cached || !original_values.contains_key(&(s, r, c))
                                        {
                                            if hit_limit {
                                                ctx.limit_coords.insert((s, r, c));
                                                unsupported_coords.insert((s, r, c));
                                            } else {
                                                ctx.limit_coords.remove(&(s, r, c));
                                                if ctx.unsupported {
                                                    unsupported_coords.insert((s, r, c));
                                                } else {
                                                    unsupported_coords.remove(&(s, r, c));
                                                }
                                            }
                                            if existing.value != val || hit_limit != was_limited {
                                                any_array_changed = true;
                                            }
                                            existing.value = val;
                                        } else {
                                            if hit_limit {
                                                ctx.limit_coords.insert((s, r, c));
                                            } else {
                                                ctx.limit_coords.remove(&(s, r, c));
                                            }
                                            if let Some(orig) = original_values.get(&(s, r, c)) {
                                                if existing.value != *orig {
                                                    existing.value = orig.clone();
                                                    any_array_changed = true;
                                                }
                                            }
                                            if hit_limit != was_limited {
                                                any_array_changed = true;
                                            }
                                            unsupported_coords.insert((s, r, c));
                                        }
                                    } else if hit_limit {
                                        ctx.limit_coords.insert((s, r, c));
                                        unsupported_coords.insert((s, r, c));
                                        if !was_limited {
                                            any_array_changed = true;
                                        }
                                    } else if live_total_cells
                                        < crate::edit::MAX_EDIT_WORKBOOK_CELLS
                                    {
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
                                                ..Default::default()
                                            },
                                        );
                                        materialized_followers.insert((s, r, c));
                                        live_total_cells = live_total_cells.saturating_add(1);
                                        any_array_changed = true;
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
                        if anchor_coords.contains(&coord) {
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
                        ctx.unsupported = false;
                        ctx.limit_hit = false;
                        let val = if spills.holds(coord) {
                            let val = ctx.eval_spill(wb, coord, expr, spills);
                            any_ordinary_changed |= spills.touched;
                            val
                        } else {
                            ctx.eval_expr(wb, coord.0, coord.1, coord.2, expr)
                        };
                        if ctx.deadline.clock_error().is_some() {
                            break;
                        }
                        let used_unsupported = ctx.unsupported;
                        let hit_limit = ctx.limit_hit;
                        if let Some(cell) = wb
                            .sheets
                            .get_mut(coord.0)
                            .and_then(|sh| sh.get_cell_mut(coord.1, coord.2))
                        {
                            if hit_limit {
                                ctx.limit_coords.insert(coord);
                                unsupported_coords.insert(coord);
                                if !was_limited {
                                    any_ordinary_changed = true;
                                }
                                if let Some(orig) = original_values.get(&coord) {
                                    if cell.value != *orig {
                                        cell.value = orig.clone();
                                        any_ordinary_changed = true;
                                    }
                                    continue;
                                }
                            } else if used_unsupported {
                                if was_limited {
                                    ctx.limit_coords.remove(&coord);
                                    any_ordinary_changed = true;
                                }
                                unsupported_coords.insert(coord);
                                if let Some(orig) = original_values.get(&coord) {
                                    if cell.value != *orig {
                                        cell.value = orig.clone();
                                        any_ordinary_changed = true;
                                    }
                                    continue;
                                }
                            } else {
                                if was_limited {
                                    ctx.limit_coords.remove(&coord);
                                    any_ordinary_changed = true;
                                }
                                unsupported_coords.remove(&coord);
                            }
                            if cell.value != val {
                                any_ordinary_changed = true;
                            }
                            cell.value = val;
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
                }
            }
        }
    }

    if let Some(clock_err) = ctx.deadline.clock_error() {
        restore_pre_pass_snapshot(wb, pre_pass_snapshot, &initial_extents);
        return Err(clock_err.into());
    }

    let report = RecalcReport {
        evaluated_cells: evaluated,
        circular_cells: circular.len(),
        steps_used: ctx.steps,
        timed_out: ctx.timed_out,
        formulas_as_values: 0,
        unsupported_cells: unsupported_coords.len(),
        evaluated_coords,
        circular_coords: circular.into_iter().collect(),
        unsupported_coords,
        timed_out_coords,
    };
    debug!(?report, "recalculated workbook");
    Ok(report)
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
    let mut expr = match parse_formula(formula, limits.max_depth) {
        Ok(e) => e,
        Err(_) => return CellValue::Error(CellError::Value),
    };
    tables::resolve(wb, (sheet_idx, row, col), &mut expr);
    let Ok(mut deadline) = MonotonicDeadline::start(&SystemClock, limits.max_duration) else {
        return CellValue::Error(CellError::Limit);
    };
    let empty = HashSet::new();
    let mut ctx = EvalCtx {
        limits,
        now,
        deadline: &mut deadline,
        steps: 0,
        skips: 0,
        work_carry: 0,
        depth: 0,
        timed_out: false,
        unsupported: false,
        limit_hit: false,
        limit_coords: BTreeSet::new(),
        totals: Some(HashMap::new()),
        circular: &empty,
        seed: random_seed(),
    };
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
    let mut expr = match parse_formula(formula, limits.max_depth) {
        Ok(e) => e,
        Err(_) => return Ok(CellValue::Error(CellError::Value)),
    };
    tables::resolve(wb, (sheet_idx, row, col), &mut expr);
    let empty = HashSet::new();
    let mut ctx = EvalCtx {
        limits,
        now,
        deadline: &mut deadline,
        steps: 0,
        skips: 0,
        work_carry: 0,
        depth: 0,
        timed_out: false,
        unsupported: false,
        limit_hit: false,
        limit_coords: BTreeSet::new(),
        totals: Some(HashMap::new()),
        circular: &empty,
        seed: random_seed(),
    };
    let value = ctx.eval_expr(wb, sheet_idx, row, col, &expr);
    if let Some(err) = ctx.deadline.clock_error() {
        return Err(err.into());
    }
    Ok(value)
}

fn bounded_text(s: String) -> CellValue {
    if s.chars().count() > MAX_CELL_TEXT_CHARS {
        CellValue::Error(CellError::Value)
    } else {
        CellValue::Text(Arc::from(s))
    }
}

struct EvalCtx<'a, 'c> {
    limits: &'a EvalLimits,
    now: Option<NaiveDateTime>,
    deadline: &'a mut MonotonicDeadline<'c>,
    steps: usize,
    /// Cells walked past without being evaluated (outside a range's columns).
    skips: usize,
    /// Inner-loop iterations (wildcard matching) not yet converted into steps.
    work_carry: u64,
    depth: usize,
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
    /// What the ranges that were read add up to. Every cell of a range is worked out
    /// before the first formula that reads it, so the next one can use the same totals.
    totals: Option<HashMap<RangeKey, RangeTotals>>,
    circular: &'a HashSet<CellCoord>,
    /// See [`random_seed`].
    seed: u64,
}

/// What `SUM`, `AVERAGE`, `MIN`, `MAX`, `COUNT` and `COUNTA` need of a range.
#[derive(Clone, Copy)]
struct RangeTotals {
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

    /// Returns `true` if any coordinate in `(s, r1..=r2, c1..=c2)` currently holds an
    /// evaluator-generated limit or missing-clock error — including unmaterialized
    /// array followers that are absent from `sheet.cells`. Uses the ordered index and
    /// charges scanned entries against the work budget so wide ranges stay bounded.
    fn range_has_limited(&mut self, s: usize, r1: u32, c1: u32, r2: u32, c2: u32) -> bool {
        if self.limit_coords.is_empty() || r1 > r2 || c1 > c2 {
            return false;
        }
        let allowance = self.work_allowance();
        let mut scanned = 0u64;
        let mut hit = false;
        let mut exhausted = false;
        for &(_, _, lc) in self.limit_coords.range((s, r1, c1)..=(s, r2, c2)) {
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
            Expr::Text(s) => bounded_text(s.clone()),
            Expr::Bool(b) => CellValue::Bool(*b),
            Expr::Error(e) => CellValue::Error(*e),
            Expr::ExternalInert(_) => CellValue::Error(CellError::Ref),
            Expr::Missing => CellValue::Empty,
            Expr::Array(grid) => grid.first(),
            Expr::Spilled(_) => self.grid(wb, (sheet_idx, cur_row, cur_col), expr).first(),
            Expr::StructuredRef(_) => {
                self.unsupported = true;
                CellValue::Error(CellError::Name)
            }
            Expr::Name(name) => {
                if let Some((scope, def)) = wb.resolve_name(sheet_idx, name) {
                    match parse_formula(def, self.limits.max_depth) {
                        Ok(mut sub) => {
                            tables::resolve(wb, (scope, cur_row, cur_col), &mut sub);
                            self.eval_expr(wb, scope, cur_row, cur_col, &sub)
                        }
                        Err(_) => {
                            self.unsupported = true;
                            CellValue::Error(CellError::Name)
                        }
                    }
                } else {
                    self.unsupported = true;
                    CellValue::Error(CellError::Name)
                }
            }
            Expr::CellRef { sheet, row, col } => {
                let s_idx = match sheet {
                    Some(name) => match wb.sheet_index_by_name(name) {
                        Some(idx) => idx,
                        None => return CellValue::Error(CellError::Ref),
                    },
                    None => sheet_idx,
                };
                if self.circular.contains(&(s_idx, *row, *col)) {
                    return CellValue::Error(CellError::Circular);
                }
                if self.limit_coords.contains(&(s_idx, *row, *col)) {
                    self.limit_hit = true;
                }
                wb.sheets
                    .get(s_idx)
                    .and_then(|s| s.get_cell(*row, *col))
                    .map(|c| c.value.clone())
                    .unwrap_or(CellValue::Empty)
            }
            Expr::RangeRef { .. } => {
                if let Some(cell) = same_row_or_column(expr, cur_row, cur_col) {
                    return self.eval_expr(wb, sheet_idx, cur_row, cur_col, &cell);
                }
                let vals = self.collect_range_values(wb, sheet_idx, expr, false);
                vals.into_iter().next().unwrap_or(CellValue::Empty)
            }
            Expr::Unary { op, expr } => {
                let v = self.eval_expr(wb, sheet_idx, cur_row, cur_col, expr);
                eval_unary(*op, &v)
            }
            Expr::Binary { op, left, right } => {
                let lv = self.eval_expr(wb, sheet_idx, cur_row, cur_col, left);
                if let CellValue::Error(e) = lv {
                    return CellValue::Error(e);
                }
                let rv = self.eval_expr(wb, sheet_idx, cur_row, cur_col, right);
                if let CellValue::Error(e) = rv {
                    return CellValue::Error(e);
                }
                eval_binary(*op, lv, rv)
            }
            Expr::Call { name, args } => {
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
            Expr::RangeRef { .. } => (
                self.collect_range_values(wb, sheet_idx, expr, include_empty),
                true,
            ),
            Expr::CellRef { .. } => (
                vec![self.eval_expr(wb, sheet_idx, cur_row, cur_col, expr)],
                true,
            ),
            Expr::Name(name) => {
                let (scope, def) = wb.resolve_name(sheet_idx, name).unzip();
                let scope = scope.unwrap_or(0);
                let target = def
                    .and_then(|def| parse_formula(def, self.limits.max_depth).ok())
                    .map(|mut sub| {
                        tables::resolve(wb, (scope, cur_row, cur_col), &mut sub);
                        sub
                    })
                    .filter(|sub| matches!(sub, Expr::RangeRef { .. } | Expr::CellRef { .. }));
                match target {
                    Some(sub @ Expr::RangeRef { .. }) => (
                        self.collect_range_values(wb, scope, &sub, include_empty),
                        true,
                    ),
                    Some(sub) => (
                        vec![self.eval_expr(wb, scope, cur_row, cur_col, &sub)],
                        true,
                    ),
                    None => (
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
                    CellValue::Number(n) => out.push(*n),
                    CellValue::Bool(b) if !by_ref => out.push(if *b { 1.0 } else { 0.0 }),
                    CellValue::Text(_) | CellValue::RichText(_) if !by_ref => {
                        match coerce_number(v) {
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
            Some(name) => match wb.sheet_index_by_name(name) {
                Some(idx) => idx,
                None => return vec![CellValue::Error(CellError::Ref)],
            },
            None => sheet_idx,
        };
        let Some(sh) = wb.sheets.get(s_idx) else {
            return vec![CellValue::Error(CellError::Ref)];
        };

        let mut out = Vec::new();
        if self.range_has_limited(s_idx, *start_row, *start_col, *end_row, *end_col) {
            self.limit_hit = true;
        }
        if !include_empty {
            for (&(r, c), cell) in sh.cells.range((*start_row, 0)..=(*end_row, u32::MAX)) {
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
                    if self.limit_coords.contains(&(s_idx, r, c)) {
                        self.limit_hit = true;
                    }
                    out.push(cell.value.clone());
                }
            }
        } else {
            let (end_row, end_col) = &used_end(wb, *end_row, *end_col);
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
                    if self.limit_coords.contains(&(s_idx, r, c)) {
                        self.limit_hit = true;
                    }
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

    /// The totals of a function with one range for its argument.
    fn range_totals(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        args: &[Expr],
    ) -> Option<RangeTotals> {
        let [arg @ Expr::RangeRef { .. }] = args else {
            return None;
        };
        let key = self.resolve_range_bounds(wb, sheet_idx, arg)?;
        if let Some(totals) = self.totals.as_ref()?.get(&key) {
            return Some(*totals);
        }
        let values = self.collect_range_values(wb, sheet_idx, arg, false);
        let numbers: Vec<f64> = values
            .iter()
            .filter_map(|v| match v {
                CellValue::Number(n) => Some(*n),
                _ => None,
            })
            .collect();
        let totals = RangeTotals {
            error: values.iter().find_map(|v| match v {
                CellValue::Error(e) => Some(*e),
                _ => None,
            }),
            sum: numbers.iter().sum(),
            numbers: numbers.len(),
            filled: values.iter().filter(|v| !v.is_empty()).count(),
            min: numbers.iter().copied().reduce(f64::min),
            max: numbers.iter().copied().reduce(f64::max),
        };
        // A limit has to be met again by each formula that reads the range.
        if !self.limit_hit {
            if let Some(known) = &mut self.totals {
                known.insert(key, totals);
            }
        }
        Some(totals)
    }

    fn resolve_range_bounds(
        &self,
        wb: &Workbook,
        sheet_idx: usize,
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
                    Some(name) => wb.sheet_index_by_name(name)?,
                    None => sheet_idx,
                };
                Some((s, *start_row, *start_col, *end_row, *end_col))
            }
            Expr::CellRef { sheet, row, col } => {
                let s = match sheet {
                    Some(name) => wb.sheet_index_by_name(name)?,
                    None => sheet_idx,
                };
                Some((s, *row, *col, *row, *col))
            }
            Expr::Spilled(cell) => {
                let (s, row, col, _, _) = self.resolve_range_bounds(wb, sheet_idx, cell)?;
                let cell = wb.sheets.get(s)?.get_cell(row, col)?;
                cell.spill.as_ref()?;
                let (end_row, end_col) = cell
                    .array_range
                    .map_or((row, col), |range| (range.end_row, range.end_col));
                Some((s, row, col, end_row, end_col))
            }
            _ => None,
        }
    }

    fn subtotal(
        &mut self,
        wb: &Workbook,
        index: usize,
        row: u32,
        col: u32,
        args: &[Expr],
    ) -> CellValue {
        let Some((code, refs)) = args.split_first() else {
            return CellValue::Error(CellError::Value);
        };
        let CellValue::Number(code) = self.eval_expr(wb, index, row, col, code) else {
            return CellValue::Error(CellError::Value);
        };
        if refs.is_empty()
            || code.fract() != 0.
            || !((1.0..=11.).contains(&code) || (101.0..=111.).contains(&code))
        {
            return CellValue::Error(CellError::Value);
        }
        let op = code as u32 % 100;
        let mut n = 0usize;
        let mut nonempty = 0usize;
        let (mut sum, mut mean, mut m2, mut product) = (0., 0., 0., 1.);
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        for arg in refs {
            let bounds = match arg {
                Expr::CellRef { .. } | Expr::RangeRef { .. } => {
                    self.resolve_range_bounds(wb, index, arg)
                }
                // Keep Excel's cached value for an unresolved structured source.
                Expr::StructuredRef(_) => {
                    self.unsupported = true;
                    return CellValue::Error(CellError::Ref);
                }
                _ => {
                    self.unsupported = true;
                    return CellValue::Error(CellError::Value);
                }
            };
            let Some((si, r1, c1, r2, c2)) = bounds else {
                return CellValue::Error(CellError::Ref);
            };
            let sh = &wb.sheets[si];
            for (&(r, c), cell) in sh.cells.range((r1.min(r2), 0)..=(r1.max(r2), u32::MAX)) {
                if let Some(e) = self.tick() {
                    return CellValue::Error(e);
                }
                if !(c1.min(c2)..=c1.max(c2)).contains(&c)
                    || sh.skip_row(r, code > 100.)
                    || cell.formula.as_ref().is_some_and(|f| {
                        f.trim_start()
                            .get(..9)
                            .is_some_and(|v| v.eq_ignore_ascii_case("SUBTOTAL("))
                    })
                {
                    continue;
                }
                if !cell.value.is_empty() {
                    nonempty += 1;
                }
                if nonempty > self.limits.max_range_elements {
                    return CellValue::Error(self.hit_limit());
                }
                if let CellValue::Error(e) = cell.value {
                    if op != 2 && op != 3 {
                        return CellValue::Error(e);
                    }
                }
                if let CellValue::Number(v) = cell.value {
                    n += 1;
                    sum += v;
                    product *= v;
                    min = min.min(v);
                    max = max.max(v);
                    let delta = v - mean;
                    mean += delta / n as f64;
                    m2 += delta * (v - mean);
                }
            }
        }
        let value = match op {
            2 => n as f64,
            3 => nonempty as f64,
            9 => sum,
            1 | 7 | 8 | 10 | 11 if n == 0 => return CellValue::Error(CellError::Div0),
            7 | 10 if n < 2 => return CellValue::Error(CellError::Div0),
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
            _ => return CellValue::Error(CellError::Value),
        };
        if value.is_finite() {
            CellValue::Number(value)
        } else {
            CellValue::Error(CellError::Num)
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
        if matches!(name, "SUM" | "AVERAGE" | "MIN" | "MAX" | "COUNT" | "COUNTA") {
            if let Some(totals) = self.range_totals(wb, sheet_idx, args) {
                let number = match (name, totals.error) {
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
        match name {
            "SUBTOTAL" => self.subtotal(wb, sheet_idx, cur_row, cur_col, args),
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
                    for v in self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, arg, false) {
                        if matches!(v, CellValue::Number(_)) {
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
                        if !v.is_empty() {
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
                let Some((s, r1, c1, r2, c2)) = self.resolve_range_bounds(wb, sheet_idx, &args[0])
                else {
                    return CellValue::Error(CellError::Value);
                };
                let total = (r2.saturating_sub(r1).saturating_add(1)) as u64
                    * (c2.saturating_sub(c1).saturating_add(1)) as u64;
                let mut non_empty = 0u64;
                let mut scanned = 0usize;
                if self.range_has_limited(s, r1, c1, r2, c2) {
                    self.limit_hit = true;
                }
                if let Some(sh) = wb.sheets.get(s) {
                    for (&(r, c), cell) in sh.cells.range((r1, 0)..=(r2, u32::MAX)) {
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
                        if self.limit_coords.contains(&(s, r, c)) {
                            self.limit_hit = true;
                        }
                        if !cell.value.is_empty() {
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
                if let Some((s, r1, c1, r2, c2)) =
                    self.resolve_range_bounds(wb, sheet_idx, &args[0])
                {
                    // Only the cells that exist are visited: the ones that do not are
                    // counted as area minus stored cells, like COUNTBLANK, so a criterion
                    // that matches blanks works on a whole column without walking it.
                    let area = (r2.saturating_sub(r1).saturating_add(1)) as u64
                        * (c2.saturating_sub(c1).saturating_add(1)) as u64;
                    let mut stored = 0u64;
                    let mut hits = 0u64;
                    let circular_value = CellValue::Error(CellError::Circular);
                    if self.range_has_limited(s, r1, c1, r2, c2) {
                        self.limit_hit = true;
                    }
                    if let Some(sh) = wb.sheets.get(s) {
                        for (&(r, c), cell) in sh.cells.range((r1, 0)..=(r2, u32::MAX)) {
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
                            if self.limit_coords.contains(&(s, r, c)) {
                                self.limit_hit = true;
                            }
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
                let Some((cs, cr1, cc1, cr2, cc2)) =
                    self.resolve_range_bounds(wb, sheet_idx, &args[0])
                else {
                    return CellValue::Error(CellError::Value);
                };
                let (ss, sr1, sc1) = if args.len() == 3 {
                    match self.resolve_range_bounds(wb, sheet_idx, &args[2]) {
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
                if self.range_has_limited(cs, cr1, cc1, cr2, cc2) {
                    self.limit_hit = true;
                }
                if let (Some(c_sheet), Some(s_sheet)) = (wb.sheets.get(cs), wb.sheets.get(ss)) {
                    let mut sum_limits: Vec<(u32, u32)> = Vec::new();
                    if !self.limit_coords.is_empty() && sr1 <= sum_r2 && sc1 <= sum_c2 {
                        let allowance = self.work_allowance();
                        let mut limit_scanned = 0u64;
                        let mut limit_exhausted = false;
                        for &(_, lr, lc) in self
                            .limit_coords
                            .range((ss, sr1, sc1)..=(ss, sum_r2, sum_c2))
                        {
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
                            Ok(true) => {
                                self.limit_hit = true;
                                break;
                            }
                            Ok(false) => {}
                            Err(e) => return CellValue::Error(e),
                        }
                    }
                    if empty_matches {
                        // The criteria cells that match are then mostly cells that do
                        // not exist, so the walk is over the stored cells of the sum
                        // range instead: only a number stored there can add to the
                        // result, whatever the size of the criteria range.
                        let empty = CellValue::Empty;
                        let sr2 = sr1.saturating_add(cr2.saturating_sub(cr1));
                        let sc2 = sc1.saturating_add(cc2.saturating_sub(cc1));
                        for (&(r, c), cell) in s_sheet.cells.range((sr1, 0)..=(sr2, u32::MAX)) {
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
                            let CellValue::Number(n) = cell.value else {
                                continue;
                            };
                            let crit_r = cr1.saturating_add(r - sr1);
                            let crit_c = cc1.saturating_add(c - sc1);
                            let crit_value = c_sheet
                                .get_cell(crit_r, crit_c)
                                .map(|x| &x.value)
                                .unwrap_or(&empty);
                            match self.criteria_matches(&crit, crit_value) {
                                Ok(true) => {
                                    sum += n;
                                    count += 1;
                                }
                                Ok(false) => {}
                                Err(e) => return CellValue::Error(e),
                            }
                        }
                    } else {
                        for (&(r, c), cell) in c_sheet.cells.range((cr1, 0)..=(cr2, u32::MAX)) {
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
                            if self.limit_coords.contains(&(cs, r, c)) {
                                self.limit_hit = true;
                            }
                            let hit = match self.criteria_matches(&crit, &cell.value) {
                                Ok(hit) => hit,
                                Err(e) => return CellValue::Error(e),
                            };
                            if hit {
                                let target_r = sr1.saturating_add(r.saturating_sub(cr1));
                                let target_c = sc1.saturating_add(c.saturating_sub(cc1));
                                if self.limit_coords.contains(&(ss, target_r, target_c)) {
                                    self.limit_hit = true;
                                }
                                if let Some(CellValue::Number(n)) =
                                    s_sheet.get_cell(target_r, target_c).map(|x| &x.value)
                                {
                                    sum += n;
                                    count += 1;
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
            "SUMPRODUCT" => {
                if args.is_empty() {
                    return CellValue::Error(CellError::Value);
                }
                let mut arrays: Vec<Vec<CellValue>> = Vec::with_capacity(args.len());
                for a in args {
                    arrays.push(match a {
                        // It works with blocks without being told to, in every Excel.
                        Expr::Unary { .. } | Expr::Binary { .. } | Expr::Call { .. } => {
                            self.grid(wb, (sheet_idx, cur_row, cur_col), a).cells
                        }
                        _ => self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, a, true),
                    });
                }
                let len = arrays[0].len();
                if arrays.iter().any(|a| a.len() != len) {
                    return CellValue::Error(CellError::Value);
                }
                let mut total = 0.0;
                for idx in 0..len {
                    let mut p = 1.0;
                    for arr in &arrays {
                        match &arr[idx] {
                            CellValue::Error(e) => return CellValue::Error(*e),
                            CellValue::Number(n) => p *= n,
                            _ => p *= 0.0,
                        }
                    }
                    total += p;
                }
                CellValue::Number(total)
            }

            // === Math ===
            "ABS" => self.unary_num(wb, sheet_idx, cur_row, cur_col, args, f64::abs),
            "INT" => self.unary_num(wb, sheet_idx, cur_row, cur_col, args, f64::floor),
            "SQRT" => {
                let Some(n) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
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
                let Some(n) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
                };
                if n <= 0.0 {
                    CellValue::Error(CellError::Num)
                } else {
                    CellValue::Number(n.ln())
                }
            }
            "LOG10" => {
                let Some(n) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
                };
                if n <= 0.0 {
                    CellValue::Error(CellError::Num)
                } else {
                    CellValue::Number(n.log10())
                }
            }
            "LOG" => {
                let Some(n) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
                };
                let base = if args.len() >= 2 {
                    match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1) {
                        Some(b) => b,
                        None => return CellValue::Error(CellError::Value),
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
                let Some(n) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
                };
                let digits = if args.len() >= 2 {
                    match self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1) {
                        Some(d) => d.trunc() as i32,
                        None => return CellValue::Error(CellError::Value),
                    }
                } else {
                    0
                };
                let factor = 10f64.powi(digits.clamp(-15, 15));
                // Excel rounds the decimal value it displays (15 significant digits), not
                // the binary one: 1.005 * 100 is 100.49999999999999 in binary and must
                // still round up to 101.
                let scaled = snap_to_15_significant_digits(n * factor);
                let res = match name {
                    "ROUND" => scaled.round() / factor,
                    "ROUNDUP" => {
                        if scaled >= 0.0 {
                            scaled.ceil() / factor
                        } else {
                            scaled.floor() / factor
                        }
                    }
                    _ => scaled.trunc() / factor,
                };
                CellValue::Number(res)
            }
            "MOD" => {
                let (Some(n), Some(d)) = (
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0),
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1),
                ) else {
                    return CellValue::Error(CellError::Value);
                };
                if d == 0.0 {
                    CellValue::Error(CellError::Div0)
                } else {
                    CellValue::Number(n - d * (n / d).floor())
                }
            }
            "POWER" => {
                let (Some(a), Some(b)) = (
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0),
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1),
                ) else {
                    return CellValue::Error(CellError::Value);
                };
                let r = a.powf(b);
                if r.is_finite() {
                    CellValue::Number(r)
                } else {
                    CellValue::Error(CellError::Num)
                }
            }
            "CEILING" | "FLOOR" => {
                let (Some(n), Some(sig)) = (
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0),
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1),
                ) else {
                    return CellValue::Error(CellError::Value);
                };
                if sig == 0.0 {
                    return CellValue::Number(0.0);
                }
                let res = if name == "CEILING" {
                    (n / sig).ceil() * sig
                } else {
                    (n / sig).floor() * sig
                };
                CellValue::Number(res)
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
            "LEN" => {
                let s = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                CellValue::Number(s.chars().count() as f64)
            }
            "LEFT" => {
                let s = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                let n = self
                    .eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1)
                    .unwrap_or(1.0)
                    .max(0.0) as usize;
                bounded_text(s.chars().take(n).collect())
            }
            "RIGHT" => {
                let s = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                let n = self
                    .eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1)
                    .unwrap_or(1.0)
                    .max(0.0) as usize;
                let chars: Vec<char> = s.chars().collect();
                let start = chars.len().saturating_sub(n);
                bounded_text(chars[start..].iter().collect())
            }
            "MID" => {
                let s = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                let start1 = self
                    .eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1)
                    .unwrap_or(1.0) as i64;
                let count = self
                    .eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 2)
                    .unwrap_or(0.0) as i64;
                if start1 < 1 || count < 0 {
                    return CellValue::Error(CellError::Value);
                }
                bounded_text(
                    s.chars()
                        .skip((start1 - 1) as usize)
                        .take(count as usize)
                        .collect(),
                )
            }
            "TRIM" => {
                let s = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                let collapsed: Vec<&str> = s.split_whitespace().collect();
                bounded_text(collapsed.join(" "))
            }
            "UPPER" => {
                let s = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                bounded_text(s.to_uppercase())
            }
            "LOWER" => {
                let s = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                bounded_text(s.to_lowercase())
            }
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
                let delim = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                let delim_chars = delim.chars().count();
                let ignore_empty =
                    coerce_bool(&self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[1]))
                        .unwrap_or(true);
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
            "REPT" => {
                if args.len() != 2 {
                    return CellValue::Error(CellError::Value);
                }
                let s = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                let Some(n) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1) else {
                    return CellValue::Error(CellError::Value);
                };
                if n < 0.0 || !n.is_finite() {
                    return CellValue::Error(CellError::Value);
                }
                let count = n.trunc() as usize;
                if s.chars().count().saturating_mul(count) > MAX_CELL_TEXT_CHARS {
                    return CellValue::Error(CellError::Value);
                }
                CellValue::Text(Arc::from(s.repeat(count)))
            }
            "FIND" | "SEARCH" => {
                if args.len() < 2 {
                    return CellValue::Error(CellError::Value);
                }
                let needle = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                let hay = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 1);
                let start1 = self
                    .eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 2)
                    .unwrap_or(1.0)
                    .max(1.0) as usize;
                let hay_tail: String = hay.chars().skip(start1 - 1).collect();
                let pos = if name == "SEARCH" {
                    hay_tail
                        .to_lowercase()
                        .find(&needle.to_lowercase())
                        .map(|byte_idx| hay_tail[..byte_idx].chars().count())
                } else {
                    hay_tail
                        .find(&needle)
                        .map(|byte_idx| hay_tail[..byte_idx].chars().count())
                };
                match pos {
                    Some(offset) => CellValue::Number((start1 + offset) as f64),
                    None => CellValue::Error(CellError::Value),
                }
            }
            "SUBSTITUTE" => {
                if args.len() < 3 {
                    return CellValue::Error(CellError::Value);
                }
                let text = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                let old = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 1);
                let new_s = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 2);
                if old.is_empty() {
                    return bounded_text(text);
                }
                let matches = text.matches(&old).count();
                let est = text
                    .chars()
                    .count()
                    .saturating_sub(matches.saturating_mul(old.chars().count()))
                    .saturating_add(matches.saturating_mul(new_s.chars().count()));
                if est > MAX_CELL_TEXT_CHARS {
                    return CellValue::Error(CellError::Value);
                }
                bounded_text(text.replace(&old, &new_s))
            }
            "VALUE" => {
                let s = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                match s.trim().replace(',', "").parse::<f64>() {
                    Ok(n) if n.is_finite() => CellValue::Number(n),
                    _ => CellValue::Error(CellError::Value),
                }
            }
            "TEXT" => {
                if args.len() != 2 {
                    return CellValue::Error(CellError::Value);
                }
                let v = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[0]);
                let fmt = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 1);
                bounded_text(numfmt::format_value(&v, Some(&fmt), wb.date_1904).text)
            }
            "EXACT" => {
                if args.len() != 2 {
                    return CellValue::Error(CellError::Value);
                }
                let a = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 0);
                let b = self.eval_text_arg(wb, sheet_idx, cur_row, cur_col, args, 1);
                CellValue::Bool(a == b)
            }

            // === Lookup & Reference ===
            "VLOOKUP" => {
                if args.len() < 3 {
                    return CellValue::Error(CellError::Value);
                }
                let lookup = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[0]);
                let Some((s, r1, c1, r2, c2)) = self.resolve_range_bounds(wb, sheet_idx, &args[1])
                else {
                    return CellValue::Error(CellError::Ref);
                };
                let Some(col_idx_1) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 2)
                else {
                    return CellValue::Error(CellError::Value);
                };
                let col_idx = col_idx_1.trunc() as i64;
                if col_idx < 1 || (c1.saturating_add(col_idx as u32 - 1)) > c2 {
                    return CellValue::Error(CellError::Ref);
                }
                let approx = if args.len() >= 4 {
                    coerce_bool(&self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[3]))
                        .unwrap_or(true)
                } else {
                    true
                };
                let Some(sh) = wb.sheets.get(s) else {
                    return CellValue::Error(CellError::Ref);
                };
                let target_col = c1.saturating_add(col_idx as u32 - 1);
                let mut best_row: Option<u32> = None;
                for r in r1..=used_end(wb, r2, c2).0 {
                    if let Some(err) = self.tick() {
                        return CellValue::Error(err);
                    }
                    if self.limit_coords.contains(&(s, r, c1)) {
                        self.limit_hit = true;
                    }
                    let key = sh
                        .get_cell(r, c1)
                        .map(|c| c.value.clone())
                        .unwrap_or(CellValue::Empty);
                    if values_equal(&key, &lookup) {
                        best_row = Some(r);
                        break;
                    }
                    if approx && compare_same_type(&key, &lookup).is_some_and(|ord| ord <= 0) {
                        best_row = Some(r);
                    }
                }
                match best_row {
                    Some(r) => {
                        if self.limit_coords.contains(&(s, r, target_col)) {
                            self.limit_hit = true;
                        }
                        sh.get_cell(r, target_col)
                            .map(|c| c.value.clone())
                            .unwrap_or(CellValue::Empty)
                    }
                    None => CellValue::Error(CellError::Na),
                }
            }
            "FILTER" | "SORT" | "SORTBY" | "UNIQUE" | "SEQUENCE" | "RANDARRAY" | "TRANSPOSE"
            | "XLOOKUP" | "XMATCH" => {
                self.first_of_call(wb, (sheet_idx, cur_row, cur_col), name, args)
            }
            "LET" => match self.without_names(wb, (sheet_idx, cur_row, cur_col), args) {
                Ok(expr) => self.eval_expr(wb, sheet_idx, cur_row, cur_col, &expr),
                Err(error) => CellValue::Error(error),
            },
            "SINGLE" => match args {
                [arg @ Expr::RangeRef { .. }] => {
                    let Some((s, r1, c1, r2, c2)) = self.resolve_range_bounds(wb, sheet_idx, arg)
                    else {
                        return CellValue::Error(CellError::Ref);
                    };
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
            "INDEX" => {
                if args.len() < 2 {
                    return CellValue::Error(CellError::Value);
                }
                if has_blocks(&args[0]) {
                    return self.first_of_call(wb, (sheet_idx, cur_row, cur_col), name, args);
                }
                let Some((s, r1, c1, r2, c2)) = self.resolve_range_bounds(wb, sheet_idx, &args[0])
                else {
                    return CellValue::Error(CellError::Ref);
                };
                let r_off = self
                    .eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1)
                    .unwrap_or(1.0)
                    .trunc() as i64;
                let c_off = self
                    .eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 2)
                    .unwrap_or(1.0)
                    .trunc() as i64;
                if r_off < 1 || c_off < 1 {
                    return CellValue::Error(CellError::Value);
                }
                let tr = r1.saturating_add(r_off as u32 - 1);
                let tc = c1.saturating_add(c_off as u32 - 1);
                if tr > r2 || tc > c2 {
                    return CellValue::Error(CellError::Ref);
                }
                if self.limit_coords.contains(&(s, tr, tc)) {
                    self.limit_hit = true;
                }
                wb.sheets
                    .get(s)
                    .and_then(|sh| sh.get_cell(tr, tc))
                    .map(|c| c.value.clone())
                    .unwrap_or(CellValue::Empty)
            }
            "MATCH" => {
                if args.len() < 2 {
                    return CellValue::Error(CellError::Value);
                }
                let lookup = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[0]);
                let vals = self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, &args[1], true);
                let match_type = self
                    .eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 2)
                    .unwrap_or(1.0)
                    .trunc() as i32;
                if match_type == 0 {
                    for (idx, v) in vals.iter().enumerate() {
                        if values_equal(v, &lookup) {
                            return CellValue::Number((idx + 1) as f64);
                        }
                    }
                    CellValue::Error(CellError::Na)
                } else {
                    let mut best: Option<usize> = None;
                    for (idx, v) in vals.iter().enumerate() {
                        if let Some(ord) = compare_same_type(v, &lookup) {
                            if (match_type > 0 && ord <= 0) || (match_type < 0 && ord >= 0) {
                                best = Some(idx + 1);
                            }
                        }
                    }
                    match best {
                        Some(pos) => CellValue::Number(pos as f64),
                        None => CellValue::Error(CellError::Na),
                    }
                }
            }
            "CHOOSE" => {
                if args.len() < 2 {
                    return CellValue::Error(CellError::Value);
                }
                let Some(idx) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
                };
                let i = idx.trunc() as usize;
                if i == 0 || i >= args.len() {
                    CellValue::Error(CellError::Value)
                } else {
                    self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[i])
                }
            }
            "ROW" => {
                if args.is_empty() {
                    CellValue::Number((cur_row + 1) as f64)
                } else if let Some((_, r1, _, _, _)) =
                    self.resolve_range_bounds(wb, sheet_idx, &args[0])
                {
                    CellValue::Number((r1 + 1) as f64)
                } else {
                    CellValue::Error(CellError::Ref)
                }
            }
            "COLUMN" => {
                if args.is_empty() {
                    CellValue::Number((cur_col + 1) as f64)
                } else if let Some((_, _, c1, _, _)) =
                    self.resolve_range_bounds(wb, sheet_idx, &args[0])
                {
                    CellValue::Number((c1 + 1) as f64)
                } else {
                    CellValue::Error(CellError::Ref)
                }
            }
            "ROWS" => {
                if let Some(arg) = args.first().filter(|arg| has_blocks(arg)) {
                    let grid = self.grid(wb, (sheet_idx, cur_row, cur_col), arg);
                    return match grid.cells.as_slice() {
                        [CellValue::Error(error)] => CellValue::Error(*error),
                        _ => CellValue::Number(grid.rows as f64),
                    };
                }
                if let Some((_, r1, _, r2, _)) = args
                    .first()
                    .and_then(|a| self.resolve_range_bounds(wb, sheet_idx, a))
                {
                    CellValue::Number((r2.saturating_sub(r1).saturating_add(1)) as f64)
                } else {
                    CellValue::Error(CellError::Ref)
                }
            }
            "COLUMNS" => {
                if let Some(arg) = args.first().filter(|arg| has_blocks(arg)) {
                    let grid = self.grid(wb, (sheet_idx, cur_row, cur_col), arg);
                    return match grid.cells.as_slice() {
                        [CellValue::Error(error)] => CellValue::Error(*error),
                        _ => CellValue::Number(grid.cols as f64),
                    };
                }
                if let Some((_, _, c1, _, c2)) = args
                    .first()
                    .and_then(|a| self.resolve_range_bounds(wb, sheet_idx, a))
                {
                    CellValue::Number((c2.saturating_sub(c1).saturating_add(1)) as f64)
                } else {
                    CellValue::Error(CellError::Ref)
                }
            }

            // === Information ===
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
                let (Some(y), Some(m), Some(d)) = (
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0),
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1),
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 2),
                ) else {
                    return CellValue::Error(CellError::Value);
                };
                let mut year = y.trunc() as i32;
                if (0..1900).contains(&year) {
                    year += 1900;
                }
                let Some(jan1) = NaiveDate::from_ymd_opt(year, 1, 1) else {
                    return CellValue::Error(CellError::Num);
                };
                let months_offset = m.trunc() as i32 - 1;
                let adj_y = year + months_offset.div_euclid(12);
                let adj_m = (months_offset.rem_euclid(12) + 1) as u32;
                let base = NaiveDate::from_ymd_opt(adj_y, adj_m, 1).unwrap_or(jan1);
                let Some(final_date) =
                    base.checked_add_signed(chrono::Duration::days(d.trunc() as i64 - 1))
                else {
                    return CellValue::Error(CellError::Num);
                };
                CellValue::Number(hijri::gregorian_to_excel_serial(final_date, wb.date_1904))
            }
            "YEAR" => {
                let Some(s) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
                };
                match hijri::excel_serial_to_date_parts(s, wb.date_1904) {
                    Some((y, _, _)) => CellValue::Number(y as f64),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "MONTH" => {
                let Some(s) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
                };
                match hijri::excel_serial_to_date_parts(s, wb.date_1904) {
                    Some((_, m, _)) => CellValue::Number(m as f64),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "DAY" => {
                let Some(s) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
                };
                match hijri::excel_serial_to_date_parts(s, wb.date_1904) {
                    Some((_, _, d)) => CellValue::Number(d as f64),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "DAYS" => {
                let (Some(end_s), Some(start_s)) = (
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0),
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1),
                ) else {
                    return CellValue::Error(CellError::Value);
                };
                CellValue::Number(end_s.floor() - start_s.floor())
            }
            "TODAY" | "HIJRI.TODAY" | "HIJRI_TODAY" | "NOW" => {
                let Some(now) = self.now else {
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
            "HIJRI.DATE" | "HIJRI_DATE" | "GREGORIAN.FROM.HIJRI" | "HIJRI.TO.GREGORIAN" => {
                let (Some(y), Some(m), Some(d)) = (
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0),
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1),
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 2),
                ) else {
                    return CellValue::Error(CellError::Value);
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
            "HIJRI.YEAR" | "HIJRI_YEAR" => {
                let Some(s) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
                };
                match hijri::excel_serial_to_hijri(s, wb.date_1904) {
                    Some(h) => CellValue::Number(h.year as f64),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "HIJRI.MONTH" | "HIJRI_MONTH" => {
                let Some(s) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
                };
                match hijri::excel_serial_to_hijri(s, wb.date_1904) {
                    Some(h) => CellValue::Number(h.month as f64),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "HIJRI.DAY" | "HIJRI_DAY" => {
                let Some(s) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
                };
                match hijri::excel_serial_to_hijri(s, wb.date_1904) {
                    Some(h) => CellValue::Number(h.day as f64),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "HIJRI.DAYS.IN.MONTH" | "HIJRI_DAYS_IN_MONTH" => {
                let (Some(y), Some(m)) = (
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0),
                    self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 1),
                ) else {
                    return CellValue::Error(CellError::Value);
                };
                match hijri::days_in_month(y.trunc() as i32, m.trunc().clamp(0.0, 255.0) as u8) {
                    Some(days) => CellValue::Number(days as f64),
                    None => CellValue::Error(CellError::Num),
                }
            }
            "HIJRI.MONTH.NAME" | "HIJRI_MONTH_NAME" => {
                let Some(v) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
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
            "HIJRI.TEXT" | "HIJRI_TEXT" => {
                let Some(s) = self.eval_num_arg(wb, sheet_idx, cur_row, cur_col, args, 0) else {
                    return CellValue::Error(CellError::Value);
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
                self.unsupported = true;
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
            Some(n) => CellValue::Number(f(n)),
            None => CellValue::Error(CellError::Value),
        }
    }

    fn eval_num_arg(
        &mut self,
        wb: &Workbook,
        sheet_idx: usize,
        cur_row: u32,
        cur_col: u32,
        args: &[Expr],
        idx: usize,
    ) -> Option<f64> {
        let arg = args.get(idx)?;
        let val = self.eval_expr(wb, sheet_idx, cur_row, cur_col, arg);
        coerce_number(&val).ok()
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
                self.eval_expr(wb, sheet_idx, cur_row, cur_col, a)
                    .to_plain_string()
            })
            .unwrap_or_default()
    }
}

fn coerce_number(v: &CellValue) -> std::result::Result<f64, CellError> {
    match v {
        CellValue::Empty => Ok(0.0),
        CellValue::Number(n) => Ok(*n),
        CellValue::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        CellValue::Text(s) => s.trim().parse::<f64>().map_err(|_| CellError::Value),
        CellValue::RichText(runs) => {
            let s: String = runs.iter().map(|r| r.text.as_ref()).collect();
            s.trim().parse::<f64>().map_err(|_| CellError::Value)
        }
        CellValue::Error(e) => Err(*e),
    }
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

fn eval_unary(op: UnaryOp, v: &CellValue) -> CellValue {
    if let CellValue::Error(e) = v {
        return CellValue::Error(*e);
    }
    let Ok(n) = coerce_number(v) else {
        return CellValue::Error(CellError::Value);
    };
    match op {
        UnaryOp::Neg => CellValue::Number(-n),
        UnaryOp::Pos => CellValue::Number(n),
        UnaryOp::Percent => CellValue::Number(n / 100.0),
    }
}

fn eval_binary(op: BinaryOp, lv: CellValue, rv: CellValue) -> CellValue {
    match op {
        BinaryOp::Concat => {
            let ls = lv.to_plain_string();
            let rs = rv.to_plain_string();
            if ls.chars().count().saturating_add(rs.chars().count()) > MAX_CELL_TEXT_CHARS {
                return CellValue::Error(CellError::Value);
            }
            CellValue::Text(Arc::from(format!("{ls}{rs}")))
        }
        BinaryOp::Eq => CellValue::Bool(values_equal(&lv, &rv)),
        BinaryOp::Neq => CellValue::Bool(!values_equal(&lv, &rv)),
        BinaryOp::Lt | BinaryOp::Lte | BinaryOp::Gt | BinaryOp::Gte => {
            let ord = compare_values(&lv, &rv);
            let res = match op {
                BinaryOp::Lt => ord < 0,
                BinaryOp::Lte => ord <= 0,
                BinaryOp::Gt => ord > 0,
                BinaryOp::Gte => ord >= 0,
                _ => false,
            };
            CellValue::Bool(res)
        }
        _ => {
            let (Ok(a), Ok(b)) = (coerce_number(&lv), coerce_number(&rv)) else {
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
    }
}

/// Rounds `x` to 15 significant decimal digits, the precision Excel calculates with.
fn snap_to_15_significant_digits(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    format!("{x:.14e}").parse::<f64>().unwrap_or(x)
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
enum PatternToken {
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
    },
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
                CellValue::Text(s) => s.trim().parse::<f64>().is_ok_and(|x| numbers_equal(x, *n)),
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

/// Where to stop reading a range that reaches the edge of the sheet: one after the last
/// cell of the whole workbook. Two such ranges stay the same size on any sheets.
fn used_end(wb: &Workbook, end_row: u32, end_col: u32) -> (u32, u32) {
    let end = |end: u32, limit: u32, used: fn(&crate::model::Sheet) -> u32| {
        if end + 1 < limit {
            return end;
        }
        let used = wb.sheets.iter().map(used).max().unwrap_or(0);
        end.min(used.saturating_add(1))
    };
    (
        end(end_row, MAX_EXCEL_ROWS, |sheet| sheet.max_row),
        end(end_col, MAX_EXCEL_COLS, |sheet| sheet.max_col),
    )
}

/// Whole columns or rows where one value is expected, such as `=A:A*2`: the cell in the
/// row or column of the formula.
fn same_row_or_column(expr: &Expr, cur_row: u32, cur_col: u32) -> Option<Expr> {
    let Expr::RangeRef {
        sheet,
        start_row,
        start_col,
        end_row,
        end_col,
    } = expr
    else {
        return None;
    };
    let (row, col, one) = if (*start_row, *end_row) == (0, MAX_EXCEL_ROWS - 1) {
        (cur_row, *start_col, start_col == end_col)
    } else if (*start_col, *end_col) == (0, MAX_EXCEL_COLS - 1) {
        (*start_row, cur_col, start_row == end_row)
    } else {
        return None;
    };
    if !one {
        return Some(Expr::Error(CellError::Value));
    }
    Some(Expr::CellRef {
        sheet: sheet.clone(),
        row,
        col,
    })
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
        Expr::Binary { op, left, right } => Expr::Binary {
            op: *op,
            left: Box::new(project_array_expr(left, dr, dc)),
            right: Box::new(project_array_expr(right, dr, dc)),
        },
        // Keep RangeRef arguments intact inside aggregate/lookup function calls (e.g. SUM(A1:A2)).
        other => other.clone(),
    }
}
