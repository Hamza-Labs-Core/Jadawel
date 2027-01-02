// SPDX-License-Identifier: MPL-2.0
//! Ranges in formulas: where a function reads all of the cells, and where a formula means
//! the one cell of them in its own row or column.
use super::arrays::{
    is_each_in_product, is_reference, is_spilling, means_all, same_name, substitute, takes_whole,
    BLOCK,
};
use super::*;
use crate::formula::ast::asks_where;
use crate::formula::narrow;

/// What a part of a formula is asked for.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Asked {
    /// The one value of the formula.
    Result,
    /// One of the values of an array formula in several cells.
    Element,
    /// One value on the way to the result.
    Inside,
    /// A value that something works with that may take several, such as a total.
    Passed,
    /// All values, for a function that takes them as a whole.
    Whole,
}

/// The cells of an older array formula.
pub(super) fn array_cells(cell: &Cell) -> Option<u64> {
    cell.array_range.map(|range| {
        let rows = range.end_row.saturating_sub(range.start_row) + 1;
        let cols = range.end_col.saturating_sub(range.start_col) + 1;
        u64::from(rows) * u64::from(cols)
    })
}

/// Put the cell that is meant in the place of ranges where one value is expected, as in
/// `=A:A*2`, so that a formula only depends on what it reads. An array formula works with
/// all of the cells one by one. Any other formula that would have to do that, such as
/// `SUM((A:A="x")*B:B)`, becomes one that is not supported, which keeps the result of the
/// file: Excel does not save one like that.
pub(super) fn settle_lines(
    wb: &Workbook,
    at: CellCoord,
    expr: &mut Expr,
    array_cells: Option<u64>,
) {
    let mut settled = expr.clone();
    let (name, args) = match array_cells {
        None if is_known(wb, at, &mut settled, Asked::Result) => {
            *expr = settled;
            return;
        }
        Some(2..)
            if !arrays::needs_grid(expr, true)
                && is_known(wb, at, &mut settled, Asked::Element) =>
        {
            *expr = settled;
            return;
        }
        None => (String::new(), Vec::new()),
        Some(_) => (BLOCK.into(), vec![std::mem::replace(expr, Expr::Missing)]),
    };
    *expr = Expr::Call { name, args };
}

/// Put cells in the place of ranges, and say whether the formula has a result without
/// blocks that is the one of Excel.
pub(super) fn is_known(wb: &Workbook, at: CellCoord, expr: &mut Expr, asked: Asked) -> bool {
    settle(wb, at, expr, asked, 0)
}

fn settle(wb: &Workbook, at: CellCoord, expr: &mut Expr, asked: Asked, names: usize) -> bool {
    if asked != Asked::Whole && is_line(wb, at, expr) {
        // Excel shows `=@INDEX(A:C,0,3)`: the one cell in the row or column of the formula.
        // In `SUM(INDEX(A:C,3)*2)` older versions have one and newer ones have all.
        if !is_one(asked) || !settle(wb, at, expr, Asked::Whole, names) {
            return false;
        }
        let line = Expr::Call {
            name: "SINGLE".into(),
            args: vec![std::mem::replace(expr, Expr::Missing)],
        };
        let cell = narrow::written(wb, at, &line);
        *expr = cell.unwrap_or(line);
        return true;
    }
    let part = if asked == Asked::Whole {
        Asked::Passed
    } else {
        asked
    };
    match expr {
        Expr::Spilled(_) => false,
        Expr::RangeRef { .. } if size(expr).is_some() => match asked {
            Asked::Result => {
                if let Some(cell) = own_cell(expr, at.1, at.2) {
                    *expr = cell;
                }
                true
            }
            Asked::Element => true,
            Asked::Inside | Asked::Passed | Asked::Whole => false,
        },
        Expr::Unary { expr, .. } => settle(wb, at, expr, part, names),
        Expr::Binary { left, rest } => {
            settle(wb, at, left, part, names)
                && rest
                    .iter_mut()
                    .all(|(_, right)| settle(wb, at, right, part, names))
        }
        Expr::Name(name) if names < 8 => {
            let Some((scope, mut def)) = definition(wb, at, name) else {
                return true;
            };
            if size(&def).is_none() {
                // It works with blocks, wherever it is used.
                let asked = if asked == Asked::Whole {
                    asked
                } else {
                    Asked::Passed
                };
                return settle(wb, (scope, at.1, at.2), &mut def, asked, names + 1);
            }
            if asked != Asked::Result {
                return false;
            }
            put_on_sheet(wb, scope, &mut def);
            if let Some(cell) = own_cell(&def, at.1, at.2) {
                *expr = cell;
            }
            true
        }
        Expr::Call { name, args } => {
            let one = if is_one(asked) {
                Asked::Inside
            } else {
                Asked::Passed
            };
            match name.as_str() {
                "@APPLY" | "LAMBDA" | "REDUCE" | "PERCENTOF" | "ISOMITTED" | "MAP" | "SCAN"
                | "MAKEARRAY" | "BYROW" | "BYCOL" | "GROUPBY" | "PIVOTBY" => return true,
                _ if super::arrays::named_lambda(wb, at, name).is_some() => return true,
                "SUMPRODUCT" => return args.iter().all(|arg| works_in_product(wb, at, arg, names)),
                "LET" => return settle_let(wb, at, args.clone(), asked, names),
                // It takes a list apart like `SUMPRODUCT`: `LOOKUP(2,1/(A1:A9<>""),B1:B9)`.
                "LOOKUP" => {
                    return args.iter_mut().enumerate().all(|(index, arg)| {
                        if index == 0 {
                            settle(wb, at, arg, one, names)
                        } else {
                            works_in_product(wb, at, arg, names)
                        }
                    });
                }
                // Older versions of Excel only have it for blocks.
                "TRANSPOSE" => return false,
                // A whole row or column, which is not one value.
                "INDEX"
                    if asked != Asked::Whole
                        && args.iter().skip(1).any(|arg| means_all(wb, arg)) =>
                {
                    return false;
                }
                // `CHOOSE({1,2},B1:B9,A1:A9)` puts columns next to each other.
                "CHOOSE" if matches!(args.first(), Some(Expr::Array(_))) => {
                    return asked == Asked::Whole
                        && args[1..].iter().all(|arg| {
                            is_reference(arg)
                                || settle(wb, at, &mut arg.clone(), Asked::Passed, names)
                        });
                }
                "REGEXEXTRACT" if texts::is_one_match(args) => {}
                name if is_spilling(name) && !matches!(asked, Asked::Result | Asked::Whole) => {
                    return false;
                }
                _ => {}
            }
            let ignores_blanks =
                matches!(args.get(1), Some(Expr::Bool(true)) | Some(Expr::Number(1.)));
            // These say where cells are, whatever is in them.
            let located: Vec<_> = (0..args.len())
                .map(|index| asks_where(name.as_str(), args.as_slice(), index))
                .collect();
            args.iter_mut().enumerate().all(|(index, arg)| {
                let is_number = index == 0 && matches!(name.as_str(), "ROW" | "COLUMN");
                if is_number && asked == Asked::Result && is_line(wb, at, arg) {
                    if let Some(cells) = narrow::written(wb, at, arg) {
                        *arg = cells;
                    }
                }
                // `SUMIF(A:A,A:A,B:B)` asks for the one in the row of the formula.
                if asked == Asked::Result && is_condition(name, index) {
                    if let Some(cell) = met_cell(wb, at, arg) {
                        *arg = cell;
                    }
                }
                let read = match arg {
                    Expr::RangeRef { .. } => size(arg),
                    // As many cells as there are.
                    Expr::Spilled(_) => Some((2, 2)),
                    Expr::Name(name) => definition(wb, at, name).and_then(|(_, def)| match def {
                        Expr::Spilled(_) => Some((2, 2)),
                        def => size(&def),
                    }),
                    _ => None,
                };
                let Some((rows, cols)) = read else {
                    // The number of each row, and what these two do with several cells, is
                    // not one value.
                    let takes_several =
                        is_number || is_spilling(name) || matches!(name.as_str(), "N" | "T");
                    let asked = if takes_whole(name, index)
                        || (located[index] && !is_number)
                        || matches!(
                            (name.as_str(), index),
                            ("XLOOKUP", 1 | 2) | ("XMATCH", 1) | ("FILTER" | "SORT" | "UNIQUE", 0)
                        ) {
                        Asked::Whole
                    } else if takes_several {
                        Asked::Passed
                    } else {
                        one
                    };
                    return settle(wb, at, arg, asked, names);
                };
                match (name.as_str(), index) {
                    // A text for each of a million blank cells is not one that is wanted.
                    ("TEXTJOIN", 0 | 1) => false,
                    ("TEXTJOIN", _) => {
                        ignores_blanks || (rows < MAX_EXCEL_ROWS && cols < MAX_EXCEL_COLS)
                    }
                    ("XLOOKUP", 1 | 2)
                    | ("XMATCH", 1)
                    | ("FILTER", 0 | 1)
                    | ("SORT" | "UNIQUE", 0) => true,
                    ("SORTBY", index) => index == 0 || index % 2 == 1,
                    // The number of each row, unless there is only one.
                    ("ROW", 0) => rows == 1 || asked == Asked::Result,
                    ("COLUMN", 0) => cols == 1 || asked == Asked::Result,
                    (name, index) => takes_whole(name, index),
                }
            })
        }
        _ => true,
    }
}

/// Whether nothing but one value is expected, so that Excel takes one of several cells.
fn is_one(asked: Asked) -> bool {
    matches!(asked, Asked::Result | Asked::Inside)
}

/// Whether `SUMPRODUCT` can take this apart, in a formula without Ctrl+Shift+Enter.
fn works_in_product(wb: &Workbook, at: CellCoord, expr: &Expr, names: usize) -> bool {
    let is_cells = |expr: &Expr| {
        is_reference(expr)
            || matches!(expr, Expr::Name(name)
                if definition(wb, at, name).is_some_and(|(_, def)| is_reference(&def)))
    };
    match expr {
        Expr::Name(name) if names < 8 => definition(wb, at, name)
            .is_none_or(|(scope, def)| works_in_product(wb, (scope, at.1, at.2), &def, names + 1)),
        Expr::Unary { expr, .. } => works_in_product(wb, at, expr, names),
        Expr::Binary { left, rest } => {
            works_in_product(wb, at, left, names)
                && rest
                    .iter()
                    .all(|(_, right)| works_in_product(wb, at, right, names))
        }
        Expr::Call { name, args } => {
            let located = matches!(name.as_str(), "ROW" | "COLUMN");
            // `INDEX(A:C,0,2)` is the column itself.
            let asked = if name == "INDEX" {
                Asked::Whole
            } else {
                Asked::Passed
            };
            settle(wb, at, &mut expr.clone(), asked, names)
                || (located || is_each_in_product(name))
                    && args.iter().enumerate().all(|(index, arg)| {
                        if located || takes_whole(name, index) {
                            is_cells(arg) || matches!(arg, Expr::Array(_))
                        } else {
                            works_in_product(wb, at, arg, names)
                        }
                    })
        }
        _ => true,
    }
}

/// `LET` with the cells in the place of the names that stand for them.
fn settle_let(
    wb: &Workbook,
    at: CellCoord,
    mut args: Vec<Expr>,
    asked: Asked,
    names: usize,
) -> bool {
    let mut work = 0;
    for index in 1..args.len() {
        if index % 2 == 0 && index + 1 < args.len() {
            continue;
        }
        let value = args[index].clone();
        match args[index - 1].clone() {
            Expr::Name(name) if index % 2 == 1 && is_reference(&value) => {
                for arg in &mut args[index + 1..] {
                    if !matches!(arg, Expr::Name(n) if same_name(n, &name)) {
                        substitute(arg, &name, &value, &mut work);
                    }
                }
                // The result can be nothing but the name.
                if let Some(last) = args.last_mut() {
                    substitute(last, &name, &value, &mut work);
                }
            }
            _ if index + 1 == args.len() => {
                return settle(wb, at, &mut args[index], asked, names);
            }
            _ if !settle(wb, at, &mut args[index], Asked::Whole, names) => return false,
            _ => {}
        }
        if work > 100_000 {
            return false;
        }
    }
    true
}

/// The rows and columns of a range of more than one cell.
fn size(expr: &Expr) -> Option<(u32, u32)> {
    let Expr::RangeRef {
        start_row,
        start_col,
        end_row,
        end_col,
        ..
    } = expr
    else {
        return None;
    };
    let size = (end_row - start_row + 1, end_col - start_col + 1);
    (size != (1, 1)).then_some(size)
}

/// The rows and columns of a range, or of a name for one.
fn area(wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<(u32, u32)> {
    match expr {
        Expr::Name(name) => size(&definition(wb, at, name)?.1),
        _ => size(expr),
    }
}

/// Whether a function gives a row or a column of cells, and not only one of them.
fn is_line(wb: &Workbook, at: CellCoord, expr: &Expr) -> bool {
    let Expr::Call { name, args } = expr else {
        return false;
    };
    let is_table = |from| area(wb, at, from).is_some_and(|(rows, cols)| rows > 1 && cols > 1);
    let all = |arg| means_all(wb, arg);
    match (name.as_str(), args.as_slice()) {
        ("INDEX", [from, row]) => is_table(from) || all(row) && area(wb, at, from).is_some(),
        ("INDEX", [from, row, col]) => (all(row) || all(col)) && area(wb, at, from).is_some(),
        ("XLOOKUP", [_, _, from, ..]) => is_table(from),
        _ => false,
    }
}

/// Whether this argument is the condition that cells are compared with.
fn is_condition(name: &str, index: usize) -> bool {
    matches!(
        name,
        "COUNTIF"
            | "COUNTIFS"
            | "SUMIF"
            | "SUMIFS"
            | "AVERAGEIF"
            | "AVERAGEIFS"
            | "MAXIFS"
            | "MINIFS"
    ) && !takes_whole(name, index)
}

/// The cell of a range, or of a name for one, that the row or column of the formula meets.
fn met_cell(wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<Expr> {
    let cell = match expr {
        Expr::Name(name) => {
            let (scope, mut def) = definition(wb, at, name)?;
            put_on_sheet(wb, scope, &mut def);
            own_cell(&def, at.1, at.2)?
        }
        _ => own_cell(expr, at.1, at.2)?,
    };
    matches!(cell, Expr::CellRef { .. }).then_some(cell)
}

/// Say which sheet a range of a name is on.
fn put_on_sheet(wb: &Workbook, scope: usize, def: &mut Expr) {
    if let Expr::RangeRef { sheet, .. } = def {
        if sheet.is_none() {
            *sheet = wb.sheets.get(scope).map(|sheet| sheet.name.clone());
        }
    }
}

/// The cell of a range in the row or column of the formula.
fn own_cell(expr: &Expr, row: u32, col: u32) -> Option<Expr> {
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
    let (rows, cols) = (*start_row..=*end_row, *start_col..=*end_col);
    let (row, col) = if start_col == end_col && rows.contains(&row) {
        (row, *start_col)
    } else if start_row == end_row && cols.contains(&col) {
        (*start_row, col)
    } else {
        return Some(Expr::Error(CellError::Value));
    };
    Some(Expr::CellRef {
        sheet: sheet.clone(),
        row,
        col,
    })
}

/// What a name stands for, and the sheet where that is.
pub(super) fn definition(wb: &Workbook, at: CellCoord, name: &str) -> Option<(usize, Expr)> {
    tables::definition(wb, at, name, EvalLimits::default().max_depth)
}
