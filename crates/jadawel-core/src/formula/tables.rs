// SPDX-License-Identifier: MPL-2.0
//! References to tables (`Sales[Amount]`, `[@Price]`, `Sales`) as plain ranges. A formula
//! keeps its text. Only what is worked out reads cells, so every function takes a table.
use crate::formula::ast::{CellCoord, Expr};
use crate::formula::over_sheets;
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
                let name = column_text(&name);
                let mut names = table.columns.iter().map(|c| column_text(&c.name));
                let index = names.position(|c| same(&c, &name))?;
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

/// Put ranges in the place of table references and of those to several sheets. One that means
/// nothing stays, so the cell keeps the result it was saved with.
pub(super) fn resolve(wb: &Workbook, at: CellCoord, expr: &mut Expr) {
    let mut left = over_sheets::MOST_IN_FORMULA;
    resolve_beside(wb, at, expr, &mut Vec::new(), &mut left);
}

/// The same for one of all the formulas in a workbook. `left` is how many more arguments they
/// may get for references to several sheets.
pub(super) fn resolve_one(wb: &Workbook, at: CellCoord, expr: &mut Expr, left: &mut usize) {
    let most = over_sheets::MOST_IN_FORMULA.min(*left);
    let mut rest = most;
    resolve_beside(wb, at, expr, &mut Vec::new(), &mut rest);
    *left -= most - rest;
}

/// The names that `LET` gives in a formula. They win over a table with the same name.
pub(crate) fn let_names(expr: &Expr, found: &mut Vec<String>) {
    match expr {
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => let_names(expr, found),
        Expr::Binary { left, right, .. } => {
            let_names(left, found);
            let_names(right, found);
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

/// `own` has the names that a `LET` around this part gives, and `left` is for
/// [`over_sheets::spread`].
fn resolve_beside(
    wb: &Workbook,
    at: CellCoord,
    expr: &mut Expr,
    own: &mut Vec<String>,
    left: &mut usize,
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
            if !own.iter().any(|n| same(n, name)) && wb.resolve_name(at.0, name).is_none() {
                if let Some(found) = range(wb, at, name, "[]") {
                    *expr = found;
                }
            }
        }
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => resolve_beside(wb, at, expr, own, left),
        Expr::Binary {
            left: first,
            right: second,
            ..
        } => {
            resolve_beside(wb, at, first, own, left);
            resolve_beside(wb, at, second, own, left);
        }
        Expr::Call { name, args } => {
            let known = own.len();
            let count = args.len();
            let mut next = None;
            for (index, arg) in args.iter_mut().enumerate() {
                if name == "LET" && gives_name(index, count) {
                    if let Expr::Name(given) = arg {
                        next = Some(given.clone());
                        continue;
                    }
                }
                resolve_beside(wb, at, arg, own, left);
                // Its own value does not know the name yet.
                own.extend(next.take());
            }
            own.truncate(known);
            if over_sheets::takes_sheets(name) {
                let is_own = |name: &str| own.iter().any(|n| same(n, name));
                over_sheets::spread(wb, at.0, args, is_own, left);
            }
        }
        _ => {}
    }
}
