// SPDX-License-Identifier: MPL-2.0
//! References to tables (`Sales[Amount]`, `[@Price]`, `Sales`) as plain ranges. A formula
//! keeps its text. Only what is worked out reads cells, so every function takes a table.
use crate::formula::ast::{CellCoord, Expr};
use crate::formula::over_sheets::{self, Allowance};
use crate::model::Workbook;
use crate::table::{column_text, Table};
use crate::table_xml::{parse_sref_items, SrefItem};

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || (!a.is_ascii() && a.to_lowercase() == b.to_lowercase())
}

/// The first row and column, and the last ones, that `spec` (`[Amount]`) means in `table`
/// for a formula in `row`.
pub(crate) fn cells(table: &Table, row: u32, spec: &str) -> Option<(u32, u32, u32, u32)> {
    let this_row = || table.is_data_row(row).then_some((row, row));
    if spec == "[@]" {
        let (first, last) = this_row()?;
        return Some((first, table.range.start_col, last, table.range.end_col));
    }
    let mut rows: Option<(u32, u32)> = None;
    let mut columns = Vec::new();
    for item in parse_sref_items(spec)? {
        match item {
            SrefItem::Column(name) => {
                let find = |name: &str| {
                    let mut names = table.columns.iter().map(|c| column_text(&c.name));
                    names.position(|c| same(&c, name))
                };
                // What is typed is what the header shows. Files can have `_x000a_` in it.
                let index = find(&name).or_else(|| find(&column_text(&name)))?;
                columns.push(table.range.start_col + index as u32);
            }
            SrefItem::Special(part) => {
                let (first, last) = match part.to_ascii_lowercase().as_str() {
                    "#data" => table.data_row_bounds()?,
                    "#all" => (table.range.start_row, table.range.end_row),
                    "#headers" if table.header_row => {
                        (table.range.start_row, table.range.start_row)
                    }
                    "#totals" if table.total_row => (table.range.end_row, table.range.end_row),
                    "#this row" => this_row()?,
                    _ => return None,
                };
                // Headers with data, or data with totals, are one block.
                rows = Some(rows.map_or((first, last), |(a, b)| (a.min(first), b.max(last))));
            }
        }
    }
    let (first, last) = if spec.starts_with("[@") {
        this_row()?
    } else {
        match rows {
            Some(rows) => rows,
            None => table.data_row_bounds()?,
        }
    };
    let (left, right) = match columns.as_slice() {
        [] => (table.range.start_col, table.range.end_col),
        [one] => (*one, *one),
        [a, b] => (*a.min(b), *a.max(b)),
        _ => return None,
    };
    Some((first, left, last, right))
}

fn named<'a>(wb: &'a Workbook, at: CellCoord, name: &str) -> Option<(usize, &'a Table)> {
    if name.is_empty() {
        let sheet = wb.sheets.get(at.0)?;
        return Some((at.0, sheet.table_at(at.1, at.2)?));
    }
    wb.sheets.iter().enumerate().find_map(|(index, sheet)| {
        let table = sheet
            .tables
            .iter()
            .find(|t| same(&t.name, name) || same(&t.display_name, name))?;
        Some((index, table))
    })
}

/// The range that a reference in the cell `at` means, or nothing when it means none.
fn range(wb: &Workbook, at: CellCoord, name: &str, spec: &str) -> Option<Expr> {
    let (index, table) = named(wb, at, name)?;
    let (start_row, start_col, end_row, end_col) = cells(table, at.1, spec)?;
    let sheet = (index != at.0).then(|| wb.sheets[index].name.clone());
    Some(if spec.starts_with("[@") && start_col == end_col {
        Expr::CellRef {
            sheet,
            row: start_row,
            col: start_col,
        }
    } else {
        Expr::RangeRef {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
        }
    })
}

/// Limit chains, including circular names.
pub(crate) const MAX_NAMES: usize = 8;

/// A name keeps its sheet scope, but its relative axes always count from the
/// original caller, including through aliases. Follow aliases before a function
/// decides whether its argument is a reference (possibly to several sheets).
pub(super) fn parse_name(
    wb: &Workbook,
    at: CellCoord,
    name: &str,
    depth: usize,
) -> Option<(usize, Expr)> {
    let (mut scope, mut text) = wb.resolve_name(at.0, name)?;
    for _ in 0..MAX_NAMES {
        let shifted = crate::edit::shift_defined_name(text, at.1.into(), at.2.into());
        let expr = wb.parse_formula(&shifted, depth).ok()?;
        if let Expr::Name(alias) = &expr {
            if let Some(next) = wb.resolve_name(scope, alias) {
                (scope, text) = next;
                continue;
            }
        }
        return Some((scope, expr));
    }
    None
}

/// Resolve the references in a name just as in a formula at the same position.
pub(super) fn definition(
    wb: &Workbook,
    at: CellCoord,
    name: &str,
    depth: usize,
) -> Option<(usize, Expr)> {
    let (scope, mut expr) = parse_name(wb, at, name, depth)?;
    resolve(wb, (scope, at.1, at.2), &mut expr);
    Some((scope, expr))
}

/// Put ranges in the place of table references and of those to several sheets. One that means
/// nothing stays, so the cell keeps the result it was saved with.
pub(super) fn resolve(wb: &Workbook, at: CellCoord, expr: &mut Expr) {
    resolve_part(wb, at, expr, &mut Allowance::for_part());
}

/// The same for one of all the formulas in a workbook. An older array formula has `cells`
/// cells. `allowance` is what they may take for references to several sheets.
pub(super) fn resolve_one(
    wb: &Workbook,
    at: CellCoord,
    expr: &mut Expr,
    cells: usize,
    allowance: &mut Allowance,
) {
    allowance.begin(cells);
    resolve_part(wb, at, expr, allowance);
}

pub(super) fn resolve_part(
    wb: &Workbook,
    at: CellCoord,
    expr: &mut Expr,
    allowance: &mut Allowance,
) {
    resolve_beside(wb, at, expr, &mut Vec::new(), allowance);
}

/// What stands for a name that cannot be worked out here, so that the cell keeps its result.
/// No table has such a reference.
pub(super) const NOT_KNOWN: &str = "";

/// A name of `LET` or `LAMBDA` without what a file puts before it.
fn plain(name: &str) -> &str {
    let plain = name.strip_prefix("_xlpm.");
    plain
        .or_else(|| name.strip_prefix("_xlop."))
        .unwrap_or(name)
}

/// The names that `LET` gives in a formula. They win over a table with the same name.
pub(crate) fn let_names(expr: &Expr, found: &mut Vec<String>) {
    match expr {
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => let_names(expr, found),
        Expr::Binary { left, rest } => {
            let_names(left, found);
            for (_, right) in rest {
                let_names(right, found);
            }
        }
        Expr::Call { name, args } => {
            for (index, arg) in args.iter().enumerate() {
                match arg {
                    Expr::Name(own) if name == "LET" && gives_name(index, args.len()) => {
                        found.push(own.clone());
                    }
                    _ => let_names(arg, found),
                }
            }
        }
        _ => {}
    }
}

/// Whether an argument of `LET` is a name that the next one gives a value.
fn gives_name(index: usize, count: usize) -> bool {
    index.is_multiple_of(2) && index + 1 < count
}

/// `own` has the names that a `LET` or `LAMBDA` around this part gives.
fn resolve_beside(
    wb: &Workbook,
    at: CellCoord,
    expr: &mut Expr,
    own: &mut Vec<String>,
    allowance: &mut Allowance,
) {
    match expr {
        Expr::StructuredRef(raw) => {
            let found = raw
                .find('[')
                .and_then(|split| range(wb, at, raw[..split].trim(), &raw[split..]));
            if let Some(found) = found {
                *expr = found;
            }
        }
        Expr::Name(name) => {
            if own.iter().any(|n| same(n, plain(name))) {
                return;
            }
            match wb.resolve_name(at.0, name) {
                Some((scope, def)) => {
                    if !allowance.has_room_for(wb, (scope, at.1, at.2), name, def) {
                        *expr = Expr::StructuredRef(NOT_KNOWN.into());
                    }
                }
                None => {
                    if let Some(found) = range(wb, at, name, "[]") {
                        *expr = found;
                    }
                }
            }
        }
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => {
            resolve_beside(wb, at, expr, own, allowance);
        }
        Expr::Binary { left, rest } => {
            resolve_beside(wb, at, left, own, allowance);
            for (_, right) in rest {
                resolve_beside(wb, at, right, own, allowance);
            }
        }
        Expr::Call { name, args } => {
            let known = own.len();
            let count = args.len();
            let mut next = None;
            for (index, arg) in args.iter_mut().enumerate() {
                if name == "LET" && gives_name(index, count) {
                    if let Expr::Name(given) = arg {
                        next = Some(plain(given).to_owned());
                        continue;
                    }
                }
                if name == "LAMBDA" && index + 1 < count {
                    if let Expr::Name(given) = arg {
                        own.push(plain(given).to_owned());
                        continue;
                    }
                }
                resolve_beside(wb, at, arg, own, allowance);
                // Its own value does not know the name yet.
                own.extend(next.take());
            }
            own.truncate(known);
            if over_sheets::takes_sheets(name) {
                let is_own = |name: &str| own.iter().any(|n| same(n, plain(name)));
                over_sheets::spread(wb, at, name, args, is_own, allowance);
            }
        }
        _ => {}
    }
}
