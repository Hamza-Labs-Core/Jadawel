// SPDX-License-Identifier: MPL-2.0
//! Formulas that give a block of values: `FILTER`, `SORT`, `UNIQUE`, `SEQUENCE`, `LET`,
//! `XLOOKUP` and what is worked out with their results, one value at a time.
mod extent;
mod lambda;
mod open;
mod seen;
mod shape;
use super::lookup::Attempt;
use super::moving::is_moving;
use super::sparse::{used_sheet_end, List};
use super::text_order::TextOrder;
use super::*;
use crate::formula::ast::{Grid, SOME_ROW};
pub(super) use extent::Goal;
use extent::PARTS;
pub(super) use lambda::named_lambda;
use lambda::MOST_COPIED;
pub(in crate::formula) use lambda::{defined_lambda, without_user_defined};
pub(super) use lambda::{is_lambda, parts, plain};
use open::Outcome;
pub(super) use open::{can_be_blank, can_be_error, is_error, is_open_truth};
pub(crate) use seen::is_always_one;
pub(super) use seen::may_fill_array;

/// Functions whose result can be more than one cell. The second half is not worked out
/// here, but is saved so that Excel spills it.
const SPILLING: &[&str] = &[
    "GROWTH",
    "FILTER",
    "FILTERXML",
    "RANDARRAY",
    "REGEXEXTRACT",
    "SEQUENCE",
    "SORT",
    "SORTBY",
    "TRANSPOSE",
    "UNIQUE",
    "BYCOL",
    "BYROW",
    "CHOOSECOLS",
    "CHOOSEROWS",
    "DROP",
    "EXPAND",
    "FREQUENCY",
    "GROUPBY",
    "HSTACK",
    "LINEST",
    "LOGEST",
    "MAKEARRAY",
    "MAP",
    "MINVERSE",
    "MMULT",
    "MODE.MULT",
    "MUNIT",
    "PIVOTBY",
    "SCAN",
    "STOCKHISTORY",
    "TAKE",
    "TEXTSPLIT",
    "TOCOL",
    "TOROW",
    "TREND",
    "TRIMRANGE",
    "VSTACK",
    "WRAPCOLS",
    "WRAPROWS",
];

/// Those that older versions of Excel have, for formulas with a fixed block of cells.
const OLDER: &[&str] = &[
    "GROWTH",
    "FREQUENCY",
    "LINEST",
    "LOGEST",
    "MINVERSE",
    "MMULT",
    "MODE.MULT",
    "MUNIT",
    "TRANSPOSE",
    "TREND",
];

/// Functions that take one value and are called for each one of a block. Those with ranges
/// among their other arguments are in here too.
fn takes_each(name: &str) -> bool {
    EACH.contains(&name)
        || math::SCALAR.contains(&name)
        || statistics::elementwise(name)
        || (engineering::FUNCTIONS.contains(&name) && !matches!(name, "IMSUM" | "IMPRODUCT"))
}

const EACH: &[&str] = &[
    "PMT",
    "IPMT",
    "PPMT",
    "CUMIPMT",
    "CUMPRINC",
    "PV",
    "FV",
    "NPER",
    "RATE",
    "NPV",
    "IRR",
    "MIRR",
    "XNPV",
    "XIRR",
    "EFFECT",
    "NOMINAL",
    "RRI",
    "PDURATION",
    "FVSCHEDULE",
    "SLN",
    "SYD",
    "DB",
    "DDB",
    "VDB",
    "ENCODEURL",
    "ABS",
    "ADDRESS",
    "ASC",
    "AVERAGEIF",
    "AVERAGEIFS",
    "BAHTTEXT",
    "CEILING",
    "CHAR",
    "CHOOSE",
    "CLEAN",
    "CODE",
    "CONCATENATE",
    "COUNTIF",
    "COUNTIFS",
    "DATE",
    "DATEDIF",
    "DATEVALUE",
    "DAY",
    "DAYS",
    "DAYS360",
    "DBCS",
    "DOLLAR",
    "ERROR.TYPE",
    "EXACT",
    "EXP",
    "FIND",
    "FINDB",
    "FIXED",
    "FLOOR",
    "FORECAST",
    "FORECAST.LINEAR",
    "HLOOKUP",
    "HOUR",
    "IF",
    "IFERROR",
    "IFNA",
    "IFS",
    "INT",
    "ISBLANK",
    "ISERR",
    "ISERROR",
    "ISLOGICAL",
    "ISNA",
    "ISNONTEXT",
    "ISNUMBER",
    "ISOWEEKNUM",
    "ISTEXT",
    "LARGE",
    "LEFT",
    "LEFTB",
    "LEN",
    "LENB",
    "LN",
    "LOG",
    "LOG10",
    "LOOKUP",
    "LOWER",
    "MATCH",
    "MAXIFS",
    "MID",
    "MIDB",
    "MINIFS",
    "MINUTE",
    "MOD",
    "MONTH",
    "NOT",
    "NUMBERVALUE",
    "PERCENTILE",
    "PERCENTILE.EXC",
    "PERCENTILE.INC",
    "PERCENTRANK",
    "PERCENTRANK.EXC",
    "PERCENTRANK.INC",
    "POWER",
    "PROPER",
    "QUARTILE",
    "QUARTILE.EXC",
    "QUARTILE.INC",
    "RANK",
    "RANK.AVG",
    "RANK.EQ",
    "REGEXEXTRACT",
    "REGEXREPLACE",
    "REGEXTEST",
    "REPLACE",
    "REPLACEB",
    "REPT",
    "RIGHT",
    "RIGHTB",
    "ROUND",
    "ROUNDDOWN",
    "ROUNDUP",
    "SEARCH",
    "SEARCHB",
    "SECOND",
    "SIGN",
    "SMALL",
    "SQRT",
    "SUBSTITUTE",
    "SUMIF",
    "SUMIFS",
    "SWITCH",
    "TEXT",
    "TEXTAFTER",
    "TEXTBEFORE",
    "TIME",
    "TIMEVALUE",
    "TRIM",
    "TRIMMEAN",
    "TRUNC",
    "UNICHAR",
    "UNICODE",
    "UPPER",
    "VALUE",
    "VALUETOTEXT",
    "VLOOKUP",
    "WEEKDAY",
    "YEAR",
];

/// Those among them for which `SUMPRODUCT` needs no Ctrl+Shift+Enter in older versions.
/// `IF` and what is like it do.
const NOT_IN_PRODUCTS: &[&str] = &[
    "AVERAGEIF",
    "AVERAGEIFS",
    "CHOOSE",
    "FIXED",
    "HLOOKUP",
    "IF",
    "IFERROR",
    "IFNA",
    "IFS",
    "ISOWEEKNUM",
    "LOOKUP",
    "MAXIFS",
    "MINIFS",
    "NUMBERVALUE",
    "REGEXEXTRACT",
    "REGEXREPLACE",
    "REGEXTEST",
    "REPT",
    "SWITCH",
    "TEXTAFTER",
    "TEXTBEFORE",
    "UNICHAR",
    "UNICODE",
    "VALUETOTEXT",
    "VLOOKUP",
];

/// Functions that can have an argument with nothing in it, as in `INDEX(A1:C9,,2)`, and what
/// that means is known.
const WITH_GAPS: &[&str] = &[
    "CEILING.MATH",
    "FLOOR.MATH",
    "CEILING.PRECISE",
    "FLOOR.PRECISE",
    "ISO.CEILING",
    "AGGREGATE",
    "ROMAN",
    "BASE",
    "TAKE",
    "DROP",
    "EXPAND",
    "TOCOL",
    "TOROW",
    "TRIMRANGE",
    "WRAPCOLS",
    "WRAPROWS",
    "PMT",
    "PV",
    "FV",
    "NPER",
    "RATE",
    "IPMT",
    "PPMT",
    "IRR",
    "XIRR",
    "DB",
    "DDB",
    "VDB",
    "ACCRINT",
    "ACCRINTM",
    "GROWTH",
    "LINEST",
    "LOGEST",
    "BETA.DIST",
    "BETADIST",
    "BETAINV",
    "BETA.INV",
    "FORECAST.ETS",
    "FORECAST.ETS.STAT",
    "FORECAST.ETS.CONFINT",
    "FORECAST.ETS.SEASONALITY",
    "ADDRESS",
    "CHOOSE",
    "DCOUNT",
    "DCOUNTA",
    "FILTER",
    "HLOOKUP",
    "IF",
    "IFERROR",
    "IFNA",
    "INDEX",
    "MATCH",
    "NETWORKDAYS.INTL",
    "RANDARRAY",
    "REGEXEXTRACT",
    "REGEXREPLACE",
    "REGEXTEST",
    "ROUND",
    "ROUNDDOWN",
    "ROUNDUP",
    "SEQUENCE",
    "SORT",
    "SORTBY",
    "SUBSTITUTE",
    "SUM",
    "TEXTAFTER",
    "TEXTBEFORE",
    "TEXTSPLIT",
    "TREND",
    "UNIQUE",
    "VLOOKUP",
    "WORKDAY.INTL",
    "XLOOKUP",
    "XMATCH",
];

/// The name of a formula, or a part of one, that works with blocks throughout, as one with
/// Ctrl+Shift+Enter does. Nobody can type it.
pub(super) const BLOCK: &str = "{}";

/// Whether a formula has something that only came with formulas that fill the cells they
/// need.
pub(crate) fn is_newer(wb: &Workbook, formula: &str) -> bool {
    fn newer(expr: &Expr) -> bool {
        match expr {
            Expr::Spilled(_) => true,
            Expr::Unary { expr, .. } => newer(expr),
            Expr::Binary { left, rest } => {
                newer(left) || rest.iter().any(|(_, right)| newer(right))
            }
            Expr::Call { name, args } => {
                (is_spilling(name) && !OLDER.contains(&&**name)) || args.iter().any(newer)
            }
            _ => false,
        }
    }
    wb.parse_formula(formula, EvalLimits::default().max_depth)
        .is_ok_and(|expr| newer(&expr))
}

pub(super) fn is_spilling(name: &str) -> bool {
    SPILLING.contains(&name)
}

/// Whether a function takes this argument as a whole, not one cell of it at a time.
pub(super) fn takes_whole(name: &str, index: usize) -> bool {
    match name {
        "SUM" | "AVERAGE" | "MIN" | "MAX" | "MEDIAN" | "COUNT" | "COUNTA" | "COUNTBLANK"
        | "IMSUM" | "IMPRODUCT" | "PRODUCT" | "SUMPRODUCT" | "AND" | "OR" | "XOR" | "CONCAT"
        | "TEXTJOIN" | "ROWS" | "COLUMNS" | "SINGLE" => true,
        "NPV" | "XNPV" => index > 0,
        "IRR" | "MIRR" => index == 0,
        "XIRR" => index < 2,
        "FVSCHEDULE" => index == 1,
        "SUBTOTAL" => index > 0,
        "AGGREGATE" => index >= 2,
        "SERIESSUM" => index == 3,
        "MMULT" | "MINVERSE" => true,
        name if math::REDUCE.contains(&name) => true,
        "COUNTIF" | "INDEX" => index == 0,
        name if database::handles(name) => index != 1,
        "SUMIF" | "AVERAGEIF" => index != 1,
        "COUNTIFS" => index.is_multiple_of(2),
        "SUMIFS" | "AVERAGEIFS" | "MAXIFS" | "MINIFS" => index == 0 || index % 2 == 1,
        "NETWORKDAYS" | "WORKDAY" => index == 2,
        "NETWORKDAYS.INTL" | "WORKDAY.INTL" => index == 3,
        "VLOOKUP" | "HLOOKUP" | "MATCH" | "CELL" => index == 1,
        "LOOKUP" => index > 0,
        "TEXTAFTER" | "TEXTBEFORE" => index == 1,
        "PHONETIC" | "ARRAYTOTEXT" | "AREAS" | "FORMULATEXT" | "ISFORMULA" | "ISREF" | "SHEET"
        | "SHEETS" | "TYPE" => index == 0,
        _ => statistics::takes_whole(name, index),
    }
}

/// Whether a function reads cells where they are, and no block that was worked out.
fn needs_cells(name: &str) -> bool {
    database::handles(name)
        || matches!(
            name,
            "COUNTBLANK"
                | "SUBTOTAL"
                | "COUNTIF"
                | "SUMIF"
                | "AVERAGEIF"
                | "COUNTIFS"
                | "SUMIFS"
                | "AVERAGEIFS"
                | "MAXIFS"
                | "MINIFS"
        )
}

/// Whether `SUMPRODUCT` in a formula without Ctrl+Shift+Enter calls a function for each
/// value of a block.
pub(super) fn is_each_in_product(name: &str) -> bool {
    takes_each(name) && !NOT_IN_PRODUCTS.contains(&name)
}

/// Whether an argument that is left out is known to mean what it means here.
pub(super) fn known_gaps(name: &str, args: &[Expr]) -> bool {
    name == BLOCK || WITH_GAPS.contains(&name) || !args.contains(&Expr::Missing)
}

pub(super) fn is_reference(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::CellRef { .. } | Expr::RangeRef { .. } | Expr::Spilled(_)
    )
}

/// Whether an argument is a name that stands for cells.
fn names_cells(wb: &Workbook, at: CellCoord, expr: &Expr) -> bool {
    let Expr::Name(name) = expr else {
        return false;
    };
    lines::definition(wb, at, name).is_some_and(|(_, def)| is_reference(&def))
}

/// Whether this is a range with several rows and several columns.
fn is_table(expr: &Expr) -> bool {
    matches!(expr, Expr::RangeRef { start_row, start_col, end_row, end_col, .. }
        if start_row != end_row && start_col != end_col)
}

/// A row or column of `INDEX` that means all of them.
fn is_all(arg: &Expr) -> bool {
    matches!(arg, Expr::Missing) || *arg == Expr::Number(0.)
}

/// The same for a list of one value as well, as in `INDEX(A1:A3,{0})`. What counts as a zero there is
/// what [`EvalCtx::indexed`] takes for one.
pub(super) fn means_all(wb: &Workbook, arg: &Expr) -> bool {
    let Expr::Array(grid) = arg else {
        return is_all(arg);
    };
    grid.is_one()
        && match grid.first() {
            CellValue::Empty => true,
            CellValue::Number(number) => number.trunc() == 0.,
            CellValue::Bool(is_true) => !is_true,
            CellValue::Error(_) => false,
            text => matches!(
                texts::regional_number(wb, &text.to_plain_string()),
                Some(Ok(number)) if number.trunc() == 0.
            ),
        }
}

/// How many values an `INDEX` has that is told these rows and columns, if one of them is a list in
/// the formula with several of them. There are as many whatever it takes them from.
fn list_size(wb: &Workbook, at: CellCoord, told: &[Expr]) -> Option<(usize, usize)> {
    let mut size = (1, 1);
    for arg in told {
        match arg {
            Expr::Array(grid) => size = (size.0.max(grid.rows), size.1.max(grid.cols)),
            _ if is_always_one(wb, at, arg) => {}
            _ => return None,
        }
    }
    (size != (1, 1)).then_some(size)
}

/// At least how many rows and columns an `INDEX` has that gives several values of a list, and not
/// only one. It can still be an error if there is no such row or column, or for an error that is
/// all of the source.
fn told_size(wb: &Workbook, at: CellCoord, expr: &Expr) -> Option<(usize, usize)> {
    let Expr::Call { name, args } = expr else {
        return None;
    };
    let ([from, told @ ..], "INDEX") = (args.as_slice(), name.as_str()) else {
        return None;
    };
    if !matches!(told.len(), 1 | 2) {
        return None;
    }
    if told.iter().all(|arg| means_all(wb, arg)) {
        return told_size(wb, at, from);
    }
    list_size(wb, at, told).or_else(|| line_size(wb, at, told_size(wb, at, from)?, told))
}

/// The same for one whole row or column of a list with this size.
fn line_size(
    wb: &Workbook,
    at: CellCoord,
    (rows, cols): (usize, usize),
    told: &[Expr],
) -> Option<(usize, usize)> {
    let one = |arg: &Expr| is_always_one(wb, at, arg);
    let all = |arg: &Expr| means_all(wb, arg);
    match told {
        // One number for a single row counts its columns.
        [row] if rows > 1 && cols > 1 && one(row) => Some((1, cols)),
        [row, col] if all(row) && rows > 1 && one(col) => Some((rows, 1)),
        [row, col] if all(col) && cols > 1 && one(row) => Some((1, cols)),
        _ => None,
    }
}

/// Whether an `INDEX` of `from` that is `told` these rows and columns gives all of it, or certainly
/// several values. Then none of them can be an error of the whole, and only their number matters.
pub(crate) fn keeps_list(wb: &Workbook, at: CellCoord, from: &Expr, told: &[Expr]) -> bool {
    if told.iter().all(|arg| means_all(wb, arg)) {
        return true;
    }
    let Some(size) = told_size(wb, at, from) else {
        return false;
    };
    list_size(wb, at, told).is_some() || line_size(wb, at, size, told).is_some()
}

/// Whether an argument has to be worked out as a block even where one value is expected.
pub(super) fn has_blocks(expr: &Expr) -> bool {
    needs_grid(expr, false)
}

/// A legacy multi-cell formula resolves names once at its top-left cell.
/// Projecting it separately at each follower would shift a name again.
pub(super) fn needs_grid(expr: &Expr, legacy_array: bool) -> bool {
    let needs = |arg: &Expr| needs_grid(arg, legacy_array);
    match expr {
        Expr::Name(_) => legacy_array,
        Expr::Array(_) | Expr::Spilled(_) => true,
        Expr::Unary { expr, .. } => needs(expr),
        Expr::Binary { left, rest } => needs(left) || rest.iter().any(|(_, right)| needs(right)),
        Expr::Call { name, args } => {
            matches!(
                name.as_str(),
                BLOCK
                    | "@APPLY"
                    | "REDUCE"
                    | "PERCENTOF"
                    | "LAMBDA"
                    | "ISOMITTED"
                    | "LET"
                    | "XLOOKUP"
                    | "XMATCH"
                    | "SUMPRODUCT"
            ) || is_spilling(name)
                || (name == "INDEX" && args.iter().skip(1).any(is_all))
                // Without a column it gives all of them. What a name has is not known here.
                || (name == "INDEX"
                    && matches!(args.as_slice(), [from, _]
                        if is_table(from) || matches!(from, Expr::Name(_))))
                || args.iter().any(needs)
        }
        _ => false,
    }
}

/// Whether a formula that somebody types fills more than its own cell, or has to work
/// with blocks on its way. Whole columns alone stay one value, that of the same row.
pub(crate) fn gives_block(wb: &Workbook, at: CellCoord, formula: &str) -> bool {
    resolved(wb, at, formula).is_some_and(|expr| is_block(wb, at, &expr))
}

/// The same for a formula that is entered now, also if it only fills more than its own cell for
/// some values of the cells that it reads, as `INDEX(B2:B4,A1)` does for a zero. One in a file
/// that does not say so keeps its one value.
pub(crate) fn can_give_block(wb: &Workbook, at: CellCoord, formula: &str) -> bool {
    resolved(wb, at, formula).is_some_and(|expr| {
        is_block(wb, at, &expr)
            || (seen::may_fill(wb, at, &expr) && !has_whole_line(wb, at, &expr, 0))
    })
}

/// Whether a formula that has the mark keeps its one value while a fallback in it is not used,
/// because nothing but the cells that it reads says whether it is a block. The names of a `LET`
/// are still in it here. Once their values are in their places, a zero from a cell looks like one
/// that is written in the formula.
fn keeps_one(wb: &Workbook, at: CellCoord, formula: &str) -> bool {
    resolved(wb, at, formula).is_some_and(|expr| {
        !is_block(wb, at, &expr) && (!has_blocks(&expr) || seen::may_fill(wb, at, &expr))
    })
}

fn resolved(wb: &Workbook, at: CellCoord, formula: &str) -> Option<Expr> {
    let depth = EvalLimits::default().max_depth;
    let mut expr = wb.parse_formula(formula, depth).ok()?;
    tables::resolve(wb, at, &mut expr);
    Some(expr)
}

fn is_block(wb: &Workbook, at: CellCoord, expr: &Expr) -> bool {
    block(wb, at, expr, &mut Vec::new(), 0, false)
        || match seen::takes_all(wb, at, expr) {
            seen::All::Yes => true,
            // A whole column beside it would not stay one value, also if the block is not used.
            seen::All::Maybe => !has_whole_line(wb, at, expr, 0),
            seen::All::No => false,
        }
        || !lines::is_known(wb, at, &mut expr.clone(), lines::Asked::Result)
}

/// Whether a whole row or column stands for its one cell beside the formula here. Inside of a
/// function it is a [`block`].
fn has_whole_line(wb: &Workbook, at: CellCoord, expr: &Expr, depth: usize) -> bool {
    match expr {
        Expr::RangeRef { .. } => is_whole_line(expr),
        Expr::Name(name) => lines::definition(wb, at, name)
            .filter(|_| depth < 8)
            .is_some_and(|(scope, def)| has_whole_line(wb, (scope, at.1, at.2), &def, depth + 1)),
        Expr::Unary { expr, .. } => has_whole_line(wb, at, expr, depth),
        Expr::Binary { left, rest } => {
            has_whole_line(wb, at, left, depth)
                || rest
                    .iter()
                    .any(|(_, right)| has_whole_line(wb, at, right, depth))
        }
        _ => false,
    }
}

/// Whether this is a range of whole rows or columns.
fn is_whole_line(expr: &Expr) -> bool {
    matches!(expr, Expr::RangeRef { start_row, start_col, end_row, end_col, .. }
        if (*start_row, *end_row) == (0, MAX_EXCEL_ROWS - 1)
            || (*start_col, *end_col) == (0, MAX_EXCEL_COLS - 1))
}

/// `inside` a function whole columns are blocks as well.
fn block(
    wb: &Workbook,
    at: CellCoord,
    expr: &Expr,
    names: &mut Vec<(String, bool)>,
    depth: usize,
    inside: bool,
) -> bool {
    let named_table = |arg: &Expr, names: &[(String, bool)]| {
        matches!(arg, Expr::Name(name)
            if !names.iter().any(|(n, _)| same_name(n, name))
                && lines::definition(wb, at, name).is_some_and(|(_, def)| is_table(&def)))
    };
    match expr {
        Expr::Array(grid) => grid.cells.len() > 1,
        Expr::Spilled(_) => true,
        Expr::RangeRef {
            start_row,
            start_col,
            end_row,
            end_col,
            ..
        } => (start_row, start_col) != (end_row, end_col) && (inside || !is_whole_line(expr)),
        Expr::Name(name) => {
            if let Some((_, block)) = names.iter().rev().find(|(n, _)| same_name(n, name)) {
                return *block;
            }
            lines::definition(wb, at, name)
                .filter(|_| depth < 8)
                .is_some_and(|(scope, def)| {
                    let at = (scope, at.1, at.2);
                    block(wb, at, &def, &mut Vec::new(), depth + 1, inside)
                })
        }
        Expr::Unary { expr, .. } => block(wb, at, expr, names, depth, inside),
        Expr::Binary { left, rest } => {
            block(wb, at, left, names, depth, inside)
                || rest
                    .iter()
                    .any(|(_, right)| block(wb, at, right, names, depth, inside))
        }
        // How many cells they mean is not known before.
        _ if is_moving(expr) => true,
        Expr::Call { name, args } => match name.as_str() {
            "LET" => {
                let known = names.len();
                let mut found = false;
                for (i, arg) in args.iter().enumerate() {
                    if i % 2 == 0 && i + 1 < args.len() {
                        continue;
                    }
                    let is_block = block(wb, at, arg, names, depth, true);
                    match args.get(i.wrapping_sub(1)) {
                        Some(Expr::Name(name)) if i % 2 == 1 => {
                            names.push((name.clone(), is_block));
                            found |= has_blocks(arg) && is_block;
                        }
                        _ => found |= is_block,
                    }
                }
                names.truncate(known);
                found
            }
            "XLOOKUP" => {
                args.iter().any(has_spilling_call)
                    || args
                        .first()
                        .is_some_and(|arg| block(wb, at, arg, names, depth, true))
                    || args.get(2).is_some_and(|arg| {
                        is_table(arg) || is_moving(arg) || named_table(arg, names)
                    })
            }
            "XMATCH" => {
                args.iter().any(has_spilling_call)
                    || args
                        .first()
                        .is_some_and(|arg| block(wb, at, arg, names, depth, true))
            }
            // These two work with blocks in every version of Excel.
            "SUMPRODUCT" | "SINGLE" => args.iter().any(has_spilling_call),
            "INDEX" if args.iter().skip(1).any(|arg| means_all(wb, arg)) => true,
            // The whole row of a table.
            "INDEX" if args.len() == 2 && (is_table(&args[0]) || named_table(&args[0], names)) => {
                true
            }
            "@APPLY" => true,
            name if is_spilling(name) || named_lambda(wb, at, name).is_some() => true,
            _ => args.iter().enumerate().any(|(i, arg)| {
                // `SUM(A1:A3)` is one value and no work for this, `SUM(A1:A3*2)` is.
                let plain = is_reference(arg)
                    || is_moving(arg)
                    || matches!(arg, Expr::Name(_) | Expr::Array(_));
                !(plain && takes_whole(name, i) && !matches!(arg, Expr::Spilled(_)))
                    && !is_one_number(name, arg)
                    && block(wb, at, arg, names, depth, true)
            }),
        },
        _ => false,
    }
}

/// Whether a function is asked for the number of only one row or column, as in
/// `COLUMN(B:B)`.
fn is_one_number(name: &str, arg: &Expr) -> bool {
    match arg {
        Expr::RangeRef {
            start_row, end_row, ..
        } if name == "ROW" => start_row == end_row,
        Expr::RangeRef {
            start_col, end_col, ..
        } if name == "COLUMN" => start_col == end_col,
        _ => false,
    }
}

/// Whether a value that was worked out came from a block, where text and TRUE do not count.
fn from_block(expr: &Expr) -> bool {
    match expr {
        Expr::Array(_) | Expr::Spilled(_) => true,
        Expr::Unary { expr, .. } => from_block(expr),
        Expr::Binary { left, rest } => {
            from_block(left) || rest.iter().any(|(_, right)| from_block(right))
        }
        Expr::Call { name, args } if !is_total(name) => {
            has_blocks(expr)
                && (matches!(name.as_str(), "LET" | "XLOOKUP" | "XMATCH" | "INDEX")
                    || is_spilling(name)
                    || args.iter().any(from_block))
        }
        _ => false,
    }
}

/// Functions that make one value out of all that they are given.
pub(super) fn is_total(name: &str) -> bool {
    takes_whole(name, 0) && !is_spilling(name) && !needs_one(name)
}

/// Functions that have a value for each one that they are asked for.
fn needs_one(name: &str) -> bool {
    database::handles(name)
        || matches!(
            name,
            "INDEX"
                | "SINGLE"
                | "COUNTIF"
                | "SUMIF"
                | "AVERAGEIF"
                | "COUNTIFS"
                | "SUMIFS"
                | "AVERAGEIFS"
                | "MAXIFS"
                | "MINIFS"
        )
        || statistics::has_several(name)
}

fn has_spilling_call(expr: &Expr) -> bool {
    match expr {
        Expr::Spilled(_) => true,
        Expr::Unary { expr, .. } => has_spilling_call(expr),
        Expr::Binary { left, rest } => {
            has_spilling_call(left) || rest.iter().any(|(_, right)| has_spilling_call(right))
        }
        Expr::Call { name, args } => is_spilling(name) || args.iter().any(has_spilling_call),
        _ => false,
    }
}

pub(super) fn same_name(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || (!a.is_ascii() && a.to_lowercase() == b.to_lowercase())
}

/// A value as a part of a formula.
pub(super) fn literal(value: &CellValue) -> Expr {
    match value {
        CellValue::Number(n) => Expr::Number(*n),
        CellValue::Text(text) => Expr::Text(text.clone()),
        CellValue::Bool(b) => Expr::Bool(*b),
        CellValue::Error(error) => Expr::Error(*error),
        CellValue::Empty | CellValue::RichText(_) => {
            Expr::Array(Arc::new(Grid::one(value.clone())))
        }
    }
}

/// Cells as a part of a formula.
pub(super) fn reference(wb: &Workbook, (sheet, r1, c1, r2, c2): RangeKey) -> Expr {
    let sheet = wb.sheets.get(sheet).map(|sheet| sheet.name.clone());
    if (r1, c1) == (r2, c2) {
        return Expr::CellRef {
            sheet,
            row: r1,
            col: c1,
        };
    }
    Expr::RangeRef {
        sheet,
        start_row: r1,
        start_col: c1,
        end_row: r2,
        end_col: c2,
    }
}

/// How many numbers of rows are kept if the last cell of the sheet is too far down.
const NUMBERS_KEPT: u32 = 1_000;

/// The number that `ROW(A:A)` has in all the rows after the data, a different one in each.
/// Only what does not depend on it is known. Whether it can be an error is told apart in [`open`].
pub(super) fn unknown(value: &CellValue) -> bool {
    matches!(value, CellValue::Number(n) if n.is_nan())
}

/// A value that was worked out, in the place of its formula. Cells stay cells.
fn in_place(wb: &Workbook, grid: Grid) -> Expr {
    match grid.place {
        Some(range) => reference(wb, range),
        None if grid.is_one() => literal(&grid.first()),
        None => Expr::Array(Arc::new(grid)),
    }
}

/// Put `value` where a formula uses `name`, and count the parts that were looked at. Copies of a
/// `LAMBDA` count more. They end at [`MOST_COPIED`], and then the result must not be used.
pub(super) fn substitute(expr: &mut Expr, name: &str, value: &Expr, work: &mut u64) {
    let copy = if lambda::is_lambda(value) {
        lambda::parts(value).saturating_mul(lambda::WORK_PER_COPY)
    } else {
        0
    };
    substitute_part(expr, name, (value, copy), work);
}

fn substitute_part(expr: &mut Expr, name: &str, value: (&Expr, u64), work: &mut u64) {
    if value.1 > 0 && *work > MOST_COPIED {
        return;
    }
    *work += 1;
    let substitute = substitute_part;
    match expr {
        Expr::Name(n) if same_name(lambda::plain(n), lambda::plain(name)) => {
            *work += value.1;
            if value.1 == 0 || *work <= MOST_COPIED {
                *expr = value.0.clone();
            }
        }
        Expr::Unary { expr, .. } => substitute(expr, name, value, work),
        Expr::Binary { left, rest } => {
            substitute(left, name, value, work);
            for (_, right) in rest {
                substitute(right, name, value, work);
            }
        }
        Expr::Call { name: call, args } => {
            if call == "LAMBDA" {
                if let Some((body, parameters)) = args.split_last_mut() {
                    let shadows = parameters.iter().any(|p| {
                        matches!(p, Expr::Name(n) if same_name(lambda::plain(n), lambda::plain(name)))
                    });
                    if !shadows {
                        substitute(body, name, value, work);
                    }
                }
                return;
            }
            let is_let = call == "LET";
            let last = args.len().saturating_sub(1);
            let mut again = false;
            for (i, arg) in args.iter_mut().enumerate() {
                if is_let && i % 2 == 0 && i < last {
                    // From its own value on, the inner name is what counts.
                    again |= matches!(arg, Expr::Name(n)
                        if same_name(lambda::plain(n), lambda::plain(name)));
                    continue;
                }
                substitute(arg, name, value, work);
                if again {
                    break;
                }
            }
        }
        _ => {}
    }
}

/// The order of `SORT`: numbers, texts, FALSE and TRUE, errors. Blank cells are always
/// at the end.
#[derive(PartialEq, Clone)]
enum SortKey {
    Number(f64),
    Text(String),
    Bool(bool),
    Error,
    Blank,
}

impl SortKey {
    fn of(value: &CellValue) -> Self {
        match value {
            CellValue::Empty => Self::Blank,
            CellValue::Number(n) => Self::Number(*n),
            CellValue::Bool(b) => Self::Bool(*b),
            CellValue::Error(_) => Self::Error,
            text => Self::Text(text.to_plain_string()),
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Number(_) => 0,
            Self::Text(_) => 1,
            Self::Bool(_) => 2,
            Self::Error => 3,
            Self::Blank => 4,
        }
    }

    fn order(
        &self,
        other: &Self,
        down: bool,
        texts: impl Fn(&str, &str) -> std::cmp::Ordering,
    ) -> std::cmp::Ordering {
        use std::cmp::Ordering::Equal;
        let order = match (self, other) {
            (Self::Number(a), Self::Number(b)) if a == b => Equal,
            (Self::Number(a), Self::Number(b)) => a.total_cmp(b),
            (Self::Text(a), Self::Text(b)) => texts(a, b),
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        };
        if down && *self != Self::Blank && *other != Self::Blank {
            order.reverse()
        } else {
            order
        }
    }
}

/// The rows of a block in the order of their keys, the first key first.
fn sorted(rows: usize, keys: &[(Vec<SortKey>, bool)]) -> Vec<usize> {
    let texts = TextOrder::new();
    let mut order: Vec<usize> = (0..rows).collect();
    order.sort_by(|&a, &b| {
        keys.iter()
            .map(|(key, down)| key[a].order(&key[b], *down, |a, b| texts.compare(a, b)))
            .find(|order| order.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    order
}

/// What makes two rows the same for `UNIQUE`, which does not see upper and lower case.
fn row_key(row: &[CellValue]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for value in row {
        let _ = match value {
            CellValue::Empty => write!(out, "e;"),
            CellValue::Number(n) => write!(out, "n{};", crate::decimal::to_15_digits(*n) + 0.),
            CellValue::Bool(b) => write!(out, "b{b};"),
            CellValue::Error(e) => write!(out, "x{e};"),
            text => {
                let text = text.to_plain_string().to_lowercase();
                write!(out, "t{}:{text};", text.len())
            }
        };
    }
    out
}

/// A block, or the cells that hold it. Large ranges are only read where they are needed.
pub(super) enum Source {
    Cells(RangeKey),
    Block(Grid),
}

impl Source {
    pub(super) fn size(&self) -> (usize, usize) {
        match self {
            Self::Cells((_, r1, c1, r2, c2)) => ((r2 - r1) as usize + 1, (c2 - c1) as usize + 1),
            Self::Block(grid) => grid.size(),
        }
    }

    /// One row and column of it, or all of them.
    fn part(&self, row: Option<usize>, col: Option<usize>) -> Self {
        match self {
            Self::Cells((sheet, r1, c1, r2, c2)) => {
                let (r1, r2) = row.map_or((*r1, *r2), |row| (r1 + row as u32, r1 + row as u32));
                let (c1, c2) = col.map_or((*c1, *c2), |col| (c1 + col as u32, c1 + col as u32));
                Self::Cells((*sheet, r1, c1, r2, c2))
            }
            Self::Block(grid) => {
                let one = |index: usize, len: usize| {
                    let index = index.min(len - 1);
                    (index..index + 1, 0)
                };
                let (rows, more_rows) =
                    row.map_or((0..grid.rows, grid.more_rows), |row| one(row, grid.rows));
                let (cols, more_cols) =
                    col.map_or((0..grid.cols, grid.more_cols), |col| one(col, grid.cols));
                let (height, width) = (rows.len(), cols.len());
                let cells = rows
                    .flat_map(|row| cols.clone().map(move |col| grid.at(row, col).clone()))
                    .collect();
                Self::Block(Grid {
                    more_rows,
                    more_cols,
                    ..Grid::new(height, width, cells)
                })
            }
        }
    }

    /// The same with the numbers of `ROW(A:A)` that go on after the ones that are kept.
    fn part_given(&self, row: Option<usize>, col: Option<usize>) -> Self {
        let Self::Block(grid) = self else {
            return self.part(row, col);
        };
        let (rows, more_rows) = row.map_or((0..grid.rows, grid.more_rows), |row| (row..row + 1, 0));
        let (cols, more_cols) = col.map_or((0..grid.cols, grid.more_cols), |col| (col..col + 1, 0));
        let mut cells = Vec::with_capacity(rows.len() * cols.len());
        for r in rows.clone() {
            for c in cols.clone() {
                let cut = (
                    more_rows > 0 && r + 1 == grid.rows,
                    more_cols > 0 && c + 1 == grid.cols,
                );
                cells.push(grid.given(r, c, cut));
            }
        }
        let is_whole = |down: bool| if down { row.is_none() } else { col.is_none() };
        Self::Block(Grid {
            more_rows,
            more_cols,
            counts: grid.counts.filter(|&(down, _)| is_whole(down)),
            ..Grid::new(rows.len(), cols.len(), cells)
        })
    }
}

impl EvalCtx<'_, '_> {
    /// Everything that a formula gives, where [`Self::eval_expr`] gives one value.
    pub(super) fn grid(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Grid {
        if let Some(error) = self.tick() {
            return Grid::error(error);
        }
        self.depth += 1;
        let grid = if self.depth > self.limits.max_depth {
            Grid::error(self.hit_limit())
        } else {
            self.grid_inner(wb, at, expr)
        };
        self.depth -= 1;
        grid
    }

    pub(super) fn grid_inner(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Grid {
        match expr {
            Expr::Array(grid) => (**grid).clone(),
            Expr::CellRef { .. } => Grid {
                place: self.resolve_range_bounds(wb, at, expr),
                ..Grid::one(self.eval_expr(wb, at.0, at.1, at.2, expr))
            },
            Expr::RangeRef { .. } | Expr::Spilled(_) => {
                match self.resolve_range_bounds(wb, at, expr) {
                    Some(range) => self.cells(wb, range),
                    None => Grid::error(CellError::Ref),
                }
            }
            Expr::Name(name) => match lines::definition(wb, at, name) {
                Some((scope, def)) => self.grid(wb, (scope, at.1, at.2), &def),
                None => Grid::one(self.eval_expr(wb, at.0, at.1, at.2, expr)),
            },
            Expr::Unary { op, expr } => {
                let grid = self.grid(wb, at, expr);
                self.each(&[&grid], |ctx, values| ctx.changed(wb, *op, &values[0]))
            }
            Expr::Binary { left, rest } => {
                let mut left = self.grid(wb, at, left);
                for (op, right) in rest {
                    let right = self.grid(wb, at, right);
                    left = self.each(&[&left, &right], |ctx, values| {
                        ctx.combined(wb, *op, &values[0], &values[1])
                    });
                }
                left
            }
            Expr::Call { name, .. } if name == TOO_MUCH => Grid::error(self.hit_limit()),
            Expr::Call { name, args } => self.call(wb, at, name, args),
            _ => Grid::one(self.eval_expr(wb, at.0, at.1, at.2, expr)),
        }
    }

    /// A value with an operator for it alone. What comes of one that is not known is not known.
    pub(super) fn changed(&mut self, wb: &Workbook, op: UnaryOp, value: &CellValue) -> CellValue {
        if unknown(value) {
            return open::of_one(op, value);
        }
        self.eval_unary(wb, op, value)
    }

    /// Two values with an operator between them, each of which can be one that is not known.
    pub(super) fn combined(
        &mut self,
        wb: &Workbook,
        op: BinaryOp,
        a: &CellValue,
        b: &CellValue,
    ) -> CellValue {
        if let Some(error) = open::first_error([a, b]) {
            return error;
        }
        match (a, b) {
            (a, b) if unknown(a) || unknown(b) => match op {
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Pow => {
                    let (a, b) = (self.coerce_number(wb, a), self.coerce_number(wb, b));
                    open::of_two(op, a, b)
                }
                BinaryOp::Concat => open::joined(),
                _ => open::compared(a, b),
            },
            (a, b) => self.eval_binary(wb, op, a.clone(), b.clone()),
        }
    }

    /// The values of a range. After the data, a whole column has only one blank cell for
    /// all the others.
    fn cells(&mut self, wb: &Workbook, range: RangeKey) -> Grid {
        let (sheet, r1, c1, r2, c2) = range;
        // Cells that a formula may fill can look empty after the data.
        self.reads_range(range);
        let (end_row, end_col) = self.used_range_end(wb, range);
        let expr = Expr::RangeRef {
            sheet: None,
            start_row: r1,
            start_col: c1,
            end_row,
            end_col,
        };
        let cells = if (r1, c1) == (end_row, end_col) {
            vec![self.cell(wb, sheet, (r1, c1))]
        } else {
            self.collect_range_values(wb, sheet, &expr, true)
        };
        let (rows, cols) = ((end_row - r1) as usize + 1, (end_col - c1) as usize + 1);
        if cells.len() != rows * cols {
            return Grid::one(cells.into_iter().next().unwrap_or_default());
        }
        Grid {
            more_rows: (r2 - end_row) as usize,
            more_cols: (c2 - end_col) as usize,
            place: Some(range),
            ..Grid::new(rows, cols, cells)
        }
    }

    /// Work out one value for each place, with a single row, column or value repeated.
    fn each(
        &mut self,
        grids: &[&Grid],
        mut value: impl FnMut(&mut Self, &[CellValue]) -> CellValue,
    ) -> Grid {
        let rows = common(grids.iter().map(|g| (g.rows, g.more_rows)));
        let cols = common(grids.iter().map(|g| (g.cols, g.more_cols)));
        let (Some((rows, more_rows)), Some((cols, more_cols))) = (rows, cols) else {
            self.unsupported = true;
            return Grid::error(CellError::Na);
        };
        if rows.saturating_mul(cols) > self.limits.max_range_elements {
            return Grid::error(self.hit_limit());
        }
        let mut cells = Vec::with_capacity(rows * cols);
        let mut values = Vec::with_capacity(grids.len());
        for row in 0..rows {
            for col in 0..cols {
                if let Some(error) = self.tick() {
                    return Grid::error(error);
                }
                let cut = (
                    more_rows > 0 && row + 1 == rows,
                    more_cols > 0 && col + 1 == cols,
                );
                values.clear();
                values.extend(grids.iter().map(|grid| grid.given(row, col, cut)));
                cells.push(value(self, &values));
            }
        }
        Grid {
            more_rows,
            more_cols,
            ..Grid::new(rows, cols, cells)
        }
    }

    /// The values in the same places of two blocks, and whether they stand for others that are
    /// not kept. The blocks have one size, or at least as many values.
    pub(super) fn beside_each_other(
        &mut self,
        a: &Grid,
        b: &Grid,
    ) -> Attempt<Vec<(CellValue, CellValue, bool)>> {
        if a.size() != b.size() {
            if a.is_cut() || b.is_cut() || a.cells.len() != b.cells.len() {
                return Err(CellError::Na);
            }
            let pairs = a.cells.iter().zip(&b.cells);
            return Ok(pairs.map(|(a, b)| (a.clone(), b.clone(), false)).collect());
        }
        let rows = common([(a.rows, a.more_rows), (b.rows, b.more_rows)].into_iter());
        let cols = common([(a.cols, a.more_cols), (b.cols, b.more_cols)].into_iter());
        let (Some((rows, more_rows)), Some((cols, more_cols))) = (rows, cols) else {
            return Err(CellError::Na);
        };
        if rows.saturating_mul(cols) > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        if let Some(error) = self.charge_work((rows * cols) as u64) {
            return Err(error);
        }
        let mut pairs = Vec::with_capacity(rows * cols);
        for row in 0..rows {
            for col in 0..cols {
                let cut = (
                    more_rows > 0 && row + 1 == rows,
                    more_cols > 0 && col + 1 == cols,
                );
                pairs.push((
                    a.given(row, col, cut),
                    b.given(row, col, cut),
                    cut.0 || cut.1,
                ));
            }
        }
        Ok(pairs)
    }

    /// Whether [`keeps_one`] is true for the formula that is worked out with its mark now.
    fn is_one_by_now(&self, wb: &Workbook) -> bool {
        let Some(at) = self.filling else {
            return false;
        };
        let cell = wb
            .sheets
            .get(at.0)
            .and_then(|sheet| sheet.get_cell(at.1, at.2));
        let formula = cell.and_then(|cell| cell.formula.as_deref());
        formula.is_some_and(|formula| keeps_one(wb, at, formula))
    }

    /// The value of a part that works with blocks, where one value is expected.
    pub(super) fn one_of(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> CellValue {
        let grid = self.grid_inner(wb, at, expr);
        // Which one of several Excel takes depends on where they come from.
        self.unsupported |= !grid.is_one() && !is_block_formula(expr);
        grid.first()
    }

    fn call(&mut self, wb: &Workbook, at: CellCoord, name: &str, args: &[Expr]) -> Grid {
        if let Some(result) = self.lambda_call(wb, at, name, args) {
            return result.unwrap_or_else(Grid::error);
        }
        self.unsupported |= !known_gaps(name, args);
        let result = match name {
            BLOCK => match args {
                [expr] => return self.grid(wb, at, expr),
                _ => Err(CellError::Value),
            },
            PARTS => {
                self.unsupported = true;
                match args {
                    [expr] => return self.grid(wb, at, expr),
                    _ => Err(CellError::Value),
                }
            }
            "FILTERXML" => self.filter_xml(wb, at, args),
            "FILTER" => self.filter(wb, at, args),
            "SORT" => self.sort(wb, at, args),
            "SORTBY" => self.sort_by(wb, at, args),
            "UNIQUE" => self.unique(wb, at, args),
            "SEQUENCE" => self.sequence(wb, at, args),
            "MMULT" | "MINVERSE" | "MUNIT" | "MDETERM" => self.matrix(wb, at, name, args),
            "AGGREGATE" => return Grid::one(self.eval_function(wb, at.0, at.1, at.2, name, args)),
            "RANDARRAY" => self.rand_array(wb, at, args),
            "FREQUENCY" => self.frequency(wb, at, args),
            "MODE.MULT" => self.modes(wb, at, args),
            "TREND" => self.trend(wb, at, args),
            "GROWTH" | "LINEST" | "LOGEST" => self.regression(wb, at, name, args),
            "TEXTSPLIT" => self.text_split(wb, at, args),
            "REGEXEXTRACT" if args.len() == 3 || args.len() == 4 => {
                match self.setting(wb, at, args, 2, 0.) {
                    // Then it has one result for each text.
                    Ok(0.) => return self.one_by_one(wb, at, name, args),
                    Ok(mode) => self.extracted(wb, at, args, mode),
                    Err(error) => Err(error),
                }
            }
            "TAKE" | "DROP" | "EXPAND" | "CHOOSECOLS" | "CHOOSEROWS" | "HSTACK" | "VSTACK"
            | "TOCOL" | "TOROW" | "WRAPCOLS" | "WRAPROWS" | "TRIMRANGE" => {
                self.shape(wb, at, name, args)
            }
            "TRANSPOSE" => match args {
                [arg] => Ok(self.grid(wb, at, arg).transposed()),
                _ => Err(CellError::Value),
            },
            "LET" => match self.without_names(wb, at, args, None) {
                Ok(expr) => Ok(self.grid(wb, at, &expr)),
                Err(error) => Err(error),
            },
            "XLOOKUP" => self.xlookup(wb, at, args),
            "XMATCH" => self.xmatch(wb, at, args),
            "SUMPRODUCT" => self.sum_product(wb, at, args).map(Grid::one),
            "INDEX" if (2..=3).contains(&args.len()) => self.index(wb, at, args),
            "IF" if (2..=3).contains(&args.len()) => {
                let test = self.grid(wb, at, &args[0]);
                if !test.is_one() {
                    return self.one_by_one(wb, at, name, args);
                }
                match coerce_bool(&test.first()) {
                    _ if is_error(&test.first()) => Ok(Grid::one(test.first())),
                    _ if unknown(&test.first()) => self.not_chosen(wb, at, &args[1..]),
                    Ok(true) => Ok(self.chosen(wb, at, &args[1])),
                    Ok(false) => Ok(match args.get(2) {
                        Some(arg) => self.chosen(wb, at, arg),
                        None => Grid::one(CellValue::Bool(false)),
                    }),
                    Err(error) => Err(error),
                }
            }
            "CHOOSE" if args.len() > 1 => {
                let which = self.grid(wb, at, &args[0]);
                if !which.is_one() {
                    return self.one_by_one(wb, at, name, args);
                }
                match self.coerce_number(wb, &which.first()) {
                    _ if is_error(&which.first()) => Ok(Grid::one(which.first())),
                    _ if unknown(&which.first()) => self.not_chosen(wb, at, &args[1..]),
                    Ok(n) if n >= 1. && n < args.len() as f64 => {
                        Ok(self.chosen(wb, at, &args[n as usize]))
                    }
                    Ok(_) => Err(CellError::Value),
                    Err(error) => Err(error),
                }
            }
            "IFERROR" | "IFNA" if args.len() == 2 => {
                let value = self.grid(wb, at, &args[0]);
                let is_caught = |value: &CellValue| match value {
                    CellValue::Error(CellError::Na) => true,
                    value => name == "IFERROR" && is_error(value),
                };
                // An error that is left can still be #N/A if nobody knows which one it is.
                let left = |value: &CellValue| match value {
                    value if unknown(value) && is_error(value) => open::anything(),
                    value => value.clone(),
                };
                if !value.is_one() {
                    // One value has no size that counts. If nothing needs it, it is left alone as
                    // beside a single value, and so is what is not known about it.
                    if !value.cells.iter().any(is_caught) && seen::is_always_one(wb, at, &args[1]) {
                        return self.each(&[&value], |_, values| left(&values[0]));
                    }
                    // Its size counts as well, and where the value has no more rows or columns
                    // there is #N/A. That cannot be seen before, as an `INDEX` in it can get a
                    // zero from a cell. Only the size is needed of values that are not used, also
                    // if nothing else is known about them.
                    let before = std::mem::take(&mut self.unsupported);
                    let fallback = self.grid(wb, at, &args[1]);
                    if std::mem::replace(&mut self.unsupported, before) {
                        if let Some(result) = self.beside_open(wb, at, &value, &args[1], is_caught)
                        {
                            return result;
                        }
                        self.unsupported = true;
                    }
                    return self.each(&[&value, &fallback], |_, values| {
                        if is_caught(&values[0]) {
                            values[1].clone()
                        } else {
                            left(&values[0])
                        }
                    });
                }
                if is_caught(&value.first()) {
                    return self.grid(wb, at, &args[1]);
                }
                // What is made of one number for many can be an error for some of them.
                if can_be_error(&value.first()) {
                    let found = self.not_chosen(wb, at, &args[1..]);
                    return found.unwrap_or_else(Grid::error);
                }
                // Whether one value is repeated for a block here is not described. A formula that
                // only fills other cells for some values keeps the one that it has without them.
                self.unsupported |= seen::can_fill(wb, at, &args[1]) && !self.is_one_by_now(wb);
                Ok(value)
            }
            "ROWS" | "COLUMNS" if args.len() == 1 => {
                return Grid::one(self.line_count(wb, at, name, &args[0]));
            }
            "ROW" | "COLUMN" => match args {
                [arg] => self.numbers(wb, at, name == "ROW", arg),
                _ => return Grid::one(self.eval_function(wb, at.0, at.1, at.2, name, args)),
            },
            _ => return self.one_by_one(wb, at, name, args),
        };
        result.unwrap_or_else(Grid::error)
    }

    /// How many rows or columns `ROWS` or `COLUMNS` finds. No cell is read for that.
    pub(super) fn line_count(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        arg: &Expr,
    ) -> CellValue {
        let source = self.source_for(wb, at, arg, true);
        if let Source::Block(grid) = &source {
            if let [CellValue::Error(error)] = grid.cells.as_slice() {
                return CellValue::Error(*error);
            }
            // An error has no rows, and what can be one may have none.
            if grid.is_one() && can_be_error(&grid.first()) {
                return grid.first();
            }
        }
        let (rows, cols) = source.size();
        let count = if name == "ROWS" { rows } else { cols };
        CellValue::Number(count as f64)
    }

    /// What there is instead of one of these parts if it is not known which one counts: a value that
    /// is not known either and can be an error. It is only one value if each of them is, and otherwise
    /// nobody knows how many there are.
    fn not_chosen(&mut self, wb: &Workbook, at: CellCoord, choices: &[Expr]) -> Attempt<Grid> {
        let work: u64 = choices.iter().map(parts).sum();
        if let Some(error) = self.charge_work(work) {
            return Err(error);
        }
        let is_one = |choice: &Expr| seen::is_always_one(wb, at, choice);
        self.unsupported |= !choices.iter().all(is_one);
        Ok(Grid::one(open::anything()))
    }

    /// A result that a function was told. One that is left out is zero.
    fn chosen(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Grid {
        match arg {
            Expr::Missing => Grid::one(CellValue::Number(0.)),
            _ => self.grid(wb, at, arg),
        }
    }

    /// The number of each row, or of each column, of some cells.
    fn numbers(&mut self, wb: &Workbook, at: CellCoord, down: bool, arg: &Expr) -> Attempt<Grid> {
        let (sheet, r1, c1, r2, c2) = match self.source(wb, at, arg) {
            Source::Cells(range) => range,
            Source::Block(grid) => {
                if let [CellValue::Error(error)] = grid.cells.as_slice() {
                    return Err(*error);
                }
                self.unsupported = true;
                return Err(CellError::Ref);
            }
        };
        let (end_row, end_col) = used_sheet_end(wb, sheet, r2, c2);
        let (from, mut to, last) = if down {
            (r1, end_row.max(r1), r2)
        } else {
            (c1, end_col.max(c1), c2)
        };
        let max = self.limits.max_range_elements;
        if (to - from) as usize >= max && max > 0 {
            // One cell far down, or in the last row of all. The numbers go on with the values
            // that they are put together with.
            to = from + NUMBERS_KEPT.min(u32::try_from(max - 1).unwrap_or(NUMBERS_KEPT));
        }
        let len = (to - from) as usize + 1;
        if len > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        if let Some(error) = self.charge_work(len as u64) {
            return Err(error);
        }
        let mut cells: Vec<_> = (from..=to)
            .map(|i| CellValue::Number(f64::from(i) + 1.))
            .collect();
        if to < last {
            // One value for many different ones.
            cells[len - 1] = CellValue::Number(SOME_ROW);
        }
        let column = Grid {
            more_rows: (last - to) as usize,
            counts: (to < last).then_some((true, from + 1)),
            ..Grid::new(len, 1, cells)
        };
        Ok(if down { column } else { column.transposed() })
    }

    /// Numbers that go on, with a place for each one.
    pub(super) fn all_numbers(&mut self, grid: &Grid) -> Attempt<Grid> {
        let (rows, cols) = grid.size();
        let size = rows.saturating_mul(cols);
        if size > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        if let Some(error) = self.charge_work(size as u64) {
            return Err(error);
        }
        let cells = (0..size)
            .map(|i| grid.given(i / cols, i % cols, (false, false)))
            .collect();
        Ok(Grid::new(rows, cols, cells))
    }

    /// The products of the values in the same place, added up. It works with blocks without
    /// being told to, in every Excel.
    fn sum_product(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<CellValue> {
        let mut sources = Vec::with_capacity(args.len());
        for arg in args {
            let source = self.reached(wb, at, arg);
            if self.limit_hit {
                return Err(CellError::Limit);
            }
            sources.push(source);
        }
        let size = sources.first().ok_or(CellError::Value)?.size();
        if sources.iter().any(|source| source.size() != size) {
            // An error says more than that.
            let is_open = |source: &Source| match source {
                Source::Block(grid) => grid.is_one() && can_be_error(&grid.first()),
                Source::Cells(_) => false,
            };
            if sources.iter().any(is_open) {
                return Ok(open::some_error());
            }
            let mut error = None;
            for source in &sources {
                error = error.or(self.only_error(wb, source));
            }
            return Err(error.unwrap_or(CellError::Value));
        }
        let ranges = sources.iter().map(|source| match source {
            Source::Cells(range) => Some(*range),
            Source::Block(_) => None,
        });
        if let Some(ranges) = ranges.collect::<Option<Vec<_>>>() {
            return self.sum_cells(wb, &ranges);
        }
        let mut grids = Vec::with_capacity(sources.len());
        for source in sources {
            grids.push(match source {
                Source::Cells(range) => self.cells(wb, range),
                Source::Block(grid) => grid,
            });
            if self.limit_hit {
                return Err(CellError::Limit);
            }
        }
        let rows = common(grids.iter().map(|grid| (grid.rows, grid.more_rows)));
        let cols = common(grids.iter().map(|grid| (grid.cols, grid.more_cols)));
        let (Some((rows, more_rows)), Some((cols, more_cols))) = (rows, cols) else {
            self.unsupported = true;
            return Err(CellError::Value);
        };
        if rows.saturating_mul(cols) > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        let mut total = 0.;
        for index in 0..rows * cols {
            if let Some(error) = self.tick() {
                return Err(error);
            }
            let (row, col) = (index / cols, index % cols);
            let cut = (
                more_rows > 0 && row + 1 == rows,
                more_cols > 0 && col + 1 == cols,
            );
            let mut product = 1.;
            let mut nothing = false;
            for grid in &grids {
                let value = grid.given(row, col, cut);
                // Also beside a zero an error is the result.
                if is_error(&value) && unknown(&value) {
                    return Ok(value);
                }
                self.unsupported |= can_be_error(&value);
                match value {
                    CellValue::Error(error) => return Err(error),
                    CellValue::Number(n) => {
                        nothing |= n == 0.;
                        product *= n;
                    }
                    _ => nothing = true,
                }
            }
            if nothing {
                continue;
            }
            // It would have to be added once more for each row that is not kept.
            self.unsupported |= product.is_nan() || cut.0 || cut.1;
            total += product;
        }
        if !total.is_finite() {
            return Err(CellError::Num);
        }
        Ok(CellValue::Number(total))
    }

    /// `SUMPRODUCT(A:A,B:B)` with ranges of one size. Only a row with a number in each of them
    /// adds something, so the cells that are there say everything.
    fn sum_cells(&mut self, wb: &Workbook, ranges: &[RangeKey]) -> Attempt<CellValue> {
        let mut first_error: Option<((u32, u32), CellError)> = None;
        let mut total = 0.;
        let mut read = 0;
        for (index, &range) in ranges.iter().enumerate() {
            self.reads_range(range);
            let (s, r1, c1, r2, c2) = range;
            let sheet = wb.sheets.get(s).ok_or(CellError::Ref)?;
            for (&(row, col), _) in sheet.cells.scan_range((r1, 0)..=(r2, u32::MAX)) {
                if !(c1..=c2).contains(&col) {
                    if let Some(error) = self.tick_skip() {
                        return Err(error);
                    }
                    continue;
                }
                if let Some(error) = self.tick() {
                    return Err(error);
                }
                read += 1;
                if read > self.limits.max_range_elements {
                    return Err(self.hit_limit());
                }
                let place = (row - r1, col - c1);
                let mut product = match self.cell(wb, s, (row, col)) {
                    CellValue::Error(error) => {
                        if first_error.is_none_or(|(at, _)| place < at) {
                            first_error = Some((place, error));
                        }
                        continue;
                    }
                    CellValue::Number(n) if index == 0 => n,
                    _ => continue,
                };
                let mut nothing = product == 0.;
                for &(s, r1, c1, ..) in &ranges[1..] {
                    match self.cell(wb, s, (r1 + place.0, c1 + place.1)) {
                        CellValue::Number(n) => {
                            nothing |= n == 0.;
                            product *= n;
                        }
                        _ => nothing = true,
                    }
                }
                if !nothing {
                    total += product;
                }
            }
        }
        tracing::trace!(ranges = ranges.len(), read, "products of cells");
        if let Some((_, error)) = first_error {
            return Err(error);
        }
        if !total.is_finite() {
            return Err(CellError::Num);
        }
        Ok(CellValue::Number(total))
    }

    /// The error of an argument that is nothing else.
    fn only_error(&mut self, wb: &Workbook, source: &Source) -> Option<CellError> {
        let value = match source {
            Source::Cells((s, r1, c1, r2, c2)) if (r1, c1) == (r2, c2) => {
                self.cell(wb, *s, (*r1, *c1))
            }
            Source::Block(grid) if grid.cells.len() == 1 => grid.first(),
            _ => return None,
        };
        match value {
            CellValue::Error(error) => Some(error),
            _ => None,
        }
    }

    /// An argument that a function takes as a whole, as a reference or a block.
    pub(super) fn whole(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        arg: &Expr,
        skips_blanks: bool,
    ) -> Expr {
        let text = matches!(
            name,
            "TEXTJOIN" | "CONCAT" | "ARRAYTOTEXT" | "TEXTAFTER" | "TEXTBEFORE"
        );
        if is_reference(arg) || names_cells(wb, at, arg) {
            if name == "TEXTJOIN" && !skips_blanks {
                let (_, r1, c1, r2, c2) = self
                    .resolve_range_bounds(wb, at, arg)
                    .unwrap_or((at.0, 0, 0, 0, 0));
                // A text for each of a million blank cells is not one that is wanted.
                self.unsupported |= r2 - r1 + 1 == MAX_EXCEL_ROWS || c2 - c1 + 1 == MAX_EXCEL_COLS;
            }
            return arg.clone();
        }
        if let Some(numbers) = self.line_numbers(wb, at, name, arg) {
            return numbers;
        }
        let mut grid = match self.reached(wb, at, arg) {
            Source::Cells(range) => return reference(wb, range),
            Source::Block(grid) => grid,
        };
        if let [CellValue::Error(error)] = grid.cells.as_slice() {
            return Expr::Error(*error);
        }
        if needs_cells(name) {
            self.unsupported = true;
            return Expr::Error(CellError::Value);
        }
        // Text and TRUE count in a function, but not in a block.
        if grid.is_one() && !from_block(arg) {
            return literal(&grid.first());
        }
        if matches!(
            name,
            "INDEX" | "MATCH" | "VLOOKUP" | "HLOOKUP" | "LOOKUP" | "SINGLE"
        ) {
            return Expr::Array(Arc::new(grid));
        }
        // A blank that is passed on is the zero that it shows.
        for value in &mut grid.cells {
            if value.is_empty() {
                self.unsupported |= text || matches!(name, "AND" | "OR" | "XOR");
                *value = CellValue::Number(0.);
            }
        }
        // Whatever the number is, it counts as one. Those two look themselves at what can be an error.
        if !matches!(name, "COUNT" | "COUNTA") {
            self.unsupported |= grid.cells.iter().any(unknown);
        }
        let (rows, cols) = (grid.rows, grid.cols);
        for (index, value) in grid.cells.iter().enumerate() {
            let kept_once = (grid.more_rows > 0 && index / cols + 1 == rows)
                || (grid.more_cols > 0 && index % cols + 1 == cols);
            if !kept_once {
                continue;
            }
            // Whether it is the same to have it once and to have it many times.
            let same = match (name, value) {
                // It counts none of them.
                ("COUNT", value) if is_open_truth(value) => true,
                (_, value) if unknown(value) => false,
                ("ARRAYTOTEXT", _) => false,
                ("COUNTA" | "XOR", _) => false,
                (name, _) if statistics::counts_text(name) => false,
                (_, CellValue::Error(_)) => true,
                ("TEXTJOIN" | "CONCAT", CellValue::Text(t)) => {
                    t.is_empty() && (skips_blanks || name == "CONCAT")
                }
                ("TEXTJOIN" | "CONCAT", _) => false,
                ("SUM", CellValue::Number(n)) => *n == 0.,
                ("PRODUCT", CellValue::Number(n)) => *n == 0. || *n == 1.,
                ("MIN" | "MAX" | "AND" | "OR", _) => true,
                (_, CellValue::Number(_)) => false,
                _ => true,
            };
            self.unsupported |= !same;
        }
        Expr::Array(Arc::new(grid))
    }

    /// `SUM(ROW(A:A))` without a list of a million numbers: they go up by one, so the first
    /// and the last one say everything.
    fn line_numbers(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        arg: &Expr,
    ) -> Option<Expr> {
        let Expr::Call { name: of, args } = arg else {
            return None;
        };
        let ([range], true, true) = (
            args.as_slice(),
            matches!(of.as_str(), "ROW" | "COLUMN"),
            matches!(name, "SUM" | "MIN" | "MAX"),
        ) else {
            return None;
        };
        let (_, r1, c1, r2, c2) = self.resolve_range_bounds(wb, at, range)?;
        let (first, last) = if of == "ROW" { (r1, r2) } else { (c1, c2) };
        let count = f64::from(last - first) + 1.;
        let (first, last) = (f64::from(first) + 1., f64::from(last) + 1.);
        tracing::trace!(function = name, count, "numbers of lines without a list");
        Some(if name == "SUM" {
            Expr::Number((first + last) * count / 2.)
        } else {
            let ends = [first, last].map(CellValue::Number).to_vec();
            Expr::Array(Arc::new(Grid::new(1, 2, ends)))
        })
    }

    /// Call a function that knows nothing of blocks, once for each value.
    fn one_by_one(&mut self, wb: &Workbook, at: CellCoord, name: &str, args: &[Expr]) -> Grid {
        let mut given: Vec<Expr> = Vec::with_capacity(args.len());
        let mut places = Vec::new();
        let mut grids = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let is_setting = name == "TEXTJOIN" && i < 2;
            if takes_whole(name, i) && !is_setting {
                let skips = matches!(given.get(1), Some(Expr::Bool(true)))
                    || matches!(given.get(1), Some(Expr::Number(n)) if *n != 0.);
                given.push(self.whole(wb, at, name, arg, skips));
                continue;
            }
            let chooses = name == "IF" || name == "CHOOSE";
            if *arg == Expr::Missing && !chooses {
                // The function knows what that means. It is not the same as a blank cell.
                given.push(Expr::Missing);
                continue;
            }
            let grid = if chooses {
                self.chosen(wb, at, arg)
            } else {
                self.grid(wb, at, arg)
            };
            given.push(literal(&grid.first()));
            if !grid.is_one() {
                // What other functions do with a block is not known here.
                let known = database::handles(name)
                    || takes_each(name)
                    || name.starts_with("HIJRI")
                    || name.starts_with("GREGORIAN");
                self.unsupported |= !known;
                places.push(i);
                grids.push(grid);
            }
        }
        let not_known = |arg: &Expr| matches!(arg, Expr::Number(n) if n.is_nan());
        if grids.is_empty() {
            if given.iter().any(not_known) {
                return Grid::one(open::of_call(name, &given));
            }
            return Grid::one(self.eval_function(wb, at.0, at.1, at.2, name, &given));
        }
        let grids: Vec<&Grid> = grids.iter().collect();
        self.each(&grids, |ctx, values| {
            let test = places.first() == Some(&0) && unknown(&values[0]);
            for (&place, value) in places.iter().zip(values) {
                given[place] = literal(value);
            }
            if values.iter().any(unknown) && (name != "IF" || test) {
                return open::of_call(name, &given);
            }
            ctx.eval_function(wb, at.0, at.1, at.2, name, &given)
        })
    }

    /// A number that a function is told, or what it is without one.
    pub(super) fn setting(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
        index: usize,
        default: f64,
    ) -> Attempt<f64> {
        match args.get(index) {
            None | Some(Expr::Missing) => Ok(default),
            Some(arg) => {
                let value = self.grid(wb, at, arg).first();
                self.unsupported |= unknown(&value);
                self.coerce_number(wb, &value)
            }
        }
    }

    fn filter(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        let ([from, include] | [from, include, _]) = args else {
            return Err(CellError::Value);
        };
        let from = self.grid(wb, at, from);
        let include = self.grid(wb, at, include);
        if let [value] = include.cells.as_slice() {
            if is_error(value) {
                return Ok(Grid::one(value.clone()));
            }
        }
        let ((rows, cols), size) = (from.size(), include.size());
        let by_row = size == (rows, 1);
        if !by_row && size != (1, cols) {
            return Err(CellError::Value);
        }
        // More rows than anyone can see.
        if let Some(value) = include.cells.last().filter(|_| include.is_cut()) {
            self.unsupported |= coerce_bool(value) != Ok(false);
        }
        // An error makes one of all of it, whatever the others are, and so does a text that is
        // neither TRUE nor FALSE. The first of them counts.
        if include.cells.iter().any(unknown) {
            let outcomes = include.cells.iter();
            let outcomes = outcomes.map(|value| Outcome::with(value, coerce_bool));
            if let Some(error) = open::first_failure(outcomes) {
                return Ok(Grid::one(error));
            }
        }
        // With one that is not known nobody knows how many rows there are, or whether there are any.
        self.unsupported |= include.cells.iter().any(unknown);
        let mut kept = Vec::new();
        for (i, value) in include.cells.iter().enumerate() {
            if coerce_bool(value)? {
                kept.push(i);
            }
        }
        if kept.is_empty() {
            return match args.get(2) {
                Some(arg) if *arg != Expr::Missing => Ok(self.grid(wb, at, arg)),
                _ => Err(CellError::Calc),
            };
        }
        let across = if by_row { from.cols } else { from.rows };
        let size = kept.len().saturating_mul(across);
        if size > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        if let Some(error) = self.charge_work(size as u64) {
            return Err(error);
        }
        Ok(if by_row {
            from.rows_at(&kept)
        } else {
            from.transposed().rows_at(&kept).transposed()
        })
    }

    fn sort(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if args.is_empty() || args.len() > 4 {
            return Err(CellError::Value);
        }
        let by_col = self.setting(wb, at, args, 3, 0.)? != 0.;
        let mut from = self.grid(wb, at, &args[0]);
        from.place = None;
        if by_col {
            from = from.transposed();
        }
        let list = |ctx: &mut Self, i: usize| match args.get(i) {
            None | Some(Expr::Missing) => Ok(vec![1.]),
            Some(arg) => {
                let grid = ctx.grid(wb, at, arg);
                ctx.unsupported |= grid.cells.iter().any(unknown);
                grid.cells
                    .iter()
                    .map(|v| ctx.coerce_number(wb, v))
                    .collect::<Attempt<_>>()
            }
        };
        let columns: Vec<f64> = list(self, 1)?;
        let orders: Vec<f64> = list(self, 2)?;
        if orders.len() != 1 && orders.len() != columns.len() {
            return Err(CellError::Value);
        }
        let mut keys = Vec::new();
        for (i, column) in columns.iter().enumerate() {
            let down = descending(*orders.get(i).unwrap_or(&orders[0]))?;
            if !(1. ..from.size().1 as f64 + 1.).contains(column) {
                return Err(CellError::Value);
            }
            if let Some(error) = self.charge_work(from.rows as u64) {
                return Err(error);
            }
            let column = (*column as usize).min(from.cols) - 1;
            let mut key = Vec::with_capacity(from.rows);
            for row in 0..from.rows {
                let value = from.at(row, column);
                self.unsupported |= unknown(value);
                key.push(SortKey::of(value));
            }
            keys.push((key, down));
        }
        let sorted = self.in_order(&from, from.rows, &keys);
        Ok(if by_col { sorted.transposed() } else { sorted })
    }

    fn sort_by(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        let [from, by @ ..] = args else {
            return Err(CellError::Value);
        };
        let from = self.grid(wb, at, from);
        // Each key is kept until all of them are there.
        let mut held = from.cells.len();
        if held > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        let mut lines = Vec::new();
        let mut by_row = None;
        for pair in by.chunks(2) {
            let key = self.grid(wb, at, &pair[0]);
            held = held.saturating_add(key.cells.len());
            if held > self.limits.max_range_elements {
                return Err(self.hit_limit());
            }
            let down = descending(self.setting(wb, at, pair, 1, 1.)?)?;
            let is_rows = key.size() == (from.size().0, 1);
            if !is_rows && key.size() != (1, from.size().1)
                || by_row.is_some_and(|by| by != is_rows)
            {
                return Err(CellError::Value);
            }
            by_row = Some(is_rows);
            lines.push((if is_rows { key } else { key.transposed() }, down));
        }
        let is_rows = by_row.ok_or(CellError::Value)?;
        let from = if is_rows { from } else { from.transposed() };
        // Some of them can have data where the others are blank.
        let rows = lines
            .iter()
            .map(|(key, _)| key.rows)
            .fold(from.rows, usize::max);
        // The keys are kept as well as what is sorted.
        let total = rows.saturating_mul(from.cols.saturating_add(lines.len()));
        if total > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        if let Some(error) = self.charge_work(rows.saturating_mul(lines.len()) as u64) {
            return Err(error);
        }
        let is_cut = rows < from.size().0;
        let mut keys: Vec<(Vec<SortKey>, bool)> = Vec::with_capacity(lines.len());
        for (key, down) in &lines {
            let mut values = Vec::with_capacity(rows);
            for row in 0..rows {
                let value = key.given(row, 0, (is_cut && row + 1 == rows, false));
                self.unsupported |= unknown(&value);
                values.push(SortKey::of(&value));
            }
            keys.push((values, *down));
        }
        let sorted = self.in_order(&from, rows, &keys);
        Ok(if is_rows { sorted } else { sorted.transposed() })
    }

    /// The rows of a block in another order. The ones that are kept once stay at the end if
    /// they are blank.
    fn in_order(&mut self, from: &Grid, rows: usize, keys: &[(Vec<SortKey>, bool)]) -> Grid {
        let mut out = from.rows_at(&sorted(rows, keys));
        let more = from.size().0 - rows;
        if more > 0 {
            // One number for many different ones.
            self.unsupported |= from.counts.is_some_and(|(down, _)| down);
            self.unsupported |= keys
                .iter()
                .any(|(key, _)| key.last() != Some(&SortKey::Blank));
            out.more_rows = more;
        }
        out
    }

    fn unique(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if args.is_empty() || args.len() > 3 {
            return Err(CellError::Value);
        }
        let by_col = self.setting(wb, at, args, 1, 0.)? != 0.;
        let once = self.setting(wb, at, args, 2, 0.)? != 0.;
        let mut from = self.grid(wb, at, &args[0]);
        if by_col {
            from = from.transposed();
        }
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut firsts: Vec<(usize, usize)> = Vec::new();
        for (i, row) in from.cells.chunks(from.cols).enumerate() {
            let next = firsts.len();
            let index = *seen.entry(row_key(row)).or_insert(next);
            self.unsupported |= row.iter().any(unknown);
            let times = if i + 1 == from.rows {
                1 + from.more_rows
            } else {
                1
            };
            match firsts.get_mut(index) {
                Some((_, count)) => *count += times,
                None => firsts.push((i, times)),
            }
        }
        let rows: Vec<usize> = firsts
            .into_iter()
            .filter(|&(_, count)| !once || count == 1)
            .map(|(row, _)| row)
            .collect();
        if rows.is_empty() {
            return Err(CellError::Calc);
        }
        let unique = from.rows_at(&rows);
        Ok(if by_col { unique.transposed() } else { unique })
    }

    /// The size that `SEQUENCE` and `RANDARRAY` are told.
    fn size(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<(usize, usize)> {
        let rows = self.setting(wb, at, args, 0, 1.)?.trunc();
        let cols = self.setting(wb, at, args, 1, 1.)?.trunc();
        let fits = (0. ..=f64::from(MAX_EXCEL_ROWS)).contains(&rows)
            && (0. ..=f64::from(MAX_EXCEL_COLS)).contains(&cols);
        if !fits {
            return Err(CellError::Value);
        }
        let (rows, cols) = (rows as usize, cols as usize);
        // A whole sheet is more than 32 bits can count.
        let size = rows.saturating_mul(cols);
        if size == 0 {
            return Err(CellError::Calc);
        }
        if size > self.limits.max_range_elements {
            return Err(self.hit_limit());
        }
        Ok((rows, cols))
    }

    fn sequence(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if args.is_empty() || args.len() > 4 {
            return Err(CellError::Value);
        }
        let (rows, cols) = self.size(wb, at, args)?;
        let start = self.setting(wb, at, args, 2, 1.)?;
        let step = self.setting(wb, at, args, 3, 1.)?;
        let mut cells = Vec::with_capacity(rows * cols);
        for i in 0..rows * cols {
            if let Some(error) = self.tick() {
                return Err(error);
            }
            let value = start + step * i as f64;
            cells.push(if value.is_finite() {
                CellValue::Number(value)
            } else {
                CellValue::Error(CellError::Num)
            });
        }
        Ok(Grid::new(rows, cols, cells))
    }

    fn rand_array(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if args.len() > 5 {
            return Err(CellError::Value);
        }
        let (rows, cols) = self.size(wb, at, args)?;
        let from = self.setting(wb, at, args, 2, 0.)?;
        let to = self.setting(wb, at, args, 3, 1.)?;
        let whole = self.setting(wb, at, args, 4, 0.)? != 0.;
        if !(to - from).is_finite() {
            return Err(CellError::Num);
        }
        if from > to || whole && (from.fract() != 0. || to.fract() != 0.) {
            return Err(CellError::Value);
        }
        let mut cells = Vec::with_capacity(rows * cols);
        for _ in 0..rows * cols {
            if let Some(error) = self.tick() {
                return Err(error);
            }
            let part = self.random_part(at);
            cells.push(CellValue::Number(if whole {
                (from + (part * (to - from + 1.)).floor()).min(to)
            } else {
                from + part * (to - from)
            }));
        }
        Ok(Grid::new(rows, cols, cells))
    }

    /// `LET(x,1,y,x+1,x*y)` with the values in the place of the names. A reference stays
    /// one, so `LET(sales,B2:B9,SUM(sales))` reads the cells as `SUM` always does. `placing`
    /// if a value can be made of a text, as in `LET(x,INDIRECT("A1"),x)`.
    pub(super) fn without_names(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
        mut placing: Option<&mut moving::Placing>,
    ) -> Attempt<Expr> {
        if args.len() < 3 || args.len().is_multiple_of(2) {
            return Err(CellError::Value);
        }
        let mut args = args.to_vec();
        // All names together, so that functions in functions do not grow without end.
        let mut work = 0;
        for i in (0..args.len() - 1).step_by(2) {
            let Expr::Name(name) = args[i].clone() else {
                return Err(CellError::Name);
            };
            let mut earlier = args[..i].iter().step_by(2);
            if earlier.any(|arg| matches!(arg, Expr::Name(n) if same_name(n, &name))) {
                return Err(CellError::Value);
            }
            if let Some(placing) = placing.as_deref_mut() {
                self.walk(wb, at, &mut args[i + 1], false, placing);
            }
            let is_lambda = lambda::is_lambda(&args[i + 1]);
            let value = if is_reference(&args[i + 1]) {
                args[i + 1].clone()
            } else if is_lambda {
                // The names before this one are in it already.
                self.closed(&args[i + 1])?
            } else {
                let value = args[i + 1].clone();
                self.named_value(wb, at, &value, |grid| in_place(wb, grid))
            };
            let before = work;
            let last = args.len() - 1;
            for (j, arg) in args.iter_mut().enumerate().skip(i + 2) {
                // The others are names. The last one is the result.
                if j % 2 == 1 || j == last {
                    substitute(arg, &name, &value, &mut work);
                }
            }
            if is_lambda && work > MOST_COPIED {
                return Err(self.hit_limit());
            }
            if let Some(error) = self.charge_work(work - before) {
                return Err(error);
            }
        }
        args.pop().ok_or(CellError::Value)
    }

    /// An argument that a function looks into.
    pub(super) fn source(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Source {
        self.source_for(wb, at, expr, false)
    }

    /// `is_counted` if only its size matters.
    fn source_for(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &Expr,
        is_counted: bool,
    ) -> Source {
        if let Some(range) = self.resolve_range_bounds(wb, at, expr) {
            return Source::Cells(range);
        }
        self.reached_for(wb, at, expr, is_counted)
    }

    /// The cells that `INDEX` or a name leads to, or what else an argument gives. No cell of
    /// a range is read here.
    fn reached(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Source {
        self.reached_for(wb, at, expr, false)
    }

    fn reached_for(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        expr: &Expr,
        is_counted: bool,
    ) -> Source {
        match expr {
            Expr::Call { name, args } if name == "INDEX" && matches!(args.len(), 2 | 3) => {
                if let Some(error) = self.tick() {
                    return Source::Block(Grid::error(error));
                }
                self.depth += 1;
                let found = if self.depth > self.limits.max_depth {
                    Err(self.hit_limit())
                } else {
                    self.indexed(wb, at, args, is_counted)
                };
                self.depth -= 1;
                return found.unwrap_or_else(|error| Source::Block(Grid::error(error)));
            }
            _ if is_reference(expr) || names_cells(wb, at, expr) => {
                if let Some(range) = self.resolve_range_bounds(wb, at, expr) {
                    return Source::Cells(range);
                }
            }
            _ => {}
        }
        let grid = self.grid(wb, at, expr);
        match grid.place {
            Some(range) => Source::Cells(range),
            None => Source::Block(grid),
        }
    }

    /// One row and column of a block, or all of them.
    fn part(
        &mut self,
        wb: &Workbook,
        source: &Source,
        row: Option<usize>,
        col: Option<usize>,
    ) -> Grid {
        let part = source.part(row, col);
        self.values(wb, part)
    }

    /// What a lookup found: a row or a column of its results, or one value.
    fn found(
        &mut self,
        wb: &Workbook,
        results: &Source,
        row: Option<usize>,
        col: Option<usize>,
    ) -> Grid {
        let part = results.part_given(row, col);
        self.values(wb, part)
    }

    fn values(&mut self, wb: &Workbook, of: Source) -> Grid {
        match of {
            Source::Cells(range) => self.cells(wb, range),
            Source::Block(grid) => grid,
        }
    }

    pub(super) fn index(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        let part = self.indexed(wb, at, args, false)?;
        Ok(self.values(wb, part))
    }

    /// Which cells, or part of a block, `INDEX` means. If they are only counted, no cell of a range
    /// is read, and the formulas in them do not have to come first. See `read_parts` in `ast`. For an
    /// `INDEX` inside that is only so if this one keeps several of its values: a single one that is
    /// taken out of a list can be an error, and that has no rows.
    fn indexed(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
        is_counted: bool,
    ) -> Attempt<Source> {
        let ([from, _] | [from, _, _]) = args else {
            // One of several areas.
            self.unsupported = true;
            return Err(CellError::Value);
        };
        let is_list_counted = is_counted && keeps_list(wb, at, from, &args[1..]);
        let source = self.source_for(wb, at, from, is_list_counted);
        if let Source::Block(grid) = &source {
            if let [CellValue::Error(error)] = grid.cells.as_slice() {
                return Err(*error);
            }
            if grid.is_one() && unknown(&grid.first()) && is_error(&grid.first()) {
                return Ok(Source::Block(Grid::one(grid.first())));
            }
        }
        // For an error there is that one, also for a place outside.
        let can_fail = matches!(&source, Source::Block(grid)
            if grid.is_one() && can_be_error(&grid.first()));
        let (height, width) = source.size();
        let mut row = self.grid(wb, at, &args[1]);
        let mut col = match args.get(2) {
            Some(arg) => self.grid(wb, at, arg),
            None if width == 1 => Grid::one(CellValue::Number(1.)),
            None => Grid::one(CellValue::Number(0.)),
        };
        if args.len() == 2 && height == 1 {
            // One number for a single row counts its columns.
            col = std::mem::replace(&mut row, Grid::one(CellValue::Number(1.)));
        }
        let place = |ctx: &mut Self, value: &CellValue, size: usize| {
            let n = ctx.coerce_number(wb, value)?.trunc();
            if n < 0. {
                Err(CellError::Value)
            } else if n > size as f64 {
                Err(CellError::Ref)
            } else {
                // Zero is all of them.
                Ok((n as usize).checked_sub(1))
            }
        };
        if !row.is_one() || !col.is_one() {
            return Ok(Source::Block(self.each(&[&row, &col], |ctx, values| {
                ctx.unsupported |= values.iter().any(unknown);
                match (
                    place(ctx, &values[0], height),
                    place(ctx, &values[1], width),
                ) {
                    (Ok(row), Ok(col)) => {
                        // A block of blocks.
                        ctx.unsupported |=
                            (row.is_none() && height > 1) || (col.is_none() && width > 1);
                        if is_counted {
                            // There are several, so none of them makes an error of all of it.
                            return CellValue::Empty;
                        }
                        let (row, col) = (row.unwrap_or(0), col.unwrap_or(0));
                        ctx.part(wb, &source, Some(row), Some(col)).first()
                    }
                    (Err(error), _) | (_, Err(error)) => CellValue::Error(error),
                }
            })));
        }
        let places = [row.first(), col.first()];
        if places.iter().any(unknown) {
            // The row comes first, and can be outside as well.
            let mut outcome = |value: &CellValue, size: usize| {
                if unknown(value) {
                    Outcome::of_place(value, size)
                } else {
                    Outcome::with(value, |value| place(self, value, size))
                }
            };
            let outcomes = [outcome(&places[0], height), outcome(&places[1], width)];
            let source = if can_fail {
                Outcome::Unclear
            } else {
                Outcome::Works
            };
            if let Some(error) = open::first_failure(std::iter::once(source).chain(outcomes)) {
                return Ok(Source::Block(Grid::one(error)));
            }
            self.unsupported = true;
        }
        let row = place(self, &places[0], height);
        let col = place(self, &places[1], width);
        match (row, col) {
            (Ok(row), Ok(col)) => Ok(source.part(row, col)),
            _ if can_fail => Ok(Source::Block(Grid::one(open::some_error()))),
            (Err(error), _) | (_, Err(error)) => Err(error),
        }
    }

    /// Whether a search by halves has only one way to go: all values are like the one that is
    /// looked for, in order and without a gap. Blank cells after the last one do not matter.
    fn has_halves(
        &mut self,
        wb: &Workbook,
        value: &CellValue,
        list: &List,
        direction: f64,
        texts: &TextOrder,
    ) -> Attempt<bool> {
        if value.is_empty() || unknown(value) {
            return Ok(false);
        }
        let mut walk = list.walk(false);
        let mut count = 0;
        let mut last = CellValue::Empty;
        while let Some((index, cell)) = self.next_in(wb, list, &mut walk)? {
            if count >= self.limits.max_range_elements {
                return Err(self.hit_limit());
            }
            let is_alike = compare_same_type(&cell, value).is_some() && !unknown(&cell);
            if index != count || !is_alike {
                return Ok(false);
            }
            if count > 0 {
                let order = self.compare_keys(&cell, &last, texts);
                if order.is_none_or(|order| f64::from(order) * direction < 0.) {
                    return Ok(false);
                }
            }
            count += 1;
            last = cell;
        }
        Ok(!list.is_cut || count < list.len)
    }

    /// Where a value is in a list, as `XLOOKUP` and `XMATCH` look for it.
    fn find(
        &mut self,
        wb: &Workbook,
        value: &CellValue,
        list: &List,
        kind: f64,
        direction: f64,
    ) -> Attempt<Option<usize>> {
        if let CellValue::Error(error) = value {
            return Err(*error);
        }
        let by_halves = direction.abs() == 2.;
        if ![-1., 0., 1., 2.].contains(&kind)
            || ![-2., -1., 1., 2.].contains(&direction)
            || (kind == 2. && by_halves)
        {
            return Err(CellError::Value);
        }
        self.unsupported |= unknown(value);
        let texts = TextOrder::new();
        if by_halves {
            let has_halves = self.has_halves(wb, value, list, direction, &texts)?;
            tracing::trace!(cells = list.len, has_halves, "search by halves");
            if !has_halves {
                // Where it looks in any other list is not described.
                self.unsupported = true;
                return Ok(None);
            }
        }
        let pattern = match value {
            CellValue::Text(_) | CellValue::RichText(_) if kind == 2. => {
                let text = value.to_plain_string();
                if text.chars().nth(MAX_CRITERIA_CHARS).is_some() {
                    return Err(CellError::Value);
                }
                let text: String = lower_chars(&text).into_iter().collect();
                Some(parse_wildcard_pattern(&text))
            }
            _ => None,
        };
        // A blank cell is found by another one, and not by a zero. Whether an empty text
        // finds it is not described.
        let no_text =
            |value: &CellValue| type_rank(value) == 2 && value.to_plain_string().is_empty();
        let any_text = pattern
            .as_ref()
            .is_some_and(|p| p.iter().all(|t| *t == PatternToken::AnyRun));
        let mut unsure = false;
        let mut found = None;
        let mut near: Option<(usize, CellValue)> = None;
        let back = direction == -1.;
        let mut walk = list.walk(back);
        // The cells from `due.0` to `due.1` were not looked at yet.
        let mut due = (0, list.len);
        let mut read = 0;
        loop {
            let next = self.next_in(wb, list, &mut walk)?;
            let has_blank = match &next {
                Some((index, _)) if back => index + 1 < due.1,
                Some((index, _)) => *index > due.0,
                None => due.0 < due.1,
            };
            if has_blank {
                if value.is_empty() {
                    found = Some(if back { due.1 - 1 } else { due.0 });
                    break;
                }
                unsure |= no_text(value) || any_text;
            }
            let Some((index, candidate)) = next else {
                break;
            };
            if back {
                due.1 = index;
            } else {
                due.0 = index + 1;
            }
            read += 1;
            if read > self.limits.max_range_elements {
                return Err(self.hit_limit());
            }
            self.unsupported |= unknown(&candidate);
            if value.is_empty() {
                unsure |= no_text(&candidate);
                continue;
            }
            if let Some(pattern) = &pattern {
                if type_rank(&candidate) == 2 && self.is_like(pattern, &candidate)? {
                    found = Some(index);
                    break;
                }
                continue;
            }
            if values_equal(&candidate, value) {
                found = Some(index);
                break;
            }
            if kind == -1. || kind == 1. {
                let on_its_side = self
                    .compare_keys(&candidate, value, &texts)
                    .is_some_and(|o| f64::from(o) * kind > 0.);
                let nearer = near.as_ref().is_none_or(|(_, near)| {
                    self.compare_keys(&candidate, near, &texts)
                        .is_some_and(|o| f64::from(o) * kind < 0.)
                });
                if on_its_side && nearer {
                    near = Some((index, candidate));
                }
            }
        }
        let found = found.or(near.map(|(index, _)| index));
        // From the end, the last one of those that are kept once.
        self.unsupported |= unsure || (back && list.is_cut && found == Some(list.len - 1));
        if let Some(index) = found.filter(|_| by_halves) {
            // Nor is it described which one of several equal ones it meets.
            let own = self.value_in(wb, list, index);
            let after = Some(index + 1).filter(|&next| next < list.len);
            for beside in index.checked_sub(1).into_iter().chain(after) {
                let other = self.value_in(wb, list, beside);
                self.unsupported |= self.compare_keys(&other, &own, &texts) == Some(0);
            }
        }
        Ok(found)
    }

    fn xmatch(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if !(2..=4).contains(&args.len()) {
            return Err(CellError::Value);
        }
        let wanted = self.grid(wb, at, &args[0]);
        let list = self.reached(wb, at, &args[1]);
        let kind = self.setting(wb, at, args, 2, 0.)?;
        let direction = self.setting(wb, at, args, 3, 1.)?;
        let list = self.list(wb, list, !wanted.is_one())?;
        Ok(self.each(&[&wanted], |ctx, values| {
            match ctx.find(wb, &values[0], &list, kind, direction) {
                Ok(Some(i)) => CellValue::Number(i as f64 + 1.),
                Ok(None) => CellValue::Error(CellError::Na),
                Err(error) => CellValue::Error(error),
            }
        }))
    }

    fn xlookup(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Grid> {
        if !(3..=6).contains(&args.len()) {
            return Err(CellError::Value);
        }
        let wanted = self.grid(wb, at, &args[0]);
        let list = self.reached(wb, at, &args[1]);
        if let Some(error) = self.only_error(wb, &list) {
            return Err(error);
        }
        let results = self.source(wb, at, &args[2]);
        let kind = self.setting(wb, at, args, 4, 0.)?;
        let direction = self.setting(wb, at, args, 5, 1.)?;
        let (rows, cols) = results.size();
        let by_row = list.size() == (rows, 1);
        if !by_row && list.size() != (1, cols) {
            return Err(CellError::Value);
        }
        let list = self.list(wb, list, !wanted.is_one())?;
        if wanted.is_one() {
            return Ok(
                match self.find(wb, &wanted.first(), &list, kind, direction)? {
                    Some(i) if by_row => self.found(wb, &results, Some(i), None),
                    Some(i) => self.found(wb, &results, None, Some(i)),
                    None => match args.get(3) {
                        Some(arg) if *arg != Expr::Missing => self.grid(wb, at, arg),
                        _ => Grid::error(CellError::Na),
                    },
                },
            );
        }
        let missing = match args.get(3) {
            Some(arg) if *arg != Expr::Missing => {
                let missing = self.grid(wb, at, arg);
                self.unsupported |= !missing.is_one();
                missing.first()
            }
            _ => CellValue::Error(CellError::Na),
        };
        // Several values with several results each.
        self.unsupported |= if by_row { cols > 1 } else { rows > 1 };
        Ok(self.each(&[&wanted], |ctx, values| {
            match ctx.find(wb, &values[0], &list, kind, direction) {
                Ok(Some(i)) if by_row => ctx.found(wb, &results, Some(i), Some(0)).first(),
                Ok(Some(i)) => ctx.found(wb, &results, Some(0), Some(i)).first(),
                Ok(None) => missing.clone(),
                Err(error) => CellValue::Error(error),
            }
        }))
    }
}

/// The length that blocks have together, and how many more there are like the last one. One
/// row or column goes with any number of them.
fn common(lengths: impl Iterator<Item = (usize, usize)>) -> Option<(usize, usize)> {
    lengths
        .filter(|&length| length != (1, 0))
        .try_fold((1, 0), |all, length| match (all, length) {
            ((1, 0), length) => Some(length),
            (all, length) if all == length => Some(all),
            // A shorter one ends with #N/A. After the data of a whole column nobody knows where.
            ((a, 0), (b, 0)) => Some((a.max(b), 0)),
            // They are of one size, and one of them has more data than the other.
            ((a, more_a), (b, more_b)) if a + more_a == b + more_b => {
                let len = a.max(b);
                Some((len, a + more_a - len))
            }
            _ => None,
        })
}

/// Whether this is a whole formula that works with blocks.
fn is_block_formula(expr: &Expr) -> bool {
    matches!(expr, Expr::Call { name, .. } if name == BLOCK)
}

fn descending(order: f64) -> Attempt<bool> {
    match order {
        1. => Ok(false),
        -1. => Ok(true),
        _ => Err(CellError::Value),
    }
}
