use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDate};
use tracing::{debug, warn};

use crate::error::Result;
use crate::formula::ast::{BinaryOp, CellCoord, DependencyGraph, Expr, UnaryOp};
use crate::formula::parser::parse_formula;
use crate::hijri::{self, HijriDate, HijriLang};
use crate::model::{Cell, CellError, CellValue, Workbook, MAX_CELL_TEXT_CHARS};
use crate::numfmt;

/// Strict safety bounds for formula evaluation on untrusted spreadsheets.
#[derive(Debug, Clone)]
pub struct EvalLimits {
    /// Maximum AST/call/graph evaluation steps across a recalculation run.
    pub max_steps: usize,
    /// Maximum AST & call recursion depth.
    pub max_depth: usize,
    /// Wall-clock deadline for recalculating a workbook.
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
#[derive(Debug, Clone, Default)]
pub struct RecalcReport {
    pub evaluated_cells: usize,
    pub circular_cells: usize,
    pub steps_used: usize,
    pub timed_out: bool,
}

/// Evaluates and updates formula cells in `wb` in dependency order.
///
/// - Opt-in (loading stays cache-first).
/// - Dependency graph construction and evaluation both run under [`EvalLimits`].
/// - Circular references are marked `#CIRC!`.
/// - External workbook references are inert and evaluate to `#REF!`.
/// - Budget exhaustion (`#LIMIT!`) **never overwrites an existing cached value**.
#[tracing::instrument(skip(wb, limits), fields(sheets = wb.sheets.len()))]
pub fn recalculate_workbook(wb: &mut Workbook, limits: &EvalLimits) -> Result<RecalcReport> {
    let start = Instant::now();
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
                    Ok(expr) => {
                        parsed.insert((s_idx, r, c), expr);
                    }
                    Err(e) => {
                        warn!(sheet = s_idx, row = r, col = c, error = %e, "formula parse error");
                        parse_errors.push(((s_idx, r, c), CellError::Value));
                    }
                }
            }
        }
    }

    for ((s, r, c), err) in parse_errors {
        if let Some(cell) = wb.sheets.get_mut(s).and_then(|sh| sh.get_cell_mut(r, c)) {
            if cell.value.is_empty() {
                cell.value = CellValue::Error(err);
            }
        }
    }

    let (graph, graph_steps, graph_timed_out) = DependencyGraph::build_budgeted(
        wb,
        &parsed,
        start,
        limits.max_duration,
        limits.max_steps,
    );
    if graph_timed_out {
        let report = RecalcReport {
            evaluated_cells: 0,
            circular_cells: 0,
            steps_used: graph_steps,
            timed_out: true,
        };
        warn!(?report, "dependency graph exceeded budget; preserving cached values");
        return Ok(report);
    }

    let nodes: Vec<CellCoord> = parsed.keys().copied().collect();
    let (order, circular) = graph.topo_sort(&nodes);

    for &(s, r, c) in &circular {
        if let Some(cell) = wb.sheets.get_mut(s).and_then(|sh| sh.get_cell_mut(r, c)) {
            cell.value = CellValue::Error(CellError::Circular);
        }
    }

    let mut ctx = EvalCtx {
        limits,
        start,
        steps: graph_steps,
        depth: 0,
        timed_out: false,
        circular: &circular,
    };

    let mut evaluated = 0usize;
    for coord in order {
        if ctx.is_exhausted() {
            ctx.timed_out = true;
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
        let val = ctx.eval_expr(wb, coord.0, coord.1, coord.2, expr);
        if let Some(cell) = wb
            .sheets
            .get_mut(coord.0)
            .and_then(|sh| sh.get_cell_mut(coord.1, coord.2))
        {
            if matches!(val, CellValue::Error(CellError::Limit)) && !cell.value.is_empty() {
                // Keep valid cached value when evaluation budget runs out.
                continue;
            }
            cell.value = val;
        }
        evaluated += 1;
    }

    // Populate CSE/legacy array-formula follower cells within array_range when
    // the range is bounded and within evaluation limits.
    for ((s, ar_r, ar_c), range, formula) in array_anchors {
        if ctx.is_exhausted() {
            break;
        }
        let rows = range.end_row.saturating_sub(range.start_row).saturating_add(1) as usize;
        let cols = range.end_col.saturating_sub(range.start_col).saturating_add(1) as usize;
        if rows.saturating_mul(cols) > 4096 {
            continue;
        }
        let Ok(base_expr) = parse_formula(&formula, limits.max_depth) else {
            continue;
        };
        for r in range.start_row..=range.end_row {
            for c in range.start_col..=range.end_col {
                if ctx.is_exhausted() {
                    break;
                }
                let dr = r.saturating_sub(range.start_row);
                let dc = c.saturating_sub(range.start_col);
                if !(r == ar_r && c == ar_c) {
                    let already_has_formula = wb
                        .sheets
                        .get(s)
                        .and_then(|sh| sh.get_cell(r, c))
                        .is_some_and(|cell| cell.formula.is_some());
                    if already_has_formula {
                        continue;
                    }
                }
                let elem_expr = project_array_expr(&base_expr, dr, dc);
                let val = ctx.eval_expr(wb, s, r, c, &elem_expr);
                if let Some(sh) = wb.sheets.get_mut(s) {
                    if let Some(existing) = sh.get_cell_mut(r, c) {
                        if !matches!(val, CellValue::Error(CellError::Limit))
                            || existing.value.is_empty()
                        {
                            existing.value = val;
                        }
                    } else if !matches!(val, CellValue::Error(CellError::Limit)) {
                        sh.set_cell(
                            r,
                            c,
                            Cell {
                                value: val,
                                ..Default::default()
                            },
                        );
                    }
                }
                if !(r == ar_r && c == ar_c) {
                    evaluated += 1;
                }
            }
        }
    }

    let report = RecalcReport {
        evaluated_cells: evaluated,
        circular_cells: circular.len(),
        steps_used: ctx.steps,
        timed_out: ctx.timed_out,
    };
    debug!(?report, "recalculated workbook");
    Ok(report)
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
    let expr = match parse_formula(formula, limits.max_depth) {
        Ok(e) => e,
        Err(_) => return CellValue::Error(CellError::Value),
    };
    let empty = HashSet::new();
    let mut ctx = EvalCtx {
        limits,
        start: Instant::now(),
        steps: 0,
        depth: 0,
        timed_out: false,
        circular: &empty,
    };
    ctx.eval_expr(wb, sheet_idx, row, col, &expr)
}

fn bounded_text(s: String) -> CellValue {
    if s.chars().count() > MAX_CELL_TEXT_CHARS {
        CellValue::Error(CellError::Value)
    } else {
        CellValue::Text(Arc::from(s))
    }
}

struct EvalCtx<'a> {
    limits: &'a EvalLimits,
    start: Instant,
    steps: usize,
    depth: usize,
    timed_out: bool,
    circular: &'a HashSet<CellCoord>,
}

impl<'a> EvalCtx<'a> {
    fn tick(&mut self) -> Option<CellError> {
        self.steps += 1;
        if self.steps > self.limits.max_steps {
            self.timed_out = true;
            return Some(CellError::Limit);
        }
        if self.steps % 512 == 0 && self.start.elapsed() > self.limits.max_duration {
            self.timed_out = true;
            return Some(CellError::Limit);
        }
        None
    }

    fn is_exhausted(&self) -> bool {
        self.timed_out
            || self.steps > self.limits.max_steps
            || self.start.elapsed() > self.limits.max_duration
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
            return CellValue::Error(CellError::Limit);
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
            Expr::Name(name) => {
                if let Some(def) = wb.defined_names.get(name) {
                    match parse_formula(def, self.limits.max_depth) {
                        Ok(sub) => self.eval_expr(wb, sheet_idx, cur_row, cur_col, &sub),
                        Err(_) => CellValue::Error(CellError::Name),
                    }
                } else {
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
                wb.sheets
                    .get(s_idx)
                    .and_then(|s| s.get_cell(*row, *col))
                    .map(|c| c.value.clone())
                    .unwrap_or(CellValue::Empty)
            }
            Expr::RangeRef { .. } => {
                let vals = self.collect_range_values(wb, sheet_idx, expr, false);
                vals.into_iter().next().unwrap_or(CellValue::Empty)
            }
            Expr::Unary { op, expr } => {
                let v = self.eval_expr(wb, sheet_idx, cur_row, cur_col, expr);
                if let CellValue::Error(e) = v {
                    return CellValue::Error(e);
                }
                let Ok(n) = coerce_number(&v) else {
                    return CellValue::Error(CellError::Value);
                };
                match op {
                    UnaryOp::Neg => CellValue::Number(-n),
                    UnaryOp::Pos => CellValue::Number(n),
                    UnaryOp::Percent => CellValue::Number(n / 100.0),
                }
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
        if matches!(expr, Expr::RangeRef { .. }) {
            self.collect_range_values(wb, sheet_idx, expr, include_empty)
        } else {
            vec![self.eval_expr(wb, sheet_idx, cur_row, cur_col, expr)]
        }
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
        if !include_empty {
            for (&(r, c), cell) in sh.cells.range((*start_row, 0)..=(*end_row, u32::MAX)) {
                if c >= *start_col && c <= *end_col {
                    if let Some(err) = self.tick() {
                        return vec![CellValue::Error(err)];
                    }
                    if out.len() >= self.limits.max_range_elements {
                        return vec![CellValue::Error(CellError::Limit)];
                    }
                    if self.circular.contains(&(s_idx, r, c)) {
                        out.push(CellValue::Error(CellError::Circular));
                    } else {
                        out.push(cell.value.clone());
                    }
                }
            }
        } else {
            let rows = (end_row.saturating_sub(*start_row)).saturating_add(1) as usize;
            let cols = (end_col.saturating_sub(*start_col)).saturating_add(1) as usize;
            if rows.saturating_mul(cols) > self.limits.max_range_elements {
                return vec![CellValue::Error(CellError::Limit)];
            }
            for r in *start_row..=*end_row {
                for c in *start_col..=*end_col {
                    if let Some(err) = self.tick() {
                        return vec![CellValue::Error(err)];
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
        match name {
            // === Aggregation ===
            "SUM" => {
                let mut sum = 0.0;
                for arg in args {
                    for v in self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, arg, false) {
                        match v {
                            CellValue::Error(e) => return CellValue::Error(e),
                            CellValue::Number(n) => sum += n,
                            CellValue::Bool(b) if !matches!(arg, Expr::RangeRef { .. }) => {
                                if b {
                                    sum += 1.0;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                CellValue::Number(sum)
            }
            "AVERAGE" => {
                let mut sum = 0.0;
                let mut count = 0usize;
                for arg in args {
                    for v in self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, arg, false) {
                        match v {
                            CellValue::Error(e) => return CellValue::Error(e),
                            CellValue::Number(n) => {
                                sum += n;
                                count += 1;
                            }
                            _ => {}
                        }
                    }
                }
                if count == 0 {
                    CellValue::Error(CellError::Div0)
                } else {
                    CellValue::Number(sum / count as f64)
                }
            }
            "MIN" => {
                let mut best: Option<f64> = None;
                for arg in args {
                    for v in self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, arg, false) {
                        match v {
                            CellValue::Error(e) => return CellValue::Error(e),
                            CellValue::Number(n) => {
                                best = Some(best.map_or(n, |b| b.min(n)));
                            }
                            _ => {}
                        }
                    }
                }
                CellValue::Number(best.unwrap_or(0.0))
            }
            "MAX" => {
                let mut best: Option<f64> = None;
                for arg in args {
                    for v in self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, arg, false) {
                        match v {
                            CellValue::Error(e) => return CellValue::Error(e),
                            CellValue::Number(n) => {
                                best = Some(best.map_or(n, |b| b.max(n)));
                            }
                            _ => {}
                        }
                    }
                }
                CellValue::Number(best.unwrap_or(0.0))
            }
            "MEDIAN" => {
                let mut nums = Vec::new();
                for arg in args {
                    for v in self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, arg, false) {
                        match v {
                            CellValue::Error(e) => return CellValue::Error(e),
                            CellValue::Number(n) => nums.push(n),
                            _ => {}
                        }
                    }
                }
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
                let non_empty = wb
                    .sheets
                    .get(s)
                    .map(|sh| {
                        sh.cells
                            .range((r1, 0)..=(r2, u32::MAX))
                            .filter(|(&(_, c), cell)| c >= c1 && c <= c2 && !cell.value.is_empty())
                            .count() as u64
                    })
                    .unwrap_or(0);
                CellValue::Number((total.saturating_sub(non_empty)) as f64)
            }
            "PRODUCT" => {
                let mut prod = 1.0;
                let mut seen = false;
                for arg in args {
                    for v in self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, arg, false) {
                        match v {
                            CellValue::Error(e) => return CellValue::Error(e),
                            CellValue::Number(n) => {
                                prod *= n;
                                seen = true;
                            }
                            _ => {}
                        }
                    }
                }
                CellValue::Number(if seen { prod } else { 0.0 })
            }
            "COUNTIF" => {
                if args.len() != 2 {
                    return CellValue::Error(CellError::Value);
                }
                let criteria = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[1]);
                let vals = self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, &args[0], false);
                let count = vals
                    .iter()
                    .filter(|v| matches_criteria(v, &criteria))
                    .count();
                CellValue::Number(count as f64)
            }
            "SUMIF" | "AVERAGEIF" => {
                if args.len() < 2 || args.len() > 3 {
                    return CellValue::Error(CellError::Value);
                }
                let criteria = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[1]);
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
                let mut sum = 0.0;
                let mut count = 0usize;
                if let (Some(c_sheet), Some(s_sheet)) = (wb.sheets.get(cs), wb.sheets.get(ss)) {
                    for (&(r, c), cell) in c_sheet.cells.range((cr1, 0)..=(cr2, u32::MAX)) {
                        if c < cc1 || c > cc2 {
                            continue;
                        }
                        if matches_criteria(&cell.value, &criteria) {
                            let target_r = sr1.saturating_add(r.saturating_sub(cr1));
                            let target_c = sc1.saturating_add(c.saturating_sub(cc1));
                            if let Some(CellValue::Number(n)) =
                                s_sheet.get_cell(target_r, target_c).map(|x| &x.value)
                            {
                                sum += n;
                                count += 1;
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
                    arrays.push(self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, a, true));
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
                let scaled = n * factor;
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
                if args.len() < 2 || args.len() % 2 != 0 {
                    return CellValue::Error(CellError::Value);
                }
                for pair in args.chunks_exact(2) {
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
                let ignore_empty = coerce_bool(&self.eval_expr(
                    wb, sheet_idx, cur_row, cur_col, &args[1],
                ))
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
                for r in r1..=r2 {
                    if let Some(err) = self.tick() {
                        return CellValue::Error(err);
                    }
                    let key = sh
                        .get_cell(r, c1)
                        .map(|c| c.value.clone())
                        .unwrap_or(CellValue::Empty);
                    if values_equal(&key, &lookup) {
                        best_row = Some(r);
                        break;
                    }
                    if approx && compare_values(&key, &lookup).is_some_and(|ord| ord <= 0) {
                        best_row = Some(r);
                    }
                }
                match best_row {
                    Some(r) => sh
                        .get_cell(r, target_col)
                        .map(|c| c.value.clone())
                        .unwrap_or(CellValue::Empty),
                    None => CellValue::Error(CellError::Na),
                }
            }
            "INDEX" => {
                if args.len() < 2 {
                    return CellValue::Error(CellError::Value);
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
                        if let Some(ord) = compare_values(v, &lookup) {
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
            "XLOOKUP" => {
                if args.len() < 3 {
                    return CellValue::Error(CellError::Value);
                }
                let needle = self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[0]);
                let keys = self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, &args[1], true);
                let rets = self.collect_arg_values(wb, sheet_idx, cur_row, cur_col, &args[2], true);
                for (i, k) in keys.iter().enumerate() {
                    if values_equal(k, &needle) {
                        return rets.get(i).cloned().unwrap_or(CellValue::Empty);
                    }
                }
                if args.len() >= 4 {
                    self.eval_expr(wb, sheet_idx, cur_row, cur_col, &args[3])
                } else {
                    CellValue::Error(CellError::Na)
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
                if let Some((_, r1, _, r2, _)) =
                    args.first().and_then(|a| self.resolve_range_bounds(wb, sheet_idx, a))
                {
                    CellValue::Number((r2.saturating_sub(r1).saturating_add(1)) as f64)
                } else {
                    CellValue::Error(CellError::Ref)
                }
            }
            "COLUMNS" => {
                if let Some((_, _, c1, _, c2)) =
                    args.first().and_then(|a| self.resolve_range_bounds(wb, sheet_idx, a))
                {
                    CellValue::Number((c2.saturating_sub(c1).saturating_add(1)) as f64)
                } else {
                    CellValue::Error(CellError::Ref)
                }
            }

            // === Information ===
            "ISBLANK" => CellValue::Bool(
                args.first()
                    .map(|a| self.eval_expr(wb, sheet_idx, cur_row, cur_col, a).is_empty())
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
            "TODAY" => {
                let today = Local::now().date_naive();
                CellValue::Number(hijri::gregorian_to_excel_serial(today, wb.date_1904))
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
                        return CellValue::Text(Arc::from(hijri::format_long(h, HijriLang::English)));
                    }
                    if lower == "ar" {
                        return CellValue::Text(Arc::from(hijri::format_long(h, HijriLang::Arabic)));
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
            "HIJRI.TODAY" | "HIJRI_TODAY" => {
                let today = Local::now().date_naive();
                CellValue::Number(hijri::gregorian_to_excel_serial(today, wb.date_1904))
            }

            _ => CellValue::Error(CellError::Name),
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
            .map(|a| self.eval_expr(wb, sheet_idx, cur_row, cur_col, a).to_plain_string())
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
            let ord = compare_values(&lv, &rv).unwrap_or(0);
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

fn values_equal(a: &CellValue, b: &CellValue) -> bool {
    match (a, b) {
        (CellValue::Empty, CellValue::Empty) => true,
        (CellValue::Number(x), CellValue::Number(y)) => (x - y).abs() < 1e-12,
        (CellValue::Bool(x), CellValue::Bool(y)) => x == y,
        (CellValue::Text(x), CellValue::Text(y)) => x.to_lowercase() == y.to_lowercase(),
        (CellValue::Number(0.0), CellValue::Empty) | (CellValue::Empty, CellValue::Number(0.0)) => {
            true
        }
        (CellValue::Text(s), CellValue::Empty) | (CellValue::Empty, CellValue::Text(s)) => {
            s.is_empty()
        }
        _ => a.to_plain_string().to_lowercase() == b.to_plain_string().to_lowercase(),
    }
}

fn compare_values(a: &CellValue, b: &CellValue) -> Option<i32> {
    match (a, b) {
        (CellValue::Number(x), CellValue::Number(y)) => {
            if (x - y).abs() < 1e-12 {
                Some(0)
            } else if x < y {
                Some(-1)
            } else {
                Some(1)
            }
        }
        (CellValue::Text(x), CellValue::Text(y)) => {
            let xl = x.to_lowercase();
            let yl = y.to_lowercase();
            Some(xl.cmp(&yl) as i32)
        }
        (CellValue::Number(x), CellValue::Empty) => {
            compare_values(&CellValue::Number(*x), &CellValue::Number(0.0))
        }
        (CellValue::Empty, CellValue::Number(y)) => {
            compare_values(&CellValue::Number(0.0), &CellValue::Number(*y))
        }
        _ => None,
    }
}

fn matches_criteria(val: &CellValue, criteria: &CellValue) -> bool {
    if let CellValue::Text(crit) = criteria {
        let c = crit.trim();
        for (prefix, mode) in [
            (">=", 1),
            ("<=", 2),
            ("<>", 3),
            (">", 4),
            ("<", 5),
            ("=", 6),
        ] {
            if let Some(rest) = c.strip_prefix(prefix) {
                let target = if let Ok(n) = rest.trim().parse::<f64>() {
                    CellValue::Number(n)
                } else {
                    CellValue::Text(Arc::from(rest))
                };
                return match mode {
                    1 => compare_values(val, &target).is_some_and(|o| o >= 0),
                    2 => compare_values(val, &target).is_some_and(|o| o <= 0),
                    3 => !values_equal(val, &target),
                    4 => compare_values(val, &target).is_some_and(|o| o > 0),
                    5 => compare_values(val, &target).is_some_and(|o| o < 0),
                    _ => values_equal(val, &target),
                };
            }
        }
    }
    values_equal(val, criteria)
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
