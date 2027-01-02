// SPDX-License-Identifier: MPL-2.0
//! What can be seen of a result without working it out: whether it has several rows or columns,
//! and whether it can be a zero, for which `INDEX` gives all of them. What is not certain counts
//! as both.
use super::lambda::{is_lambda, parts, plain};
use super::*;
use std::rc::Rc;

/// How many parts of formulas are looked at for one result.
const MOST_SEEN: u64 = 100_000;
/// How many functions and names of the workbook are looked at inside one another.
const MAX_DEPTH: usize = 8;
/// What `IF` gives without a third argument.
const FALSE: &Expr = &Expr::Bool(false);

/// Whether this part of a formula can have more than one value.
pub(super) fn can_fill(wb: &Workbook, at: CellCoord, expr: &Expr) -> bool {
    let mut look = Look {
        wb,
        names: None,
        seen: 0,
    };
    look.part(at, expr, 0).fills()
}

/// A result, as far as it can be seen.
#[derive(Clone, Copy)]
struct Seen {
    /// There can be more than one row, and more than one column.
    rows: bool,
    cols: bool,
    /// Its first value, which is the only one if there are no others.
    number: Number,
}

impl Seen {
    fn one(number: Number) -> Self {
        Self {
            rows: false,
            cols: false,
            number,
        }
    }

    fn block(rows: bool, cols: bool) -> Self {
        Self {
            rows,
            cols,
            number: Number::unknown(false),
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
            ..self
        }
    }

    /// The number, if it is the only value.
    fn known(self) -> Option<f64> {
        self.number.is.filter(|_| !self.fills())
    }
}

/// A number for a row or column, as far as it can be seen.
#[derive(Clone, Copy)]
struct Number {
    /// An error is not a number, or not a finite one.
    is: Option<f64>,
    never_zero: bool,
    /// It comes from something that a function was told, known or not. Somebody who writes
    /// `INDEX(A1:A9,B1)` wants one of the cells, but a function can be called with anything.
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

    /// One of these two, and nobody knows which one.
    fn or(self, other: Self) -> Self {
        Self {
            is: self.is.filter(|_| self.is == other.is),
            never_zero: self.is_never_zero() && other.is_never_zero(),
            is_told: self.is_told || other.is_told || self.can_mean_all() || other.can_mean_all(),
        }
    }

    /// What is worked out with these in a way that is not looked at.
    fn from(all: &[Self]) -> Self {
        let is_told = all.iter().any(|number| number.is_told);
        // `COS(0)` is not looked at, and `RANDBETWEEN(1,3)` is never a zero.
        let can_be_zero = all.iter().all(|number| number.is.is_some())
            && all.iter().any(|number| number.can_mean_all());
        Self::unknown(is_told || can_be_zero)
    }

    fn binary(self, op: BinaryOp, other: Self) -> Self {
        let is_told = self.is_told || other.is_told;
        let is = self.is.zip(other.is).and_then(|(a, b)| match op {
            BinaryOp::Add => Some(a + b),
            BinaryOp::Sub => Some(a - b),
            BinaryOp::Mul => Some(a * b),
            BinaryOp::Div => Some(a / b),
            BinaryOp::Pow => Some(a.powf(b)),
            _ => None,
        });
        // Nothing times any number is nothing.
        let is_nothing = op == BinaryOp::Mul && (self.is == Some(0.) || other.is == Some(0.));
        match is.or(is_nothing.then_some(0.)) {
            Some(number) => Self {
                is_told,
                ..Self::of(number)
            },
            None => Self::from(&[self, other]),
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
        let definition = match &function.definition {
            Expr::Call { name, args } if name == "LAMBDA" => args.split_last(),
            _ => None,
        };
        // One that calls itself has no end here.
        let Some((body, params)) = definition.filter(|_| depth < MAX_DEPTH) else {
            return Seen::anything();
        };
        let outside = std::mem::replace(&mut self.names, function.names.clone());
        let mut args = args.into_iter();
        for param in params {
            let nothing = || Given::Value(Seen::one(Number::of(0.)));
            let value = args.next().unwrap_or_else(nothing);
            // Any other parameter is an error.
            if let Expr::Name(name) = param {
                self.give(name, value);
            }
        }
        let found = self.part((function.sheet, at.1, at.2), body, depth + 1);
        self.names = outside;
        found
    }

    fn part(&mut self, at: CellCoord, expr: &Expr, depth: usize) -> Seen {
        self.seen = self.seen.saturating_add(1);
        if self.seen > MOST_SEEN {
            return Seen::anything();
        }
        match expr {
            Expr::Number(number) => Seen::one(Number::of(*number)),
            Expr::Bool(is_true) => Seen::one(Number::of(f64::from(u8::from(*is_true)))),
            Expr::Missing => Seen::one(Number::of(0.)),
            Expr::Error(_) => Seen::one(Number::of(f64::NAN)),
            Expr::Text(text) => {
                let number = text.trim().parse::<f64>();
                Seen::one(number.map_or(Number::unknown(false), Number::of))
            }
            Expr::Array(grid) => match grid.cells.as_slice() {
                [CellValue::Empty] if grid.is_one() => Seen::one(Number::of(0.)),
                [CellValue::RichText(_)] if grid.is_one() => Seen::one(Number::unknown(false)),
                [value] if grid.is_one() => self.part(at, &literal(value), depth),
                _ => {
                    let (rows, cols) = grid.size();
                    Seen::block(rows > 1, cols > 1)
                }
            },
            Expr::RangeRef {
                start_row,
                start_col,
                end_row,
                end_col,
                ..
            } => Seen::block(start_row != end_row, start_col != end_col),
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
                number.never_zero &= *op != UnaryOp::Percent;
                value
            }
            Expr::Binary { left, rest } => {
                let mut left = self.part(at, left, depth);
                for (op, right) in rest {
                    let right = self.part(at, right, depth);
                    let number = left.number.binary(*op, right.number);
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
            ("REDUCE", [.., function]) => {
                // Here each step gives one value, but Excel can have a block.
                let Given::Function(function) = self.given(at, function, depth) else {
                    return Seen::anything();
                };
                let value = || Given::Value(Seen::one(Number::unknown(true)));
                let step = self.called(at, &function, vec![value(), value()], depth);
                let inputs = args[..args.len() - 1].iter();
                return inputs.fold(step, |all, arg| all.with(self.part(at, arg, depth)));
            }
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
                    return match number {
                        number if !number.is_finite() => test,
                        0. => self.part(at, no, depth),
                        _ => self.part(at, yes, depth),
                    };
                }
                let (yes, no) = (self.part(at, yes, depth), self.part(at, no, depth));
                Seen {
                    number: yes.number.or(no.number),
                    ..test.with(yes).with(no)
                }
            }
            ("CHOOSE", [which, rest @ ..]) if !rest.is_empty() => {
                let which = self.part(at, which, depth);
                if let Some(number) = which.known() {
                    let is_one = number >= 1. && number < args.len() as f64;
                    return match args.get(number as usize).filter(|_| is_one) {
                        Some(arg) => self.part(at, arg, depth),
                        None => Seen::one(Number::of(f64::NAN)),
                    };
                }
                let rest: Vec<Seen> = rest.iter().map(|arg| self.part(at, arg, depth)).collect();
                let numbers = rest.iter().map(|value| value.number);
                let number = numbers.reduce(Number::or).unwrap_or(Number::unknown(true));
                Seen {
                    number,
                    ..rest.into_iter().fold(which, Seen::with)
                }
            }
            _ => {
                let seen = args.iter().map(|arg| self.part(at, arg, depth));
                let seen: Vec<Seen> = seen.collect();
                result(name, args, &seen)
            }
        }
    }

    /// The result of a `LET`.
    fn named(&mut self, at: CellCoord, args: &[Expr], depth: usize) -> Seen {
        let Some((result, names)) = args.split_last() else {
            return Seen::one(Number::unknown(false));
        };
        let outside = self.names.clone();
        for [name, value] in names.as_chunks::<2>().0 {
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
                _ => value.number.or(fallback.number),
            };
            Seen {
                number,
                ..value.with(*fallback)
            }
        }
        // One of the values, and the last one can be for all other cases.
        ("IFS" | "SWITCH", [_, values @ ..]) => {
            let can_be_zero = values.iter().any(|value| value.number.can_mean_all());
            let found = like(all());
            Seen {
                number: Number::unknown(can_be_zero || found.number.is_told),
                ..found
            }
        }
        ("XLOOKUP", [value, list, from, rest @ ..]) => {
            let is_line = (list.fills() || !from.fills()) && !(from.rows && from.cols);
            let found = if is_line { *value } else { value.with(*from) };
            like(Some(rest.first().map_or(found, |none| found.with(*none))))
        }
        ("XMATCH", [value, ..]) => Seen {
            number: number(name, seen, &numbers),
            ..like(Some(*value))
        },
        // The value of one cell is asked for.
        ("SINGLE", _) => sized(false, false),
        ("TRANSPOSE", [value]) => sized(value.cols, value.rows),
        ("SORT" | "SORTBY" | "UNIQUE" | "TAKE" | "DROP", [value, ..]) => like(Some(*value)),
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
            if is_total(name) {
                return found;
            }
            for (index, (arg, value)) in args.iter().zip(seen).enumerate() {
                let is_plain = is_moving(arg)
                    || matches!(
                        arg,
                        Expr::CellRef { .. }
                            | Expr::RangeRef { .. }
                            | Expr::Name(_)
                            | Expr::Array(_)
                    );
                if !(is_plain && takes_whole(name, index)) && !is_one_number(name, arg) {
                    found = found.with(*value);
                }
            }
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
    let is_told = |place: &Seen| place.number.is_told && place.number.is.is_none();
    let found = Seen {
        number: Number::unknown(from.number.is_told || places.iter().any(is_told)),
        ..Seen::block(rows, cols)
    };
    // Several numbers give a value for each of them.
    places.iter().fold(found, |found, place| found.with(*place))
}

/// The number that a function gives, if its arguments say that.
fn number(name: &str, seen: &[Seen], numbers: &[Number]) -> Number {
    let known: Option<Vec<f64>> = seen.iter().map(|value| value.known()).collect();
    let is = known.and_then(|known| {
        Some(match (name, known.as_slice()) {
            ("ABS", [n]) => n.abs(),
            ("INT", [n]) => n.floor(),
            ("SIGN", [n]) if *n == 0. => 0.,
            ("SIGN", [n]) => n.signum(),
            ("TRUNC", [n]) => n.trunc(),
            ("TRUNC" | "ROUNDDOWN", [n, digits]) if digits.trunc() == 0. => n.trunc(),
            ("ROUND", [n, digits]) if digits.trunc() == 0. => n.round(),
            ("ROUNDUP", [n, digits]) if digits.trunc() == 0. => n.abs().ceil().copysign(*n),
            ("MOD", [n, by]) if *by != 0. => n - by * (n / by).floor(),
            ("SUM", all @ [_, ..]) => all.iter().sum(),
            ("PRODUCT", all @ [_, ..]) => all.iter().product(),
            // An error is not passed over.
            ("MIN" | "MAX", all) if all.iter().any(|n| !n.is_finite()) => f64::NAN,
            ("MIN", all @ [_, ..]) => all.iter().copied().fold(f64::INFINITY, f64::min),
            ("MAX", all @ [_, ..]) => all.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            _ => return None,
        })
    });
    let found = Number::from(numbers);
    if let Some(is) = is {
        return Number {
            is: Some(is),
            is_told: numbers.iter().any(|number| number.is_told),
            ..found
        };
    }
    // These count from one.
    let counts = matches!(
        name,
        "MATCH" | "XMATCH" | "ROW" | "ROWS" | "COLUMN" | "COLUMNS"
    );
    let is_over = |value: &Seen| value.known().is_some_and(|n| n >= 1.);
    Number {
        never_zero: counts || (name == "MAX" && seen.iter().any(is_over)),
        ..found
    }
}
