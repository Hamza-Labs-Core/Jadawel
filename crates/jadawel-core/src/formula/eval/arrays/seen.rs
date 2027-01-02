// SPDX-License-Identifier: MPL-2.0
//! What can be seen of a result without working it out: whether it has several rows or columns,
//! and whether it can be a zero, for which `INDEX` gives all of them. What is not certain counts
//! as both.
use super::lambda::{is_lambda, parts, plain, signature};
use super::*;
use crate::formula::eval::texts::regional_number;
use std::rc::Rc;

/// How many parts of formulas are looked at for one result.
const MOST_SEEN: u64 = 100_000;
/// How many functions and names of the workbook are looked at inside one another.
const MAX_DEPTH: usize = 8;
/// The values of a block that are looked at, to see whether one of them can be a zero.
const MOST_VALUES: usize = 1_000;
/// What `IF` gives without a third argument.
const FALSE: &Expr = &Expr::Bool(false);

/// Whether this part of a formula can have more than one value.
pub(super) fn can_fill(wb: &Workbook, at: CellCoord, expr: &Expr) -> bool {
    let mut look = Look {
        wb,
        names: None,
        is_inside: false,
        seen: 0,
    };
    let mut left = MOST_SEEN;
    // [`block`] knows nothing about what a function is told. Without one, what it says stays.
    look.part(at, expr, 0).fills()
        || (!has_function(wb, at, expr, 0, &mut left)
            && block(wb, at, expr, &mut Vec::new(), 0, true))
}

/// Whether there is a `LAMBDA` or a call of one, also behind names of the workbook. It counts as
/// one if there are more than `left` parts.
fn has_function(wb: &Workbook, at: CellCoord, expr: &Expr, depth: usize, left: &mut u64) -> bool {
    if *left == 0 {
        return true;
    }
    *left -= 1;
    match expr {
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => has_function(wb, at, expr, depth, left),
        Expr::Binary { left: first, rest } => {
            has_function(wb, at, first, depth, left)
                || rest
                    .iter()
                    .any(|(_, right)| has_function(wb, at, right, depth, left))
        }
        Expr::Call { name, args } => {
            matches!(name.as_str(), "LAMBDA" | "@APPLY")
                || named_lambda(wb, at, name).is_some()
                || args
                    .iter()
                    .any(|arg| has_function(wb, at, arg, depth, left))
        }
        Expr::Name(name) if depth < MAX_DEPTH => {
            lines::definition(wb, at, name).is_some_and(|(sheet, definition)| {
                has_function(wb, (sheet, at.1, at.2), &definition, depth + 1, left)
            })
        }
        _ => false,
    }
}

/// A result, as far as it can be seen.
#[derive(Clone, Copy)]
struct Seen {
    /// There can be more than one row, and more than one column.
    rows: bool,
    cols: bool,
    /// There is certainly more than one cell, if this is no error.
    is_many: bool,
    /// Its first value, which is the only one if there are no others. What is said about zeros
    /// is true for the others as well.
    number: Number,
}

impl Seen {
    fn one(number: Number) -> Self {
        Self {
            rows: false,
            cols: false,
            is_many: false,
            number,
        }
    }

    fn error() -> Self {
        Self::one(Number::error())
    }

    fn block(rows: bool, cols: bool) -> Self {
        Self {
            rows,
            cols,
            is_many: false,
            number: Number::unknown(false),
        }
    }

    /// A block that is there as it is, in cells or values.
    fn sure(rows: bool, cols: bool) -> Self {
        Self {
            is_many: rows || cols,
            ..Self::block(rows, cols)
        }
    }

    /// One of these, and a test says which one.
    fn either(test: Self, values: &[Self]) -> Self {
        let numbers: Vec<Number> = values.iter().map(|value| value.number).collect();
        Self {
            number: Number::either(&numbers, test.number.is_told),
            is_many: values.iter().all(|value| value.is_many),
            ..values.iter().copied().fold(test, Self::with)
        }
    }

    /// Nothing is certain about it.
    fn anything() -> Self {
        Self {
            number: Number::unknown(true),
            ..Self::block(true, true)
        }
    }

    fn fills(self) -> bool {
        self.rows || self.cols
    }

    /// The size of what is worked out with both, or of either one.
    fn with(self, other: Self) -> Self {
        Self {
            rows: self.rows || other.rows,
            cols: self.cols || other.cols,
            is_many: self.is_many || other.is_many,
            ..self
        }
    }

    /// The number, if it is the only value.
    fn known(self) -> Option<f64> {
        self.number.is.filter(|_| !self.fills())
    }

    /// Whether `SWITCH` takes this for the other one.
    fn is_same(self, other: Self) -> Option<bool> {
        self.known().zip(other.known())?;
        let (a, b) = self.number.value().zip(other.number.value())?;
        Some(values_equal(&a, &b))
    }
}

/// What a known number is. Each of these counts as one where a number is wanted, but not for a
/// comparison, a test or a sum.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Number,
    Bool,
    Text,
    /// Nothing at all.
    Blank,
}

/// A number for a row or column, as far as it can be seen.
#[derive(Clone, Copy)]
struct Number {
    /// An error is not a number, or not a finite one.
    is: Option<f64>,
    kind: Kind,
    never_zero: bool,
    /// It comes from something that a function was told, known or not. Somebody who writes
    /// `INDEX(A1:A9,B1)` wants one of the cells, but a function can be called with anything.
    is_told: bool,
}

impl Number {
    fn of(number: f64) -> Self {
        Self {
            is: Some(number),
            kind: Kind::Number,
            never_zero: false,
            is_told: false,
        }
    }

    fn truth(is_true: bool) -> Self {
        Self {
            kind: Kind::Bool,
            ..Self::of(f64::from(u8::from(is_true)))
        }
    }

    /// A text that is read as this number.
    fn text(number: f64) -> Self {
        Self {
            kind: Kind::Text,
            ..Self::of(number)
        }
    }

    fn blank() -> Self {
        Self {
            kind: Kind::Blank,
            ..Self::of(0.)
        }
    }

    fn error() -> Self {
        Self::of(f64::NAN)
    }

    fn unknown(is_told: bool) -> Self {
        Self {
            is: None,
            kind: Kind::Number,
            never_zero: false,
            is_told,
        }
    }

    /// Whether `INDEX` can give all rows or columns for it.
    fn can_mean_all(self) -> bool {
        match self.is {
            Some(number) => number.trunc() == 0.,
            None => self.is_told && !self.never_zero,
        }
    }

    fn is_never_zero(self) -> bool {
        match self.is {
            Some(number) => number.trunc() != 0.,
            None => self.never_zero,
        }
    }

    /// The value, if a comparison with it is certain.
    fn value(self) -> Option<CellValue> {
        let number = self.is.filter(|number| number.is_finite())?;
        match self.kind {
            Kind::Number => Some(CellValue::Number(number)),
            Kind::Bool => Some(CellValue::Bool(number != 0.)),
            Kind::Text | Kind::Blank => None,
        }
    }

    /// One of these, or an error, and nobody knows which one. `is_told` if something that a
    /// function was told says it.
    fn either(all: &[Self], is_told: bool) -> Self {
        let can_be_zero = |number: &Self| number.is_told || number.can_mean_all();
        Self {
            never_zero: all.iter().all(|number| number.is_never_zero()),
            ..Self::unknown(is_told || all.iter().any(can_be_zero))
        }
    }

    /// What is worked out with these in a way that is not looked at.
    fn from(all: &[Self]) -> Self {
        Self::unknown(all.iter().any(|number| number.is_told))
    }

    fn binary(self, op: BinaryOp, other: Self) -> Self {
        let is_told = self.is_told || other.is_told;
        let is_error = |number: Self| number.is.is_some_and(|n| !n.is_finite());
        let known = if is_error(self) || is_error(other) {
            Some(Self::error())
        } else {
            let all = self.is.zip(other.is);
            match op {
                BinaryOp::Add => all.map(|(a, b)| Self::of(a + b)),
                BinaryOp::Sub => all.map(|(a, b)| Self::of(a - b)),
                BinaryOp::Mul => all.map(|(a, b)| Self::of(a * b)),
                BinaryOp::Div => all.map(|(a, b)| Self::of(a / b)),
                BinaryOp::Pow => all.map(|(a, b)| Self::of(a.powf(b))),
                BinaryOp::Concat => None,
                BinaryOp::Eq
                | BinaryOp::Neq
                | BinaryOp::Lt
                | BinaryOp::Lte
                | BinaryOp::Gt
                | BinaryOp::Gte => self
                    .value()
                    .zip(other.value())
                    .map(|(a, b)| Self::truth(compare_binary(op, &a, &b) == CellValue::Bool(true))),
            }
        };
        // Nothing times any number is nothing, but it can be an error.
        let is_nothing = op == BinaryOp::Mul && (self.is == Some(0.) || other.is == Some(0.));
        match known {
            Some(number) => Self { is_told, ..number },
            None => Self::unknown(is_told || is_nothing),
        }
    }
}

/// The names that are given around a part, the last one first. A function keeps those that were
/// there when it got its own name.
type Names = Option<Rc<Name>>;

struct Name {
    name: String,
    value: Given,
    before: Names,
}

/// What a name stands for.
#[derive(Clone)]
enum Given {
    Function(Rc<Function>),
    Value(Seen),
}

struct Function {
    definition: Expr,
    /// The sheet where it is written, and the names that it knows there.
    sheet: usize,
    names: Names,
}

struct Look<'a> {
    wb: &'a Workbook,
    names: Names,
    /// This is in a function. There a number that is not looked at can always be a zero.
    is_inside: bool,
    /// The parts that were looked at.
    seen: u64,
}

impl Look<'_> {
    fn find(&self, name: &str) -> Option<&Given> {
        let mut next = self.names.as_deref();
        while let Some(given) = next {
            if same_name(&given.name, plain(name)) {
                return Some(&given.value);
            }
            next = given.before.as_deref();
        }
        None
    }

    fn give(&mut self, name: &str, value: Given) {
        self.names = Some(Rc::new(Name {
            name: plain(name).to_owned(),
            value,
            before: self.names.take(),
        }));
    }

    /// What a name stands for that gets this.
    fn given(&mut self, at: CellCoord, expr: &Expr, depth: usize) -> Given {
        if is_lambda(expr) {
            return Given::Function(self.function(at, expr));
        }
        if let Expr::Name(name) = expr {
            if let Some(Given::Function(function)) = self.find(name) {
                return Given::Function(function.clone());
            }
        }
        Given::Value(self.part(at, expr, depth))
    }

    fn function(&mut self, at: CellCoord, definition: &Expr) -> Rc<Function> {
        self.seen = self.seen.saturating_add(parts(definition));
        Rc::new(Function {
            definition: definition.clone(),
            sheet: at.0,
            names: self.names.clone(),
        })
    }

    /// The same for the parameter of a function.
    fn told(&mut self, at: CellCoord, expr: &Expr, depth: usize) -> Given {
        match self.given(at, expr, depth) {
            Given::Value(mut value) => {
                value.number.is_told = true;
                Given::Value(value)
            }
            function => function,
        }
    }

    /// What a function gives that gets these. It knows its own names, whatever has the same
    /// ones where it is called.
    fn called(
        &mut self,
        at: CellCoord,
        function: &Function,
        args: Vec<Given>,
        depth: usize,
    ) -> Seen {
        // One that calls itself has no end here.
        if depth >= MAX_DEPTH {
            return Seen::anything();
        }
        let Ok((body, params)) = signature(&function.definition, args.len()) else {
            return Seen::error();
        };
        self.seen = self.seen.saturating_add(params.len() as u64);
        let outside = std::mem::replace(&mut self.names, function.names.clone());
        let was_inside = std::mem::replace(&mut self.is_inside, true);
        let mut args = args.into_iter();
        for name in params {
            let nothing = || Given::Value(Seen::one(Number::blank()));
            self.give(name, args.next().unwrap_or_else(nothing));
        }
        let found = self.part((function.sheet, at.1, at.2), body, depth + 1);
        self.names = outside;
        self.is_inside = was_inside;
        found
    }

    fn part(&mut self, at: CellCoord, expr: &Expr, depth: usize) -> Seen {
        self.seen = self.seen.saturating_add(1);
        if self.seen > MOST_SEEN {
            return Seen::anything();
        }
        match expr {
            Expr::Number(number) => Seen::one(Number::of(*number)),
            Expr::Bool(is_true) => Seen::one(Number::truth(*is_true)),
            Expr::Missing => Seen::one(Number::blank()),
            Expr::Error(_) => Seen::error(),
            Expr::Text(text) => {
                let number = match regional_number(self.wb, text) {
                    Some(Ok(number)) => Number::text(number),
                    _ => Number::unknown(self.is_inside),
                };
                Seen::one(number)
            }
            Expr::Array(grid) => match grid.cells.as_slice() {
                [CellValue::Empty] if grid.is_one() => Seen::one(Number::blank()),
                [CellValue::RichText(_)] if grid.is_one() => Seen::one(Number::unknown(false)),
                [value] if grid.is_one() => self.part(at, &literal(value), depth),
                values => {
                    let (rows, cols) = grid.size();
                    let never_zero = values.len() <= MOST_VALUES
                        && values.iter().all(|value| match value {
                            CellValue::Number(number) => number.trunc() != 0.,
                            CellValue::Bool(is_true) => *is_true,
                            CellValue::Error(_) => true,
                            _ => false,
                        });
                    self.seen = self
                        .seen
                        .saturating_add(values.len().min(MOST_VALUES) as u64);
                    Seen {
                        number: Number {
                            never_zero,
                            ..Number::unknown(self.is_inside)
                        },
                        ..Seen::sure(rows > 1, cols > 1)
                    }
                }
            },
            Expr::RangeRef {
                start_row,
                start_col,
                end_row,
                end_col,
                ..
            } => Seen::sure(start_row != end_row, start_col != end_col),
            // How many cells they mean is not known before.
            Expr::Spilled(_) => Seen::anything(),
            _ if is_moving(expr) => Seen::anything(),
            Expr::Name(name) => match self.find(name) {
                Some(Given::Value(value)) => *value,
                // Without a call it is an error.
                Some(Given::Function(_)) => Seen::one(Number::unknown(false)),
                None => match lines::definition(self.wb, at, name) {
                    Some(_) if depth >= MAX_DEPTH => Seen::anything(),
                    Some((sheet, definition)) => {
                        let outside = self.names.take();
                        let found = self.part((sheet, at.1, at.2), &definition, depth + 1);
                        self.names = outside;
                        found
                    }
                    None => Seen::one(Number::unknown(false)),
                },
            },
            Expr::Unary { op, expr } => {
                let mut value = self.part(at, expr, depth);
                let number = &mut value.number;
                number.is = number.is.map(|n| match op {
                    UnaryOp::Neg => -n,
                    UnaryOp::Pos => n,
                    UnaryOp::Percent => n / 100.,
                });
                number.kind = Kind::Number;
                number.never_zero &= *op != UnaryOp::Percent;
                value
            }
            Expr::Binary { left, rest } => {
                let mut left = self.part(at, left, depth);
                for (op, right) in rest {
                    let right = self.part(at, right, depth);
                    let mut number = left.number.binary(*op, right.number);
                    let is_sum = matches!(
                        op,
                        BinaryOp::Add
                            | BinaryOp::Sub
                            | BinaryOp::Mul
                            | BinaryOp::Div
                            | BinaryOp::Pow
                    );
                    // A text, or whether one is more than another one, is not looked at.
                    number.is_told |= self.is_inside && !is_sum && number.is.is_none();
                    left = Seen {
                        number,
                        ..left.with(right)
                    };
                }
                left
            }
            Expr::Call { name, args } => self.call(at, name, args, depth),
            _ => Seen::one(Number::unknown(false)),
        }
    }

    fn call(&mut self, at: CellCoord, name: &str, args: &[Expr], depth: usize) -> Seen {
        match (name, args) {
            (BLOCK, [expr]) => return self.part(at, expr, depth),
            ("LET", _) => return self.named(at, args, depth),
            // Without a call it is an error.
            ("LAMBDA", _) => return Seen::one(Number::unknown(false)),
            ("ISOMITTED", _) => return Seen::one(Number::unknown(true)),
            ("@APPLY", [function, args @ ..]) => {
                let Given::Function(function) = self.given(at, function, depth) else {
                    return Seen::anything();
                };
                let args = args.iter().map(|arg| self.told(at, arg, depth)).collect();
                return self.called(at, &function, args, depth);
            }
            ("REDUCE", [initial, values, function]) => {
                // Here each step gives one value, but Excel can have a block.
                let Given::Function(function) = self.given(at, function, depth) else {
                    return Seen::anything();
                };
                let value = || Given::Value(Seen::one(Number::unknown(true)));
                let mut step = self.called(at, &function, vec![value(), value()], depth);
                if *initial == Expr::Missing {
                    // The first value is there without a call, and can be the only one.
                    step.number = Number::unknown(true);
                }
                let found = step
                    .with(self.part(at, initial, depth))
                    .with(self.part(at, values, depth));
                return Seen {
                    is_many: false,
                    ..found
                };
            }
            ("REDUCE", _) => return Seen::error(),
            _ => {}
        }
        if let Some((sheet, definition)) = named_lambda(self.wb, at, name) {
            let args = args.iter().map(|arg| self.told(at, arg, depth)).collect();
            let function = Function {
                definition,
                sheet,
                names: None,
            };
            return self.called(at, &function, args, depth);
        }
        match (name, args) {
            ("IF", [test, rest @ ..]) if matches!(rest.len(), 1 | 2) => {
                let test = self.part(at, test, depth);
                let (yes, no) = (&rest[0], rest.get(1).unwrap_or(FALSE));
                if let Some(number) = test.known() {
                    // A text with a number is not true or false.
                    if !number.is_finite() || test.number.kind == Kind::Text {
                        let mut found = Seen::error();
                        found.number.is_told = test.number.is_told;
                        return found;
                    }
                    let chosen = if number == 0. { no } else { yes };
                    let mut found = self.part(at, chosen, depth);
                    found.number.is_told |= test.number.is_told;
                    return found;
                }
                let values = [self.part(at, yes, depth), self.part(at, no, depth)];
                Seen::either(test, &values)
            }
            ("CHOOSE", [which, rest @ ..]) if !rest.is_empty() => {
                let which = self.part(at, which, depth);
                if let Some(number) = which.known() {
                    let is_one = number >= 1. && number < args.len() as f64;
                    let Some(arg) = args.get(number as usize).filter(|_| is_one) else {
                        return Seen::error();
                    };
                    let mut found = self.part(at, arg, depth);
                    found.number.is_told |= which.number.is_told;
                    return found;
                }
                let rest: Vec<Seen> = rest.iter().map(|arg| self.part(at, arg, depth)).collect();
                Seen::either(which, &rest)
            }
            _ => {
                let seen = args.iter().map(|arg| self.part(at, arg, depth));
                let mut seen: Vec<Seen> = seen.collect();
                if adds_up(name) {
                    for (arg, value) in args.iter().zip(&mut seen) {
                        let is_read = matches!(value.number.kind, Kind::Bool | Kind::Text);
                        if is_read && value.known().is_some() && self.is_literal(arg) {
                            value.number.kind = Kind::Number;
                        }
                    }
                }
                let mut found = result(name, args, &seen);
                // `INDEX` says more itself. The others here get a function that says anything.
                let is_open = self.is_inside && name != "INDEX"
                    || matches!(name, "MAP" | "SCAN" | "BYROW" | "BYCOL");
                found.number.is_told |= is_open && found.number.is.is_none();
                found
            }
        }
    }

    /// Whether `SUM` gets the one value of this as if it was written there. Then TRUE and a text
    /// with a number count, and in a block they do not.
    fn is_literal(&mut self, arg: &Expr) -> bool {
        self.seen = self.seen.saturating_add(parts(arg));
        !from_block(arg) && self.has_no_blocks(arg)
    }

    /// Whether no name in this can stand for a block. All that a function is told is one.
    fn has_no_blocks(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Name(name) => match self.find(name) {
                Some(Given::Value(value)) => !self.is_inside && !value.fills(),
                Some(Given::Function(_)) => false,
                None => true,
            },
            Expr::Unary { expr, .. } => self.has_no_blocks(expr),
            Expr::Binary { left, rest } => {
                self.has_no_blocks(left) && rest.iter().all(|(_, right)| self.has_no_blocks(right))
            }
            // These have names of their own.
            Expr::Call { name, .. } if matches!(name.as_str(), "LET" | "LAMBDA" | "@APPLY") => {
                false
            }
            Expr::Call { args, .. } => args.iter().all(|arg| self.has_no_blocks(arg)),
            _ => true,
        }
    }

    /// The result of a `LET`.
    fn named(&mut self, at: CellCoord, args: &[Expr], depth: usize) -> Seen {
        let Some((result, names)) = args.split_last() else {
            return Seen::error();
        };
        let mut known = HashSet::new();
        let is_new = |pair: &[Expr; 2]| match &pair[0] {
            Expr::Name(name) => known.insert(name.to_lowercase()),
            _ => false,
        };
        let (pairs, rest) = names.as_chunks::<2>();
        if pairs.is_empty() || !rest.is_empty() || !pairs.iter().all(is_new) {
            return Seen::error();
        }
        let outside = self.names.clone();
        for [name, value] in pairs {
            // The value does not know its own name.
            let value = self.given(at, value, depth);
            if let Expr::Name(name) = name {
                self.give(name, value);
            }
        }
        let found = self.part(at, result, depth);
        self.names = outside;
        found
    }
}

/// Functions that only count the numbers of a block.
fn adds_up(name: &str) -> bool {
    matches!(name, "SUM" | "PRODUCT" | "MIN" | "MAX")
}

/// What a function of Excel gives for arguments that were looked at.
fn result(name: &str, args: &[Expr], seen: &[Seen]) -> Seen {
    let numbers: Vec<Number> = seen.iter().map(|value| value.number).collect();
    let all = || seen.iter().copied().reduce(Seen::with);
    let sized = |rows: bool, cols: bool| Seen {
        number: Number::from(&numbers),
        ..Seen::block(rows, cols)
    };
    let like = |value: Option<Seen>| value.map_or(sized(true, true), |v| sized(v.rows, v.cols));
    // Whether a size that is asked for is not certain to be one.
    let is_more = |index: usize| {
        let size = seen.get(index).map(|size| size.known().map(f64::trunc));
        size.is_some_and(|size| size != Some(1.))
    };
    match (name, seen) {
        ("INDEX", [from, places @ ..]) if matches!(places.len(), 1 | 2) => index(*from, places),
        ("INDEX", _) => Seen::anything(),
        ("IFERROR" | "IFNA", [value, fallback]) => {
            let number = match value.known() {
                Some(number) if number.is_finite() => value.number,
                _ => Number::either(&[value.number, fallback.number], false),
            };
            Seen {
                number,
                is_many: value.is_many,
                ..value.with(*fallback)
            }
        }
        // All of them count for the size, also those that are not chosen.
        ("IFS" | "SWITCH", _) => {
            let is_switch = name == "SWITCH";
            let is_complete = if is_switch {
                seen.len() > 2
            } else {
                !seen.is_empty() && seen.len().is_multiple_of(2)
            };
            Seen {
                number: if is_complete {
                    chosen(is_switch, seen)
                } else {
                    Number::error()
                },
                ..like(all())
            }
        }
        ("XLOOKUP", [value, list, from, rest @ ..]) => {
            // One cell to look at can go with a row or column, which is then the result.
            let is_line = (list.is_many || !from.fills()) && !(from.rows && from.cols);
            let found = if is_line { *value } else { value.with(*from) };
            like(Some(rest.first().map_or(found, |none| found.with(*none))))
        }
        ("XMATCH", [value, ..]) => Seen {
            number: number(name, seen, &numbers),
            ..like(Some(*value))
        },
        // The value of one cell is asked for.
        ("SINGLE", _) => sized(false, false),
        ("TRANSPOSE", [value]) => Seen {
            is_many: value.is_many,
            ..sized(value.cols, value.rows)
        },
        ("SORT" | "SORTBY", [value, ..]) => Seen {
            is_many: value.is_many,
            ..like(Some(*value))
        },
        // What is left can be one cell.
        ("UNIQUE" | "TAKE" | "DROP", [value, ..]) => like(Some(*value)),
        ("FILTER", [value, _, rest @ ..]) => {
            like(Some(rest.first().map_or(*value, |none| value.with(*none))))
        }
        ("TOCOL", [value, ..]) => sized(value.fills(), false),
        ("TOROW", [value, ..]) => sized(false, value.fills()),
        ("CHOOSECOLS", [value, which]) => sized(value.rows, which.fills()),
        ("CHOOSEROWS", [value, which]) => sized(which.fills(), value.cols),
        ("SEQUENCE", [_, ..]) if !seen.iter().any(|value| value.fills()) => {
            sized(is_more(0), is_more(1))
        }
        ("MAP", [_, _, ..]) => like(all()),
        ("SCAN", [_, values, _]) => like(Some(*values)),
        ("BYROW", [values, _]) => sized(values.rows, false),
        ("BYCOL", [values, _]) => sized(false, values.cols),
        _ if is_spilling(name) => sized(true, true),
        _ => {
            let number = number(name, seen, &numbers);
            let mut found = Seen::one(number);
            let is_total = is_total(name);
            for (index, (arg, value)) in args.iter().zip(seen).enumerate() {
                let is_plain = is_moving(arg)
                    || matches!(
                        arg,
                        Expr::CellRef { .. }
                            | Expr::RangeRef { .. }
                            | Expr::Name(_)
                            | Expr::Array(_)
                    );
                // `MIRR` makes one value out of its first argument, but has one for each rate.
                let is_setting = name == "TEXTJOIN" && index < 2;
                let is_whole = takes_whole(name, index) && !is_setting;
                if !(is_whole && (is_plain || is_total)) && !is_one_number(name, arg) {
                    found = found.with(*value);
                }
            }
            // Not all of these have a value for each one that they get.
            found.is_many = false;
            found
        }
    }
}

/// What `INDEX` gives for a row, a column or both.
fn index(from: Seen, places: &[Seen]) -> Seen {
    let all = |place: &Seen| place.number.can_mean_all();
    let (rows, cols) = match places {
        [row, col] => (from.rows && all(row), from.cols && all(col)),
        // One number for a single row counts its columns, and otherwise it is a whole row.
        [place] if !from.rows => (false, from.cols && all(place)),
        [place] => (all(place), from.cols),
        _ => (true, true),
    };
    // Which value it is depends on the places, also if they are known here.
    let is_told = from.number.is_told
        || from.number.can_mean_all()
        || places.iter().any(|place| place.number.is_told);
    let found = Seen {
        number: Number {
            never_zero: from.number.is_never_zero(),
            ..Number::unknown(is_told)
        },
        ..Seen::block(rows, cols)
    };
    // Several numbers give a value for each of them.
    let found = places.iter().fold(found, |found, place| found.with(*place));
    Seen {
        is_many: false,
        ..found
    }
}

/// The number that `IFS` or `SWITCH` gives. What comes after a test that is certain does not
/// count.
fn chosen(is_switch: bool, seen: &[Seen]) -> Number {
    let (which, rest) = match seen {
        [which, rest @ ..] if is_switch => (Some(which), rest),
        _ => (None, seen),
    };
    let (pairs, last) = rest.as_chunks::<2>();
    let mut is_told = which.is_some_and(|which| which.number.is_told);
    let mut values = Vec::new();
    // Without one for all other cases it is an error.
    let mut end = Number::error();
    if let (true, [other]) = (is_switch, last) {
        end = other.number;
    }
    for [case, value] in pairs {
        is_told |= case.number.is_told;
        let test = match which {
            Some(which) => which
                .is_same(*case)
                .map(|is_same| f64::from(u8::from(is_same))),
            // `IFS` goes on after a text with a number, where `IF` has an error.
            None if case.number.kind == Kind::Text => case.known().map(|_| 0.),
            None => case.known(),
        };
        match test {
            Some(test) if !test.is_finite() => {
                end = Number::error();
                break;
            }
            Some(test) if test != 0. => {
                end = value.number;
                break;
            }
            Some(_) => {}
            None => values.push(value.number),
        }
    }
    if values.is_empty() {
        end.is_told |= is_told;
        return end;
    }
    values.push(end);
    Number::either(&values, is_told)
}

/// The number that a function gives, if its arguments say that.
fn number(name: &str, seen: &[Seen], numbers: &[Number]) -> Number {
    let known: Option<Vec<f64>> = seen.iter().map(|value| value.known()).collect();
    let is = known.and_then(|known| {
        let number = match (name, known.as_slice()) {
            ("ABS", [n]) => n.abs(),
            ("COS", [n]) => n.cos(),
            ("EXP", [n]) => n.exp(),
            ("LN", [n]) => n.ln(),
            ("SIN", [n]) => n.sin(),
            ("SQRT", [n]) => n.sqrt(),
            ("INT", [n]) => n.floor(),
            ("SIGN", [n]) if *n == 0. => 0.,
            ("SIGN", [n]) => n.signum(),
            ("TRUNC", [n]) => decimal::round(*n, 0, Rounding::TowardsZero),
            ("ROUND" | "ROUNDUP" | "ROUNDDOWN" | "TRUNC", [n, digits]) => {
                let rounding = match name {
                    "ROUND" => Rounding::Nearest,
                    "ROUNDUP" => Rounding::AwayFromZero,
                    _ => Rounding::TowardsZero,
                };
                decimal::round(*n, digits.trunc() as i32, rounding)
            }
            ("MOD", [n, by]) if *by != 0. => n - by * (n / by).floor(),
            ("SUM", all @ [_, ..]) => all.iter().sum(),
            ("PRODUCT", all @ [_, ..]) => all.iter().product(),
            ("MIN", all @ [_, ..]) => all.iter().copied().fold(f64::INFINITY, f64::min),
            ("MAX", all @ [_, ..]) => all.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            _ => return None,
        };
        // None of these passes over an error.
        let has_error = known.iter().any(|n| !n.is_finite());
        Some(if has_error { f64::NAN } else { number })
    });
    // Whether TRUE or a text counts for a sum depends on where it is. Nothing adds nothing.
    let can_be_left_out = |value: &Seen| {
        let kind = value.number.kind;
        value.known().is_some_and(f64::is_finite)
            && kind != Kind::Number
            && !(kind == Kind::Blank && name == "SUM")
    };
    let is_unsure = adds_up(name) && seen.iter().any(can_be_left_out);
    let found = Number::from(numbers);
    if let Some(is) = is.filter(|is| !is_unsure || is.is_nan()) {
        return Number {
            is_told: found.is_told,
            ..Number::of(is)
        };
    }
    // These count from one.
    let counts = matches!(
        name,
        "MATCH" | "XMATCH" | "ROW" | "ROWS" | "COLUMN" | "COLUMNS"
    );
    let is_over =
        |value: &Seen| value.number.kind == Kind::Number && value.known().is_some_and(|n| n >= 1.);
    Number {
        never_zero: counts || (name == "MAX" && seen.iter().any(is_over)),
        is_told: found.is_told || is_unsure,
        ..found
    }
}
