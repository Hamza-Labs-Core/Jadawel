// SPDX-License-Identifier: MPL-2.0
//! Ranges in formulas: where a function reads all of the cells, and where a formula means
//! the one cell of them in its own row or column.
use super::*;

/// What a part of a formula is asked for.
#[derive(Clone, Copy, PartialEq)]
enum Asked {
    /// The one value of the formula.
    Result,
    /// One of the values of an array formula in several cells.
    Element,
    /// A value on the way to the result.
    Inside,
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
/// `=A:A*2`, so that a formula only depends on what it reads. A formula that has to work
/// with all of the cells one by one, such as `SUM((A:A="x")*B:B)`, is not worked out here:
/// it becomes one that is not supported, which keeps the result of the file.
pub(super) fn settle_lines(
    wb: &Workbook,
    at: CellCoord,
    expr: &mut Expr,
    array_cells: Option<u64>,
) {
    let asked = match array_cells {
        None => Asked::Result,
        Some(1) => Asked::Inside,
        Some(_) => Asked::Element,
    };
    if !settle(wb, at, expr, asked, 0) {
        *expr = Expr::Call {
            name: String::new(),
            args: Vec::new(),
        };
    }
}

fn settle(wb: &Workbook, at: CellCoord, expr: &mut Expr, asked: Asked, names: usize) -> bool {
    match expr {
        Expr::RangeRef { .. } if size(expr).is_some() => match asked {
            Asked::Result => {
                if let Some(cell) = own_cell(expr, at.1, at.2) {
                    *expr = cell;
                }
                true
            }
            Asked::Element => true,
            Asked::Inside => false,
        },
        Expr::Unary { expr, .. } => settle(wb, at, expr, asked, names),
        Expr::Binary { left, right, .. } => {
            settle(wb, at, left, asked, names) && settle(wb, at, right, asked, names)
        }
        Expr::Name(name) if names < 8 => {
            let Some((scope, mut def)) = definition(wb, at.0, name) else {
                return true;
            };
            if size(&def).is_none() {
                return settle(wb, (scope, at.1, at.2), &mut def, Asked::Inside, names + 1);
            }
            if asked != Asked::Result {
                return false;
            }
            if let Expr::RangeRef { sheet, .. } = &mut def {
                if sheet.is_none() {
                    *sheet = wb.sheets.get(scope).map(|sheet| sheet.name.clone());
                }
            }
            if let Some(cell) = own_cell(&def, at.1, at.2) {
                *expr = cell;
            }
            true
        }
        Expr::Call { name, args } => {
            let ignores_blanks =
                matches!(args.get(1), Some(Expr::Bool(true)) | Some(Expr::Number(1.)));
            args.iter_mut().enumerate().all(|(index, arg)| {
                let read = match arg {
                    Expr::RangeRef { .. } => size(arg),
                    Expr::Name(name) => definition(wb, at.0, name).and_then(|(_, def)| size(&def)),
                    _ => None,
                };
                let Some((rows, cols)) = read else {
                    return settle(wb, at, arg, Asked::Inside, names);
                };
                match (name.as_str(), index) {
                    (
                        "SUM" | "AVERAGE" | "MIN" | "MAX" | "MEDIAN" | "COUNT" | "COUNTA"
                        | "COUNTBLANK" | "PRODUCT" | "SUMPRODUCT" | "AND" | "OR" | "XOR" | "CONCAT"
                        | "ROWS" | "COLUMNS",
                        _,
                    )
                    | ("SUBTOTAL", 1..)
                    | ("COUNTIF" | "INDEX", 0)
                    | ("SUMIF" | "AVERAGEIF", 0 | 2)
                    | ("VLOOKUP" | "MATCH", 1)
                    | ("XLOOKUP", 1 | 2) => true,
                    // A text for each of a million blank cells is not one that is wanted.
                    ("TEXTJOIN", 2..) => {
                        ignores_blanks || (rows < MAX_EXCEL_ROWS && cols < MAX_EXCEL_COLS)
                    }
                    // The number of each row, unless there is only one.
                    ("ROW", 0) => rows == 1 || asked == Asked::Result,
                    ("COLUMN", 0) => cols == 1 || asked == Asked::Result,
                    _ => false,
                }
            })
        }
        _ => true,
    }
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

fn definition(wb: &Workbook, sheet: usize, name: &str) -> Option<(usize, Expr)> {
    let (scope, def) = wb.resolve_name(sheet, name)?;
    let depth = EvalLimits::default().max_depth;
    let mut def = wb.parse_formula(def, depth).ok()?;
    tables::resolve(wb, (scope, u32::MAX, u32::MAX), &mut def);
    Some((scope, def))
}
