// SPDX-License-Identifier: MPL-2.0
//! Fields of a pivot table that a formula makes from the sums of other fields.
use crate::{CellError, JadawelError, Result};

/// A measure or a word of a command that is at least this names a calculated field, and the
/// rest is its place in the list. No sheet has that many columns.
pub(crate) const CALCULATED: u32 = 1 << 20;
/// How many of them a pivot table can have.
pub const MAX_CALCULATED_FIELDS: usize = 64;
const MAX_NAME: usize = 255;
const MAX_FORMULA: usize = 1024;
const MAX_DEPTH: usize = 48;

/// What is wrong with a calculated field.
pub const CALCULATED_NAME_MESSAGE: &str =
    "Give the calculated field a name that no other field has.";
pub const CALCULATED_FORMULA_MESSAGE: &str =
    "The formula can use field names, numbers, + - * / ^, comparisons and IF, ROUND, ABS, MIN, \
     MAX, SUM, INT, SQRT, AND, OR, NOT and IFERROR.";

/// A field with a formula, such as `Margin` that is `Sales - Costs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalculatedField {
    pub name: String,
    /// Without the equals sign. Names with spaces are between single quotes.
    pub formula: String,
}

type Found = std::result::Result<f64, CellError>;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Add,
    Subtract,
    Multiply,
    Divide,
    Power,
    Equal,
    Unequal,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Function {
    If,
    IfError,
    Round,
    Abs,
    Min,
    Max,
    Sum,
    Int,
    Sqrt,
    And,
    Or,
    Not,
}

impl Function {
    /// The function with a name, and how many values it takes.
    fn of(name: &str) -> Option<(Self, std::ops::RangeInclusive<usize>)> {
        Some(match name.to_ascii_uppercase().as_str() {
            "IF" => (Self::If, 2..=3),
            "IFERROR" => (Self::IfError, 2..=2),
            "ROUND" => (Self::Round, 2..=2),
            "ABS" => (Self::Abs, 1..=1),
            "MIN" => (Self::Min, 1..=32),
            "MAX" => (Self::Max, 1..=32),
            "SUM" => (Self::Sum, 1..=32),
            "INT" => (Self::Int, 1..=1),
            "SQRT" => (Self::Sqrt, 1..=1),
            "AND" => (Self::And, 1..=32),
            "OR" => (Self::Or, 1..=32),
            "NOT" => (Self::Not, 1..=1),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Number(f64),
    /// The place of a field: the columns of the source, and then the calculated ones.
    Field(usize),
    Negative(Box<Expr>),
    Two(Op, Box<Expr>, Box<Expr>),
    Call(Function, Vec<Expr>),
}

impl Expr {
    fn each_field(&self, run: &mut impl FnMut(usize)) {
        match self {
            Self::Number(_) => {}
            Self::Field(at) => run(*at),
            Self::Negative(own) => own.each_field(run),
            Self::Two(_, a, b) => {
                a.each_field(run);
                b.each_field(run);
            }
            Self::Call(_, all) => all.iter().for_each(|own| own.each_field(run)),
        }
    }

    fn value(&self, fields: &[Found]) -> Found {
        let is = |yes: bool| Ok(f64::from(u8::from(yes)));
        let found = match self {
            Self::Number(n) => *n,
            Self::Field(at) => fields.get(*at).copied().unwrap_or(Err(CellError::Name))?,
            Self::Negative(own) => -own.value(fields)?,
            Self::Two(op, a, b) => {
                let (a, b) = (a.value(fields)?, b.value(fields)?);
                match op {
                    Op::Add => a + b,
                    Op::Subtract => a - b,
                    Op::Multiply => a * b,
                    Op::Divide if b == 0. => return Err(CellError::Div0),
                    Op::Divide => a / b,
                    Op::Power => a.powf(b),
                    Op::Equal => return is(a == b),
                    Op::Unequal => return is(a != b),
                    Op::Less => return is(a < b),
                    Op::LessOrEqual => return is(a <= b),
                    Op::Greater => return is(a > b),
                    Op::GreaterOrEqual => return is(a >= b),
                }
            }
            Self::Call(function, all) => {
                let own = |at: usize| all.get(at).map_or(Ok(0.), |own| own.value(fields));
                match function {
                    Function::If => return own(if own(0)? != 0. { 1 } else { 2 }),
                    Function::IfError => return own(0).or_else(|_| own(1)),
                    Function::Round => {
                        let scale = 10_f64.powi(own(1)?.clamp(-15., 15.) as i32);
                        let n = own(0)?;
                        // Halves go away from zero, also if the last bit is missing.
                        let near = (n * scale).abs();
                        (near + near * f64::EPSILON).round().copysign(n) / scale
                    }
                    Function::Abs => own(0)?.abs(),
                    Function::Int => own(0)?.floor(),
                    Function::Sqrt => own(0)?.sqrt(),
                    Function::Not => return is(own(0)? == 0.),
                    _ => {
                        let all: std::result::Result<Vec<f64>, _> =
                            all.iter().map(|own| own.value(fields)).collect();
                        let all = all?;
                        match function {
                            Function::Min => all.into_iter().fold(f64::INFINITY, f64::min),
                            Function::Max => all.into_iter().fold(f64::NEG_INFINITY, f64::max),
                            Function::And => return is(all.iter().all(|n| *n != 0.)),
                            Function::Or => return is(all.iter().any(|n| *n != 0.)),
                            _ => all.into_iter().sum(),
                        }
                    }
                }
            }
        };
        match found.is_finite() {
            true => Ok(found),
            false => Err(CellError::Num),
        }
    }
}

struct Reader<'a> {
    rest: &'a str,
    names: &'a [String],
}

impl Reader<'_> {
    fn takes(&mut self, sign: &str) -> bool {
        self.rest = self.rest.trim_start();
        match self.rest.strip_prefix(sign) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn compared(&mut self, depth: usize) -> Option<Expr> {
        let mut left = self.added(depth)?;
        let signs = [
            ("<>", Op::Unequal),
            ("<=", Op::LessOrEqual),
            (">=", Op::GreaterOrEqual),
            ("=", Op::Equal),
            ("<", Op::Less),
            (">", Op::Greater),
        ];
        while let Some((_, op)) = signs.iter().find(|(sign, _)| self.takes(sign)) {
            left = Expr::Two(*op, left.into(), self.added(depth)?.into());
        }
        Some(left)
    }

    fn added(&mut self, depth: usize) -> Option<Expr> {
        let mut left = self.multiplied(depth)?;
        loop {
            let op = match () {
                () if self.takes("+") => Op::Add,
                () if self.takes("-") => Op::Subtract,
                () => return Some(left),
            };
            left = Expr::Two(op, left.into(), self.multiplied(depth)?.into());
        }
    }

    fn multiplied(&mut self, depth: usize) -> Option<Expr> {
        let mut left = self.raised(depth)?;
        loop {
            let op = match () {
                () if self.takes("*") => Op::Multiply,
                () if self.takes("/") => Op::Divide,
                () => return Some(left),
            };
            left = Expr::Two(op, left.into(), self.raised(depth)?.into());
        }
    }

    fn raised(&mut self, depth: usize) -> Option<Expr> {
        let mut left = self.signed(depth)?;
        while self.takes("^") {
            left = Expr::Two(Op::Power, left.into(), self.signed(depth)?.into());
        }
        Some(left)
    }

    fn signed(&mut self, depth: usize) -> Option<Expr> {
        let mut is_negative = false;
        loop {
            if self.takes("-") {
                is_negative = !is_negative;
            } else if !self.takes("+") {
                break;
            }
        }
        let mut own = self.one(depth)?;
        while self.takes("%") {
            own = Expr::Two(Op::Divide, own.into(), Expr::Number(100.).into());
        }
        Some(match is_negative {
            true => Expr::Negative(own.into()),
            false => own,
        })
    }

    fn one(&mut self, depth: usize) -> Option<Expr> {
        let depth = depth.checked_sub(1)?;
        if self.takes("(") {
            let own = self.compared(depth)?;
            return self.takes(")").then_some(own);
        }
        if self.takes("'") {
            return self.quoted();
        }
        let first = self.rest.chars().next()?;
        if first.is_ascii_digit() || first == '.' {
            return self.number();
        }
        if !first.is_alphabetic() && first != '_' {
            return None;
        }
        let is_part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
        let mut end = 0;
        for (at, c) in self.rest.char_indices() {
            // A space is a part of a name if the name goes on behind it.
            let goes_on = || self.rest[at..].trim_start().starts_with(is_part);
            // Marks of letters belong to the letter before them.
            let is_mark = !c.is_ascii() && !c.is_whitespace() && !c.is_alphanumeric();
            if !(is_part(c) || is_mark || (c == ' ' && goes_on())) {
                break;
            }
            end = at + c.len_utf8();
        }
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        if self.takes("(") {
            let (function, count) = Function::of(name)?;
            let mut all = Vec::new();
            while !self.takes(")") {
                if !all.is_empty() && !(self.takes(",") || self.takes(";")) {
                    return None;
                }
                all.push(self.compared(depth)?);
            }
            return count
                .contains(&all.len())
                .then_some(Expr::Call(function, all));
        }
        self.field(name)
    }

    fn quoted(&mut self) -> Option<Expr> {
        let mut name = String::new();
        loop {
            let end = self.rest.find('\'')?;
            name.push_str(&self.rest[..end]);
            self.rest = &self.rest[end + 1..];
            // Two of them are one that belongs to the name.
            match self.rest.strip_prefix('\'') {
                Some(rest) => {
                    name.push('\'');
                    self.rest = rest;
                }
                None => return self.field(&name),
            }
        }
    }

    fn number(&mut self) -> Option<Expr> {
        let bytes = self.rest.as_bytes();
        let mut end = 0;
        while let Some(b) = bytes.get(end) {
            let is_power = matches!(b, b'e' | b'E')
                && match bytes.get(end + 1) {
                    Some(b'+' | b'-') => bytes.get(end + 2).is_some_and(u8::is_ascii_digit),
                    Some(next) => next.is_ascii_digit(),
                    None => false,
                };
            if is_power {
                end += 1;
            } else if !b.is_ascii_digit() && *b != b'.' {
                break;
            }
            end += 1;
        }
        let (own, rest) = self.rest.split_at(end);
        self.rest = rest;
        let n: f64 = own.parse().ok()?;
        n.is_finite().then_some(Expr::Number(n))
    }

    fn field(&self, name: &str) -> Option<Expr> {
        let name = folded(name);
        let at = self.names.iter().position(|own| *own == name)?;
        Some(Expr::Field(at))
    }
}

/// A name as names are compared.
fn folded(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The formulas of the calculated fields of one pivot table.
pub(crate) struct Formulas {
    /// How many columns the source has.
    width: usize,
    /// Those that cannot be worked out are `None`.
    all: Vec<Option<Expr>>,
    /// Those that others need come first.
    order: Vec<usize>,
}

impl Formulas {
    /// `headings` are the names of the columns of the source.
    pub fn of(fields: &[CalculatedField], headings: &[String]) -> Result<Self> {
        let message = |text: &str| JadawelError::MalformedContent(text.into());
        if fields.len() > MAX_CALCULATED_FIELDS {
            return Err(message(CALCULATED_NAME_MESSAGE));
        }
        let mut names: Vec<String> = headings.iter().map(|name| folded(name)).collect();
        for field in fields {
            let name = folded(&field.name);
            let is_good = !name.is_empty()
                && field.name.chars().count() <= MAX_NAME
                && !field.name.chars().any(char::is_control)
                && !names.contains(&name);
            if !is_good {
                return Err(message(CALCULATED_NAME_MESSAGE));
            }
            names.push(name);
        }
        let read = |field: &CalculatedField| {
            if field.formula.len() > MAX_FORMULA {
                return None;
            }
            let text = field.formula.trim();
            let mut reader = Reader {
                rest: text.strip_prefix('=').unwrap_or(text),
                names: &names,
            };
            let own = reader.compared(MAX_DEPTH)?;
            reader.rest.trim().is_empty().then_some(own)
        };
        let mut all: Vec<Option<Expr>> = fields.iter().map(read).collect();
        let width = headings.len();
        let mut order: Vec<usize> = Vec::new();
        // One that only needs those that are known is known too. The rest go in circles.
        loop {
            let before = order.len();
            for (at, own) in all.iter().enumerate() {
                let Some(own) = own.as_ref().filter(|_| !order.contains(&at)) else {
                    continue;
                };
                let mut is_ready = true;
                own.each_field(&mut |field| {
                    is_ready &= field < width || order.contains(&(field - width));
                });
                if is_ready {
                    order.push(at);
                }
            }
            if order.len() == before {
                break;
            }
        }
        for (at, own) in all.iter_mut().enumerate() {
            if !order.contains(&at) {
                *own = None;
            }
        }
        Ok(Self { width, all, order })
    }

    pub fn is_good(&self, at: usize) -> bool {
        self.all.get(at).is_some_and(Option::is_some)
    }

    /// The columns of the source that these need, also through others.
    pub fn columns(&self, wanted: &[usize]) -> Vec<usize> {
        let mut needed = vec![false; self.width + self.all.len()];
        for at in wanted {
            if let Some(own) = needed.get_mut(self.width + at) {
                *own = true;
            }
        }
        for at in self.order.iter().rev() {
            if let Some(own) = self.all[*at].as_ref().filter(|_| needed[self.width + at]) {
                own.each_field(&mut |field| needed[field] = true);
            }
        }
        (0..self.width).filter(|at| needed[*at]).collect()
    }

    /// What all of them are for the sums of the columns. Others are the wrong name.
    pub fn values(&self, sums: &[(usize, Found)]) -> Vec<Found> {
        let mut fields = vec![Err(CellError::Name); self.width + self.all.len()];
        for (at, sum) in sums {
            fields[*at] = *sum;
        }
        for at in &self.order {
            if let Some(own) = &self.all[*at] {
                fields[self.width + at] = own.value(&fields);
            }
        }
        fields.split_off(self.width)
    }
}

/// A field name as a formula needs it.
pub fn calculated_field_name(name: &str) -> String {
    let is_plain = name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_');
    match is_plain {
        true => name.to_owned(),
        false => format!("'{}'", name.replace('\'', "''")),
    }
}

/// The number that a field has in another list of calculated fields. One that is not there
/// gets a number that none has.
pub(crate) fn renumbered(field: u32, old: &[CalculatedField], new: &[CalculatedField]) -> u32 {
    let Some(at) = field.checked_sub(CALCULATED) else {
        return field;
    };
    let name = old.get(at as usize).map(|own| folded(&own.name));
    let mut all = new.iter().map(|own| Some(folded(&own.name)));
    let place = all.position(|own| own == name);
    place.map_or(u32::MAX, |at| CALCULATED + at as u32)
}
