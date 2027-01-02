// SPDX-License-Identifier: MPL-2.0
//! Formulas that give a block of values: `FILTER`, `SORT`, `UNIQUE`, `SEQUENCE`, `LET`,
//! `XLOOKUP` and what is worked out with their results, one value at a time.
mod lambda;
mod shape;
use super::lookup::Attempt;
use super::moving::is_moving;
use super::sparse::{used_sheet_end, List};
use super::text_order::TextOrder;
use super::*;
use crate::formula::ast::Grid;
use lambda::MOST_COPIED;
pub(super) use lambda::{is_lambda, named_lambda, parts, plain};
use std::rc::Rc;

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
pub(super) fn is_all(arg: &Expr) -> bool {
    matches!(arg, Expr::Missing) || *arg == Expr::Number(0.)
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
    let Ok(mut expr) = wb.parse_formula(formula, EvalLimits::default().max_depth) else {
        return false;
    };
    tables::resolve(wb, at, &mut expr);
    block(wb, at, &expr, &mut Known::default(), 0, false)
        || !lines::is_known(wb, at, &mut expr.clone(), lines::Asked::Result)
}

/// How many parts of formulas are looked at to see what a call can give. After that it can give
/// anything.
const MOST_SEEN: u64 = 100_000;

/// What is known where a part of a formula is looked at.
#[derive(Default)]
struct Known {
    names: Names,
    /// Only the result counts, and not what it is made of: calls of a `LAMBDA` are looked into,
    /// and a total is one value.
    only_result: bool,
    /// The parts that were looked at for that.
    seen: u64,
}

/// The names that are given around a part, the last one first. A function keeps those that were
/// there when it got its own name.
type Names = Option<Rc<Name>>;

struct Name {
    name: String,
    value: Given,
    before: Names,
}

/// What a name stands for, as far as it is known without working it out.
#[derive(Clone)]
enum Given {
    Function(Rc<Function>),
    /// A block, and whether it has several rows and several columns.
    Block(Option<bool>),
    One(Number),
}

struct Function {
    definition: Expr,
    /// The sheet where it is written, and the names that it knows there.
    scope: usize,
    names: Names,
}

/// A number for a row or column, as far as it is known without working it out.
#[derive(Clone, Copy)]
struct Number {
    /// An error is not a number.
    is: Option<f64>,
    never_zero: bool,
    /// A function was told something that is not known, and this comes from it.
    is_told: bool,
}

impl Number {
    fn of(number: f64) -> Self {
        Self {
            is: Some(number),
            never_zero: false,
            is_told: false,
        }
    }

    fn unknown(is_told: bool) -> Self {
        Self {
            is: None,
            never_zero: false,
            is_told,
        }
    }

    /// Whether `INDEX` can give all rows or columns for it. Somebody who writes `INDEX(A1:A9,B1)`
    /// wants one of them, but a function can be called with anything.
    fn can_mean_all(self) -> bool {
        match self.is {
            Some(number) => number.trunc() == 0.,
            None => self.is_told && !self.never_zero,
        }
    }
}

impl Known {
    fn result() -> Self {
        Self {
            only_result: true,
            ..Self::default()
        }
    }

    fn find(&self, name: &str) -> Option<&Given> {
        let mut next = self.names.as_deref();
        while let Some(given) = next {
            if same_name(&given.name, lambda::plain(name)) {
                return Some(&given.value);
            }
            next = given.before.as_deref();
        }
        None
    }

    fn give(&mut self, name: &str, value: Given) {
        self.names = Some(Rc::new(Name {
            name: lambda::plain(name).to_owned(),
            value,
            before: self.names.take(),
        }));
    }

    /// Whether a part has a name for something that a function was told and that is not known.
    fn is_told(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Name(name) => matches!(self.find(name), Some(Given::One(n)) if n.is_told),
            Expr::Unary { expr, .. } | Expr::Spilled(expr) => self.is_told(expr),
            Expr::Binary { left, rest } => {
                self.is_told(left) || rest.iter().any(|(_, right)| self.is_told(right))
            }
            Expr::Call { args, .. } => args.iter().any(|arg| self.is_told(arg)),
            _ => false,
        }
    }
}

/// The number that an argument is, if that can be seen.
fn number(wb: &Workbook, at: CellCoord, expr: &Expr, known: &Known, depth: usize) -> Number {
    match expr {
        Expr::Number(number) => Number::of(*number),
        Expr::Bool(is_true) => Number::of(f64::from(u8::from(*is_true))),
        Expr::Missing => Number::of(0.),
        Expr::Error(_) => Number::of(f64::NAN),
        Expr::Text(text) => match text.trim().parse() {
            Ok(number) => Number::of(number),
            Err(_) => Number::unknown(false),
        },
        Expr::Array(grid) => match grid.cells.as_slice() {
            [CellValue::Empty] => Number::of(0.),
            [CellValue::RichText(_)] => Number::unknown(false),
            [value] => number(wb, at, &literal(value), known, depth),
            _ => Number::unknown(false),
        },
        Expr::Name(name) => match known.find(name) {
            Some(Given::One(number)) => *number,
            Some(_) => Number::unknown(false),
            None => lines::definition(wb, at, name)
                .filter(|_| depth < 8)
                .map_or(Number::unknown(false), |(scope, def)| {
                    let at = (scope, at.1, at.2);
                    number(wb, at, &def, &Known::default(), depth + 1)
                }),
        },
        Expr::Unary { op, expr } => {
            let number = number(wb, at, expr, known, depth);
            let is = number.is.map(|n| match op {
                UnaryOp::Neg => -n,
                UnaryOp::Pos => n,
                UnaryOp::Percent => n / 100.,
            });
            Number {
                is,
                never_zero: false,
                ..number
            }
        }
        Expr::Binary { left, rest } => {
            let mut left = number(wb, at, left, known, depth);
            for (op, right) in rest {
                let right = number(wb, at, right, known, depth);
                let is = left.is.zip(right.is).and_then(|(a, b)| match op {
                    BinaryOp::Add => Some(a + b),
                    BinaryOp::Sub => Some(a - b),
                    BinaryOp::Mul => Some(a * b),
                    BinaryOp::Div => Some(a / b),
                    BinaryOp::Pow => Some(a.powf(b)),
                    _ => None,
                });
                let is_told = left.is_told || right.is_told;
                left = is.map_or(Number::unknown(is_told), Number::of);
            }
            left
        }
        Expr::Call { name, .. } => Number {
            // These count from one.
            never_zero: matches!(
                name.as_str(),
                "MATCH" | "XMATCH" | "ROW" | "ROWS" | "COLUMN" | "COLUMNS"
            ),
            ..Number::unknown(known.is_told(expr))
        },
        _ => Number::unknown(false),
    }
}

/// Whether a part has several rows and several columns, if that can be seen.
fn is_wide(wb: &Workbook, at: CellCoord, expr: &Expr, known: &Known, depth: usize) -> Option<bool> {
    match expr {
        Expr::RangeRef { .. } => Some(is_table(expr)),
        Expr::Array(grid) => {
            let (rows, cols) = grid.size();
            Some(rows > 1 && cols > 1)
        }
        Expr::Name(name) => match known.find(name) {
            Some(Given::Block(is_wide)) => *is_wide,
            Some(_) => Some(false),
            None => {
                let (scope, def) = lines::definition(wb, at, name).filter(|_| depth < 8)?;
                is_wide(wb, (scope, at.1, at.2), &def, &Known::default(), depth + 1)
            }
        },
        _ => None,
    }
}

/// What a name stands for that gets this. `is_told` if a function gets it with a call.
fn given(
    wb: &Workbook,
    at: CellCoord,
    arg: &Expr,
    known: &mut Known,
    depth: usize,
    is_told: bool,
) -> Given {
    if is_lambda(arg) {
        known.seen = known.seen.saturating_add(parts(arg));
        return Given::Function(Rc::new(Function {
            definition: arg.clone(),
            scope: at.0,
            names: known.names.clone(),
        }));
    }
    if let Expr::Name(name) = arg {
        if let Some(Given::Function(function)) = known.find(name) {
            return Given::Function(function.clone());
        }
    }
    if block(wb, at, arg, known, depth, true) {
        let is_wide = is_wide(wb, at, arg, known, depth);
        return Given::Block(is_wide.or(is_told.then_some(true)));
    }
    let number = number(wb, at, arg, known, depth);
    Given::One(Number {
        is_told: number.is_told || (is_told && number.is.is_none()),
        ..number
    })
}

/// Whether a call of this function with these arguments can give a block. The function knows
/// `names`, whatever has the same names where it is called.
fn gives_several(
    wb: &Workbook,
    at: CellCoord,
    (scope, function, names): (usize, &Expr, Names),
    args: &[Expr],
    known: &mut Known,
    depth: usize,
) -> bool {
    let Expr::Call {
        args: definition, ..
    } = function
    else {
        return true;
    };
    let Some((body, params)) = definition.split_last() else {
        return true;
    };
    // One that calls itself has no end here.
    if depth >= 8 || !is_lambda(function) {
        return true;
    }
    let mut values = Vec::with_capacity(params.len());
    for (index, param) in params.iter().enumerate() {
        let Expr::Name(name) = param else {
            return true;
        };
        let value = match args.get(index) {
            Some(arg) => given(wb, at, arg, known, depth, true),
            None => Given::One(Number::of(0.)),
        };
        values.push((name, value));
    }
    let outside = std::mem::replace(&mut known.names, names);
    for (name, value) in values {
        known.give(name, value);
    }
    let found = block(wb, (scope, at.1, at.2), body, known, depth + 1, true);
    known.names = outside;
    found
}

/// `inside` a function whole columns are blocks as well.
fn block(
    wb: &Workbook,
    at: CellCoord,
    expr: &Expr,
    known: &mut Known,
    depth: usize,
    inside: bool,
) -> bool {
    if known.only_result {
        known.seen = known.seen.saturating_add(1);
        if known.seen > MOST_SEEN {
            return true;
        }
    }
    let has_table = |arg: &Expr, known: &Known| {
        if known.only_result {
            return is_wide(wb, at, arg, known, depth) == Some(true);
        }
        is_table(arg)
            || matches!(arg, Expr::Name(name)
                if known.find(name).is_none()
                    && lines::definition(wb, at, name).is_some_and(|(_, def)| is_table(&def)))
    };
    let means_all = |arg: &Expr, known: &Known| {
        is_all(arg) || known.only_result && number(wb, at, arg, known, depth).can_mean_all()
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
        } => {
            let whole = (*start_row, *end_row) == (0, MAX_EXCEL_ROWS - 1)
                || (*start_col, *end_col) == (0, MAX_EXCEL_COLS - 1);
            (start_row, start_col) != (end_row, end_col) && (inside || !whole)
        }
        Expr::Name(name) => {
            let (function, def);
            let (scope, definition, names) = match known.find(name) {
                Some(Given::Block(_)) => return true,
                Some(Given::One(_)) => return false,
                Some(Given::Function(_)) if depth >= 8 => return true,
                Some(Given::Function(found)) => {
                    function = found.clone();
                    let names = function.names.clone();
                    (function.scope, &function.definition, names)
                }
                None => match lines::definition(wb, at, name).filter(|_| depth < 8) {
                    Some((scope, found)) => {
                        def = found;
                        (scope, &def, None)
                    }
                    None => return false,
                },
            };
            let outside = std::mem::replace(&mut known.names, names);
            let at = (scope, at.1, at.2);
            let found = block(wb, at, definition, known, depth + 1, inside);
            known.names = outside;
            found
        }
        Expr::Unary { expr, .. } => block(wb, at, expr, known, depth, inside),
        Expr::Binary { left, rest } => {
            block(wb, at, left, known, depth, inside)
                || rest
                    .iter()
                    .any(|(_, right)| block(wb, at, right, known, depth, inside))
        }
        // How many cells they mean is not known before.
        _ if is_moving(expr) => true,
        Expr::Call { name, args } => match name.as_str() {
            "LET" => {
                let outside = known.names.clone();
                let last = args.len().saturating_sub(1);
                let mut found = false;
                for (i, arg) in args.iter().enumerate() {
                    if i % 2 == 0 && i < last {
                        continue;
                    }
                    match args.get(i.wrapping_sub(1)) {
                        Some(Expr::Name(name)) if i % 2 == 1 => {
                            let value = if known.only_result {
                                given(wb, at, arg, known, depth, false)
                            } else if block(wb, at, arg, known, depth, true) {
                                found |= has_blocks(arg);
                                Given::Block(None)
                            } else {
                                Given::One(Number::unknown(false))
                            };
                            known.give(name, value);
                        }
                        _ => found |= block(wb, at, arg, known, depth, true),
                    }
                }
                known.names = outside;
                found
            }
            // What the parameters get is not known here.
            "LAMBDA" if known.only_result => {
                let Some((body, params)) = args.split_last() else {
                    return false;
                };
                let outside = known.names.clone();
                for param in params {
                    if let Expr::Name(name) = param {
                        known.give(name, Given::One(Number::unknown(false)));
                    }
                }
                let found = block(wb, at, body, known, depth, true);
                known.names = outside;
                found
            }
            name if known.only_result && is_total(name) => false,
            "@APPLY" if known.only_result => {
                let Some((function, args)) = args.split_first() else {
                    return true;
                };
                if let Expr::Name(name) = function {
                    let Some(Given::Function(function)) = known.find(name) else {
                        return true;
                    };
                    let function = function.clone();
                    let names = function.names.clone();
                    let function = (function.scope, &function.definition, names);
                    return gives_several(wb, at, function, args, known, depth);
                }
                let function = (at.0, function, known.names.clone());
                gives_several(wb, at, function, args, known, depth)
            }
            "XLOOKUP" => {
                args.iter().any(has_spilling_call)
                    || args
                        .first()
                        .is_some_and(|arg| block(wb, at, arg, known, depth, true))
                    || args
                        .get(2)
                        .is_some_and(|arg| is_moving(arg) || has_table(arg, known))
            }
            "XMATCH" => {
                args.iter().any(has_spilling_call)
                    || args
                        .first()
                        .is_some_and(|arg| block(wb, at, arg, known, depth, true))
            }
            // These two work with blocks in every version of Excel.
            "SUMPRODUCT" | "SINGLE" => args.iter().any(has_spilling_call),
            "INDEX" if args.iter().skip(1).any(|arg| means_all(arg, known)) => true,
            // The whole row of a table.
            "INDEX" if args.len() == 2 && has_table(&args[0], known) => true,
            "@APPLY" => true,
            name if is_spilling(name) => true,
            name if named_lambda(wb, at, name).is_some() => {
                let function = named_lambda(wb, at, name).filter(|_| known.only_result);
                function.is_none_or(|(scope, function)| {
                    gives_several(wb, at, (scope, &function, None), args, known, depth)
                })
            }
            _ => args.iter().enumerate().any(|(i, arg)| {
                // `SUM(A1:A3)` is one value and no work for this, `SUM(A1:A3*2)` is.
                let plain = is_reference(arg)
                    || is_moving(arg)
                    || matches!(arg, Expr::Name(_) | Expr::Array(_));
                !(plain && takes_whole(name, i) && !matches!(arg, Expr::Spilled(_)))
                    && !is_one_number(name, arg)
                    && block(wb, at, arg, known, depth, true)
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
/// Only what does not depend on it is known.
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
                self.each(&[&grid], |ctx, values| {
                    if unknown(&values[0]) {
                        return values[0].clone();
                    }
                    ctx.eval_unary(wb, *op, &values[0])
                })
            }
            Expr::Binary { left, rest } => {
                let mut left = self.grid(wb, at, left);
                for (op, right) in rest {
                    let right = self.grid(wb, at, right);
                    left = self.each(&[&left, &right], |ctx, values| {
                        match (&values[0], &values[1]) {
                            (CellValue::Error(e), _) | (_, CellValue::Error(e)) => {
                                CellValue::Error(*e)
                            }
                            (a, b) if unknown(a) || unknown(b) => {
                                // Nothing times any number is nothing.
                                let mut nothing =
                                    |v: &CellValue| ctx.coerce_number(wb, v) == Ok(0.);
                                CellValue::Number(
                                    if *op == BinaryOp::Mul && (nothing(a) || nothing(b)) {
                                        0.
                                    } else {
                                        f64::NAN
                                    },
                                )
                            }
                            (a, b) => ctx.eval_binary(wb, *op, a.clone(), b.clone()),
                        }
                    });
                }
                left
            }
            Expr::Call { name, args } => self.call(wb, at, name, args),
            _ => Grid::one(self.eval_expr(wb, at.0, at.1, at.2, expr)),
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
                    _ if unknown(&test.first()) => Ok(test),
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
                    _ if unknown(&which.first()) => Ok(which),
                    Ok(n) if n >= 1. && n < args.len() as f64 => {
                        Ok(self.chosen(wb, at, &args[n as usize]))
                    }
                    Ok(_) => Err(CellError::Value),
                    Err(error) => Err(error),
                }
            }
            "IFERROR" | "IFNA" if args.len() == 2 => {
                let value = self.grid(wb, at, &args[0]);
                if !value.is_one() {
                    return self.one_by_one(wb, at, name, args);
                }
                match value.first() {
                    CellValue::Error(error) if name == "IFERROR" || error == CellError::Na => {
                        Ok(self.grid(wb, at, &args[1]))
                    }
                    _ => {
                        // Whether one value is repeated for a block here is not described.
                        self.unsupported |= block(wb, at, &args[1], &mut Known::result(), 0, true);
                        Ok(value)
                    }
                }
            }
            "ROWS" | "COLUMNS" if args.len() == 1 => {
                let source = self.source(wb, at, &args[0]);
                if let Source::Block(grid) = &source {
                    if let [CellValue::Error(error)] = grid.cells.as_slice() {
                        return Grid::error(*error);
                    }
                }
                let (rows, cols) = source.size();
                let count = if name == "ROWS" { rows } else { cols };
                return Grid::one(CellValue::Number(count as f64));
            }
            "ROW" | "COLUMN" => match args {
                [arg] => self.numbers(wb, at, name == "ROW", arg),
                _ => return Grid::one(self.eval_function(wb, at.0, at.1, at.2, name, args)),
            },
            _ => return self.one_by_one(wb, at, name, args),
        };
        result.unwrap_or_else(Grid::error)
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
            cells[len - 1] = CellValue::Number(f64::NAN);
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
                match grid.given(row, col, cut) {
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
        // Whatever the number is, it counts as one.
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
                return Grid::one(CellValue::Number(f64::NAN));
            }
            return Grid::one(self.eval_function(wb, at.0, at.1, at.2, name, &given));
        }
        let grids: Vec<&Grid> = grids.iter().collect();
        self.each(&grids, |ctx, values| {
            let test = places.first() == Some(&0) && unknown(&values[0]);
            if values.iter().any(unknown) && (name != "IF" || test) {
                return CellValue::Number(f64::NAN);
            }
            for (&place, value) in places.iter().zip(values) {
                given[place] = literal(value);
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
        if let [CellValue::Error(error)] = include.cells.as_slice() {
            return Err(*error);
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
                in_place(wb, self.grid(wb, at, &value))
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
        if let Some(range) = self.resolve_range_bounds(wb, at, expr) {
            return Source::Cells(range);
        }
        self.reached(wb, at, expr)
    }

    /// The cells that `INDEX` or a name leads to, or what else an argument gives. No cell of
    /// a range is read here.
    fn reached(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr) -> Source {
        match expr {
            Expr::Call { name, args } if name == "INDEX" && matches!(args.len(), 2 | 3) => {
                if let Some(error) = self.tick() {
                    return Source::Block(Grid::error(error));
                }
                self.depth += 1;
                let found = if self.depth > self.limits.max_depth {
                    Err(self.hit_limit())
                } else {
                    self.indexed(wb, at, args)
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
        let part = self.indexed(wb, at, args)?;
        Ok(self.values(wb, part))
    }

    /// Which cells, or part of a block, `INDEX` means.
    fn indexed(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<Source> {
        let ([from, _] | [from, _, _]) = args else {
            // One of several areas.
            self.unsupported = true;
            return Err(CellError::Value);
        };
        let source = self.source(wb, at, from);
        if let Source::Block(grid) = &source {
            if let [CellValue::Error(error)] = grid.cells.as_slice() {
                return Err(*error);
            }
        }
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
                        let (row, col) = (row.unwrap_or(0), col.unwrap_or(0));
                        ctx.part(wb, &source, Some(row), Some(col)).first()
                    }
                    (Err(error), _) | (_, Err(error)) => CellValue::Error(error),
                }
            })));
        }
        self.unsupported |= unknown(&row.first()) || unknown(&col.first());
        let row = place(self, &row.first(), height)?;
        let col = place(self, &col.first(), width)?;
        Ok(source.part(row, col))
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
