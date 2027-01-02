// SPDX-License-Identifier: MPL-2.0
//! Read-only formula inspection. Keep ranges compact, including whole columns.
use super::ast::{BinaryOp, UnaryOp};
use super::{tables, CellCoord, EvalLimits, Expr};
use crate::{
    model::{format_cell_ref, MergedRange},
    CellError, CellValue, Workbook,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub sheet: usize,
    pub area: MergedRange,
}

impl Target {
    pub fn cell((sheet, r, c): CellCoord) -> Self {
        Self {
            sheet,
            area: MergedRange::clamped(r, c, r, c),
        }
    }
    pub fn first(self) -> CellCoord {
        (self.sheet, self.area.start_row, self.area.start_col)
    }
}

fn formula(wb: &Workbook, (s, r, c): CellCoord) -> Option<&str> {
    let sheet = wb.sheets.get(s)?;
    let cell = sheet.get_cell(r, c)?;
    if sheet.hides_formula(wb, cell) {
        return None;
    }
    cell.formula.as_deref()
}

pub fn precedents(wb: &Workbook, at: CellCoord) -> Vec<Target> {
    let mut out = Vec::new();
    let Some(text) = formula(wb, at) else {
        return out;
    };
    let Ok(mut root) = wb.parse_formula(text, 64) else {
        return out;
    };
    tables::resolve(wb, at, &mut root);
    let mut names = std::collections::HashSet::new();
    let mut pending = vec![(at.0, root)];
    while let Some((scope, expr)) = pending.pop() {
        let resolve = |name: Option<String>| match name {
            None => Some(scope),
            Some(n) => wb.sheet_index_by_name(&n),
        };
        match expr {
            Expr::CellRef { sheet, row, col } => {
                if let Some(s) = resolve(sheet) {
                    out.push(Target::cell((s, row, col)))
                }
            }
            Expr::RangeRef {
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
            } => {
                if let Some(sheet) = resolve(sheet) {
                    out.push(Target {
                        sheet,
                        area: MergedRange::clamped(start_row, start_col, end_row, end_col),
                    })
                }
            }
            Expr::Spilled(inner) | Expr::Unary { expr: inner, .. } => pending.push((scope, *inner)),
            Expr::Binary { left, rest } => {
                pending.extend(rest.into_iter().rev().map(|(_, right)| (scope, right)));
                pending.push((scope, *left));
            }
            Expr::Call { args, .. } => {
                pending.extend(args.into_iter().rev().map(|arg| (scope, arg)))
            }
            Expr::Name(name) if names.len() < 256 && names.insert((scope, name.clone())) => {
                if let Some(sub) = tables::definition(wb, (scope, at.1, at.2), &name, 64) {
                    pending.push(sub);
                }
            }
            _ => {}
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|t| seen.insert((t.first(), t.area.end_row, t.area.end_col)));
    out
}

pub fn dependents(wb: &Workbook, (sheet, r, c): CellCoord) -> Vec<Target> {
    let mut results = Vec::new();
    for (s, page) in wb.sheets.iter().enumerate() {
        for (&(row, col), cell) in page.cells.busy() {
            let at = (s, row, col);
            if cell.formula.is_some()
                && precedents(wb, at)
                    .iter()
                    .any(|t| t.sheet == sheet && t.area.contains(r, c))
            {
                results.push(Target::cell(at));
            }
        }
    }
    results
}

/// Inspect a scratch calculation so opening a file with cached values is enough.
/// Preserve saved error codes when the engine cannot calculate a replacement.
pub fn check(wb: &Workbook, cycles_only: bool) -> Vec<(CellCoord, CellError)> {
    let mut scratch = wb.clone();
    let limits = EvalLimits::for_security_limits(&wb.limits);
    let report = super::recalculate_workbook(&mut scratch, &limits);
    if cycles_only {
        if let Ok(report) = report {
            if !report.circular_coords.is_empty() {
                return report
                    .circular_coords
                    .into_iter()
                    .map(|at| (at, CellError::Circular))
                    .collect();
            }
        }
        return errors(wb)
            .into_iter()
            .filter(|(_, err)| *err == CellError::Circular)
            .collect();
    }
    let mut found = errors(wb)
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    for (at, error) in errors(&scratch) {
        found.entry(at).or_insert(error);
    }
    found.into_iter().collect()
}

fn errors(wb: &Workbook) -> Vec<(CellCoord, CellError)> {
    let mut results = Vec::new();
    for (s, page) in wb.sheets.iter().enumerate() {
        for (&(row, col), cell) in page.cells.busy() {
            if let (Some(_), CellValue::Error(err)) = (&cell.formula, &cell.value) {
                results.push(((s, row, col), *err));
            }
        }
    }
    results
}

/// Collect the evaluator's actual return order, including lazy branches.
pub fn steps(wb: &Workbook, at: CellCoord) -> Vec<String> {
    let Some(text) = formula(wb, at) else {
        return Vec::new();
    };
    let mut log = Vec::new();
    let result = super::eval::evaluate_with_steps(
        wb,
        at,
        text,
        &EvalLimits::for_security_limits(&wb.limits),
        super::eval::local_now(),
        Some(&mut log),
        &super::spill::lacking_first(wb),
    );
    if log.is_empty() || log.len() >= 512 {
        log.push(format!("={text} → {}", result.to_plain_string()));
    }
    log
}

pub(super) fn record(log: &mut Vec<String>, expr: &Expr, val: &CellValue) {
    if log.len() < 512
        && !matches!(
            expr,
            Expr::Number(_) | Expr::Text(_) | Expr::Bool(_) | Expr::Missing
        )
    {
        let value: String = val.to_plain_string().chars().take(256).collect();
        log.push(format!("{} → {value}", label(expr, 4)));
    }
}

fn label(expr: &Expr, depth: u8) -> String {
    if depth == 0 {
        return "…".into();
    }
    let part = |e: &Expr| label(e, depth - 1);
    let prefix = |s: &Option<String>| s.as_ref().map_or_else(String::new, |n| format!("{n}!"));
    match expr {
        Expr::Call { name, .. } if name == super::eval::NO_RESULT => "…".into(),
        Expr::CellRef { sheet, row, col } => {
            format!("{}{}", prefix(sheet), format_cell_ref(*row, *col))
        }
        Expr::RangeRef {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
        } => format!(
            "{}{}:{}",
            prefix(sheet),
            format_cell_ref(*start_row, *start_col),
            format_cell_ref(*end_row, *end_col)
        ),
        Expr::Binary { left, rest } => {
            use BinaryOp::*;
            let mut text = format!("({}", part(left));
            for (op, right) in rest {
                let sign = match op {
                    Add => "+",
                    Sub => "-",
                    Mul => "*",
                    Div => "/",
                    Pow => "^",
                    Concat => "&",
                    Eq => "=",
                    Neq => "<>",
                    Lt => "<",
                    Lte => "<=",
                    Gt => ">",
                    Gte => ">=",
                };
                text.push(' ');
                text.push_str(sign);
                text.push(' ');
                text.push_str(&part(right));
            }
            text.push(')');
            text
        }
        Expr::Unary { op, expr } => match op {
            UnaryOp::Neg => format!("-{}", part(expr)),
            UnaryOp::Pos => format!("+{}", part(expr)),
            UnaryOp::Percent => format!("{}%", part(expr)),
        },
        // A part that works with blocks, which nobody has written like that.
        Expr::Call { name, args } if name == "{}" && args.len() == 1 => label(&args[0], depth),
        Expr::Call { name, args } => {
            let mut parts = args.iter().take(3).map(part).collect::<Vec<_>>();
            if args.len() > 3 {
                parts.push("…".into());
            }
            format!("{name}({})", parts.join(", "))
        }
        Expr::Number(n) => n.to_string(),
        Expr::Bool(b) => b.to_string(),
        Expr::Text(t) => format!("{:?}", t.chars().take(32).collect::<String>()),
        Expr::Name(n) | Expr::StructuredRef(n) | Expr::ExternalInert(n) => n.clone(),
        Expr::Error(e) => e.to_string(),
        Expr::Spilled(e) => format!("{}#", part(e)),
        Expr::Array(_) => "{…}".into(),
        Expr::Missing => String::new(),
    }
}
