// SPDX-License-Identifier: MPL-2.0
//! The formulas of query steps: what `each` does with one row. They only see that row, so
//! they cannot reach files, the network or other cells.
use super::bad;
use crate::model::{CellError, CellValue as Value, MAX_CELL_TEXT_CHARS};
use crate::Result;

/// The longest formula, and how deep it can go.
pub(super) const MAX_FORMULA: usize = 4096;
const MAX_DEPTH: usize = 40;
const MAX_NODES: usize = 512;

type Found = std::result::Result<Value, CellError>;

/// Finds the place of a column by its name.
type FindColumn<'a> = &'a dyn Fn(&str) -> Result<usize>;

/// Text that is read from its start.
#[derive(Clone)]
pub(super) struct Reader<'a> {
    pub all: &'a str,
    pub at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(all: &'a str) -> Self {
        Self { all, at: 0 }
    }

    pub fn rest(&self) -> &'a str {
        &self.all[self.at..]
    }

    /// Go past spaces and comments.
    pub fn space(&mut self) -> Result<()> {
        loop {
            let rest = self.rest();
            let trimmed = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
            self.at = self.all.len() - trimmed.len();
            if trimmed.starts_with("//") {
                self.at += trimmed.find('\n').unwrap_or(trimmed.len());
            } else if trimmed.starts_with("/*") {
                self.at += trimmed.find("*/").ok_or_else(bad)? + 2;
            } else {
                return Ok(());
            }
        }
    }

    pub fn takes(&mut self, sign: &str) -> Result<bool> {
        self.space()?;
        let is_there = self.rest().starts_with(sign);
        if is_there {
            self.at += sign.len();
        }
        Ok(is_there)
    }

    pub fn needs(&mut self, sign: &str) -> Result<()> {
        self.takes(sign)?.then_some(()).ok_or_else(bad)
    }

    /// Take a word such as `then`, and not the start of a longer one.
    pub fn takes_word(&mut self, word: &str) -> Result<bool> {
        self.space()?;
        let after = self.rest().strip_prefix(word);
        let is_whole = after.is_some_and(|after| !after.starts_with(is_name));
        if is_whole {
            self.at += word.len();
        }
        Ok(is_whole)
    }

    /// A name such as `Text.Trim`, or nothing.
    pub fn name(&mut self) -> Result<&'a str> {
        self.space()?;
        let rest = self.rest();
        let starts = rest.starts_with(|c: char| c.is_alphabetic() || c == '_');
        let end = match starts {
            true => rest.find(|c: char| !is_name(c)).unwrap_or(rest.len()),
            false => 0,
        };
        self.at += end;
        Ok(&rest[..end])
    }

    /// A name of a step, which can be `#"any text"`.
    pub fn step_name(&mut self) -> Result<String> {
        if self.takes("#\"")? {
            self.at -= 1;
            return self.text();
        }
        let name = self.name()?;
        let is_word = matches!(name, "" | "let" | "in" | "each" | "if" | "then" | "else");
        if is_word {
            return Err(bad());
        }
        Ok(name.to_owned())
    }

    /// A text between quotation marks.
    pub fn text(&mut self) -> Result<String> {
        self.needs("\"")?;
        let mut out = String::new();
        loop {
            let rest = self.rest();
            let end = rest.find(['"', '#']).ok_or_else(bad)?;
            out.push_str(&rest[..end]);
            self.at += end;
            let rest = &rest[end..];
            if rest.starts_with("\"\"") {
                out.push('"');
                self.at += 2;
            } else if rest.starts_with('"') {
                self.at += 1;
                return Ok(out);
            } else if let Some(inner) = rest.strip_prefix("#(") {
                let end = inner.find(')').ok_or_else(bad)?;
                for sign in inner[..end].split(',') {
                    out.push(match sign.trim() {
                        "cr" => '\r',
                        "lf" => '\n',
                        "tab" => '\t',
                        "#" => '#',
                        code => {
                            let code = u32::from_str_radix(code, 16).map_err(|_| bad())?;
                            char::from_u32(code)
                                .filter(|c| *c != '\0')
                                .ok_or_else(bad)?
                        }
                    });
                }
                self.at += end + 3;
            } else {
                out.push('#');
                self.at += 1;
            }
        }
    }

    /// The name of a column behind its first bracket, up to the last one.
    pub fn column(&mut self) -> Result<String> {
        self.space()?;
        if self.takes("#\"")? {
            self.at -= 1;
            let name = self.text()?;
            self.needs("]")?;
            return Ok(name);
        }
        let end = self.rest().find(']').ok_or_else(bad)?;
        let name = self.rest()[..end].trim();
        self.at += end + 1;
        match name.is_empty() || name.contains(['[', '=', '"', ',']) {
            true => Err(bad()),
            false => Ok(name.to_owned()),
        }
    }

    pub fn number(&mut self) -> Result<Option<f64>> {
        self.space()?;
        let bytes = self.rest().as_bytes();
        let is_digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
        if !is_digit(0) && !(bytes.first() == Some(&b'.') && is_digit(1)) {
            return Ok(None);
        }
        let mut end = 0;
        while is_digit(end) || bytes.get(end) == Some(&b'.') {
            end += 1;
        }
        if matches!(bytes.get(end), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
            if is_digit(end + 1 + sign) {
                end += 1 + sign;
                while is_digit(end) {
                    end += 1;
                }
            }
        }
        let number: f64 = self.rest()[..end].parse().map_err(|_| bad())?;
        self.at += end;
        number.is_finite().then_some(Some(number)).ok_or_else(bad)
    }

    pub fn is_at_end(&mut self) -> Result<bool> {
        self.space()?;
        Ok(self.rest().is_empty())
    }
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.')
}

/// A text as a script has it.
pub(super) fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\"\""),
            '\r' => out.push_str("#(cr)"),
            '\n' => out.push_str("#(lf)"),
            '\t' => out.push_str("#(tab)"),
            '#' => out.push_str("#(#)"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A column of the row as a formula has it.
pub(super) fn field(name: &str) -> String {
    let is_plain = !name.is_empty()
        && name.trim() == name
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '.'));
    match is_plain {
        true => format!("[{name}]"),
        false => format!("[#{}]", quoted(name)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Or,
    And,
    Equal,
    Unequal,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    Join,
    Add,
    Subtract,
    Multiply,
    Divide,
    Otherwise,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Number,
    Logical,
    Null,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Function {
    Trim,
    Clean,
    Upper,
    Lower,
    Contains,
    StartsWith,
    EndsWith,
    Replace,
    Length,
    Start,
    End,
    Middle,
    TextFrom,
    NumberFrom,
    LogicalFrom,
    Round,
    RoundDown,
    RoundUp,
    Abs,
    Mod,
}

/// The names of the functions, and how many values each takes.
const FUNCTIONS: [(&str, Function, usize, usize); 20] = [
    ("Text.Trim", Function::Trim, 1, 1),
    ("Text.Clean", Function::Clean, 1, 1),
    ("Text.Upper", Function::Upper, 1, 1),
    ("Text.Lower", Function::Lower, 1, 1),
    ("Text.Contains", Function::Contains, 2, 2),
    ("Text.StartsWith", Function::StartsWith, 2, 2),
    ("Text.EndsWith", Function::EndsWith, 2, 2),
    ("Text.Replace", Function::Replace, 3, 3),
    ("Text.Length", Function::Length, 1, 1),
    ("Text.Start", Function::Start, 2, 2),
    ("Text.End", Function::End, 2, 2),
    ("Text.Middle", Function::Middle, 2, 3),
    ("Text.From", Function::TextFrom, 1, 1),
    ("Number.From", Function::NumberFrom, 1, 1),
    ("Logical.From", Function::LogicalFrom, 1, 1),
    ("Number.Round", Function::Round, 1, 2),
    ("Number.RoundDown", Function::RoundDown, 1, 2),
    ("Number.RoundUp", Function::RoundUp, 1, 2),
    ("Number.Abs", Function::Abs, 1, 1),
    ("Number.Mod", Function::Mod, 2, 2),
];

/// Whether this is a function of one value, such as `Text.Upper`.
pub(super) fn is_simple_function(name: &str) -> bool {
    let mut all = FUNCTIONS.iter();
    all.any(|(own, _, least, _)| *own == name && *least == 1)
}

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Constant(Value),
    /// The value itself, for a step that changes one column.
    Itself,
    Column(usize),
    Not(Box<Expr>),
    Negative(Box<Expr>),
    Two(Op, Box<Expr>, Box<Expr>),
    Is(Box<Expr>, Kind),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(Function, Vec<Expr>),
}

/// A formula that is ready for the rows of a table.
#[derive(Debug)]
pub(super) struct Formula {
    expr: Expr,
    /// How much work one row is.
    pub nodes: usize,
}

struct Parser<'a, 'c> {
    reader: Reader<'a>,
    /// `None` takes any name, for a formula without its table.
    column: Option<FindColumn<'c>>,
    nodes: usize,
}

impl Formula {
    pub fn parse(text: &str, column: FindColumn<'_>) -> Result<Self> {
        if text.len() > MAX_FORMULA {
            return Err(bad());
        }
        let mut parser = Parser {
            reader: Reader::new(text),
            column: Some(column),
            nodes: 0,
        };
        let expr = parser.whole(MAX_DEPTH)?;
        if !parser.reader.is_at_end()? {
            return Err(bad());
        }
        Ok(Self {
            expr,
            nodes: parser.nodes,
        })
    }

    /// `row` has the columns, and `own` the value that a step changes.
    pub fn value(&self, row: &[Value], own: &Value) -> Found {
        value(&self.expr, row, own)
    }

    /// Whether a row stays. Nothing is no.
    pub fn holds(&self, row: &[Value]) -> Result<bool> {
        match self.value(row, &Value::Empty) {
            Ok(Value::Bool(yes)) => Ok(yes),
            Ok(Value::Empty) => Ok(false),
            _ => Err(bad()),
        }
    }
}

/// Go past a formula that is a part of a script, and return its text.
pub(super) fn skip(reader: &mut Reader<'_>) -> Result<String> {
    reader.space()?;
    let start = reader.at;
    let mut parser = Parser {
        reader: reader.clone(),
        column: None,
        nodes: 0,
    };
    parser.whole(MAX_DEPTH)?;
    reader.at = parser.reader.at;
    let text = reader.all[start..reader.at].trim();
    match text.len() > MAX_FORMULA {
        true => Err(bad()),
        false => Ok(text.to_owned()),
    }
}

impl Parser<'_, '_> {
    fn node(&mut self, expr: Expr) -> Result<Expr> {
        self.nodes += 1;
        match self.nodes > MAX_NODES {
            true => Err(bad()),
            false => Ok(expr),
        }
    }

    fn whole(&mut self, depth: usize) -> Result<Expr> {
        let depth = depth.checked_sub(1).ok_or_else(bad)?;
        if self.reader.takes_word("if")? {
            let test = self.whole(depth)?;
            self.reader
                .takes_word("then")?
                .then_some(())
                .ok_or_else(bad)?;
            let yes = self.whole(depth)?;
            self.reader
                .takes_word("else")?
                .then_some(())
                .ok_or_else(bad)?;
            let no = self.whole(depth)?;
            return self.node(Expr::If(test.into(), yes.into(), no.into()));
        }
        self.level(0, depth)
    }

    /// The operators of a level, from those that bind least.
    fn operator(&mut self, level: usize) -> Result<Option<Op>> {
        let signs: &[(&str, Op)] = match level {
            0 => &[("??", Op::Otherwise)],
            1 => &[("or", Op::Or)],
            2 => &[("and", Op::And)],
            3 => &[("=", Op::Equal), ("<>", Op::Unequal)],
            4 => &[
                ("<=", Op::LessOrEqual),
                (">=", Op::GreaterOrEqual),
                ("<", Op::Less),
                (">", Op::Greater),
            ],
            5 => &[("+", Op::Add), ("-", Op::Subtract), ("&", Op::Join)],
            _ => &[("*", Op::Multiply), ("/", Op::Divide)],
        };
        self.reader.space()?;
        // This is one sign, and not a smaller one before another.
        if level == 4 && self.reader.rest().starts_with("<>") {
            return Ok(None);
        }
        for (sign, op) in signs {
            let is_word = sign.starts_with(|c: char| c.is_ascii_alphabetic());
            let found = match is_word {
                true => self.reader.takes_word(sign)?,
                false => self.reader.takes(sign)?,
            };
            if found {
                return Ok(Some(*op));
            }
        }
        Ok(None)
    }

    fn level(&mut self, level: usize, depth: usize) -> Result<Expr> {
        let depth = depth.checked_sub(1).ok_or_else(bad)?;
        if level > 6 {
            return self.signed(depth + 1);
        }
        // Levels are no depth that a person makes.
        let mut left = self.level(level + 1, depth + 1)?;
        while let Some(op) = self.operator(level)? {
            let right = self.level(level + 1, depth + 1)?;
            left = self.node(Expr::Two(op, left.into(), right.into()))?;
        }
        Ok(left)
    }

    fn signed(&mut self, depth: usize) -> Result<Expr> {
        let depth = depth.checked_sub(1).ok_or_else(bad)?;
        if self.reader.takes_word("not")? {
            let own = self.signed(depth)?;
            return self.node(Expr::Not(own.into()));
        }
        if self.reader.takes("-")? {
            let own = self.signed(depth)?;
            return self.node(Expr::Negative(own.into()));
        }
        if self.reader.takes("+")? {
            return self.signed(depth);
        }
        let own = self.one(depth)?;
        if !self.reader.takes_word("is")? {
            return Ok(own);
        }
        let kind = match self.reader.name()? {
            "text" => Kind::Text,
            "number" => Kind::Number,
            "logical" => Kind::Logical,
            "null" => Kind::Null,
            _ => return Err(bad()),
        };
        self.node(Expr::Is(own.into(), kind))
    }

    fn one(&mut self, depth: usize) -> Result<Expr> {
        if self.reader.takes("(")? {
            let own = self.whole(depth)?;
            self.reader.needs(")")?;
            return Ok(own);
        }
        if self.reader.takes("[")? {
            return self.column();
        }
        if self.reader.rest().starts_with('"') {
            let text = self.reader.text()?;
            return self.node(Expr::Constant(Value::text(text)));
        }
        if let Some(number) = self.reader.number()? {
            return self.node(Expr::Constant(Value::Number(number)));
        }
        let name = self.reader.name()?;
        match name {
            "null" => return self.node(Expr::Constant(Value::Empty)),
            "true" => return self.node(Expr::Constant(Value::Bool(true))),
            "false" => return self.node(Expr::Constant(Value::Bool(false))),
            "_" => {
                return match self.reader.takes("[")? {
                    true => self.column(),
                    false => self.node(Expr::Itself),
                }
            }
            _ => {}
        }
        let mut all = FUNCTIONS.iter();
        let own = all.find(|(own, ..)| *own == name).ok_or_else(bad)?;
        self.reader.needs("(")?;
        let mut values = Vec::new();
        while !self.reader.takes(")")? {
            if !values.is_empty() {
                self.reader.needs(",")?;
            }
            values.push(self.whole(depth)?);
        }
        if values.len() < own.2 || values.len() > own.3 {
            return Err(bad());
        }
        self.node(Expr::Call(own.1, values))
    }

    fn column(&mut self) -> Result<Expr> {
        let name = self.reader.column()?;
        let at = match self.column {
            Some(find) => find(&name)?,
            None => 0,
        };
        self.node(Expr::Column(at))
    }
}

fn text(out: String) -> Found {
    match out.encode_utf16().count() > MAX_CELL_TEXT_CHARS {
        true => Err(CellError::Value),
        false => Ok(Value::text(out)),
    }
}

fn number(n: f64) -> Found {
    match n.is_finite() {
        true => Ok(Value::Number(n)),
        false => Err(CellError::Num),
    }
}

/// A text of a value. `None` for nothing.
fn text_of(v: Value) -> std::result::Result<Option<String>, CellError> {
    match v {
        Value::Empty => Ok(None),
        Value::Error(e) => Err(e),
        Value::Number(_) | Value::Bool(_) => Err(CellError::Value),
        other => Ok(Some(other.to_plain_string())),
    }
}

fn number_of(v: &Value) -> std::result::Result<f64, CellError> {
    match v {
        Value::Number(n) => Ok(*n),
        Value::Error(e) => Err(*e),
        _ => Err(CellError::Value),
    }
}

/// `None` is neither yes nor no.
fn truth(v: Value) -> std::result::Result<Option<bool>, CellError> {
    match v {
        Value::Bool(yes) => Ok(Some(yes)),
        Value::Empty => Ok(None),
        Value::Error(e) => Err(e),
        _ => Err(CellError::Value),
    }
}

fn is_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Empty, Value::Empty) => true,
        (Value::Number(a), Value::Number(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Empty | Value::Number(_) | Value::Bool(_), _)
        | (_, Value::Empty | Value::Number(_) | Value::Bool(_)) => false,
        _ => a.to_plain_string() == b.to_plain_string(),
    }
}

fn value(expr: &Expr, row: &[Value], own: &Value) -> Found {
    let known = |v: &Value| match v {
        Value::Error(e) => Err(*e),
        other => Ok(other.clone()),
    };
    match expr {
        Expr::Constant(v) => Ok(v.clone()),
        Expr::Itself => known(own),
        Expr::Column(at) => known(row.get(*at).unwrap_or(&Value::Empty)),
        Expr::Not(inner) => Ok(match truth(value(inner, row, own)?)? {
            Some(yes) => Value::Bool(!yes),
            None => Value::Empty,
        }),
        Expr::Negative(inner) => match value(inner, row, own)? {
            Value::Empty => Ok(Value::Empty),
            v => number(-number_of(&v)?),
        },
        Expr::Is(inner, kind) => {
            let v = value(inner, row, own)?;
            let is = match kind {
                Kind::Null => v.is_empty(),
                Kind::Number => matches!(v, Value::Number(_)),
                Kind::Logical => matches!(v, Value::Bool(_)),
                Kind::Text => !matches!(v, Value::Empty | Value::Number(_) | Value::Bool(_)),
            };
            Ok(Value::Bool(is))
        }
        Expr::If(test, yes, no) => {
            let test = truth(value(test, row, own)?)?.ok_or(CellError::Value)?;
            value(if test { yes } else { no }, row, own)
        }
        Expr::Two(op, a, b) => two(*op, (a, b), row, own),
        Expr::Call(function, all) => {
            let all: std::result::Result<Vec<Value>, CellError> =
                all.iter().map(|one| value(one, row, own)).collect();
            call(*function, all?)
        }
    }
}

fn two(op: Op, (a, b): (&Expr, &Expr), row: &[Value], own: &Value) -> Found {
    let left = value(a, row, own)?;
    match op {
        Op::Otherwise => {
            return match left {
                Value::Empty => value(b, row, own),
                left => Ok(left),
            }
        }
        Op::And | Op::Or => {
            let decides = op == Op::Or;
            let left = truth(left)?;
            if left == Some(decides) {
                return Ok(Value::Bool(decides));
            }
            let right = truth(value(b, row, own)?)?;
            return Ok(match (left, right) {
                (_, Some(right)) if right == decides => Value::Bool(decides),
                (Some(_), Some(right)) => Value::Bool(right),
                _ => Value::Empty,
            });
        }
        _ => {}
    }
    let right = value(b, row, own)?;
    match op {
        Op::Equal => return Ok(Value::Bool(is_equal(&left, &right))),
        Op::Unequal => return Ok(Value::Bool(!is_equal(&left, &right))),
        _ => {}
    }
    if left.is_empty() || right.is_empty() {
        return Ok(Value::Empty);
    }
    if op == Op::Join {
        let (left, right) = (text_of(left)?, text_of(right)?);
        return text(left.unwrap_or_default() + &right.unwrap_or_default());
    }
    if matches!(
        op,
        Op::Less | Op::LessOrEqual | Op::Greater | Op::GreaterOrEqual
    ) {
        let order = match (&left, &right) {
            (Value::Number(a), Value::Number(b)) => a.partial_cmp(b).ok_or(CellError::Num)?,
            (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
            _ => text_of(left)?.cmp(&text_of(right)?),
        };
        return Ok(Value::Bool(match op {
            Op::Less => order.is_lt(),
            Op::LessOrEqual => order.is_le(),
            Op::Greater => order.is_gt(),
            _ => order.is_ge(),
        }));
    }
    let (a, b) = (number_of(&left)?, number_of(&right)?);
    match op {
        Op::Add => number(a + b),
        Op::Subtract => number(a - b),
        Op::Multiply => number(a * b),
        _ if b == 0. => Err(CellError::Div0),
        _ => number(a / b),
    }
}

fn call(function: Function, mut all: Vec<Value>) -> Found {
    use Function as F;
    let rest = all.split_off(1);
    let first = all.pop().unwrap_or_default();
    let count = |at: usize| match rest.get(at) {
        Some(v) => number_of(v).map(|n| n.clamp(-1e6, 1e6) as i64),
        None => Ok(0),
    };
    if first.is_empty() {
        return Ok(Value::Empty);
    }
    match function {
        F::TextFrom => text(first.to_plain_string()),
        F::NumberFrom => match &first {
            Value::Number(n) => number(*n),
            Value::Bool(yes) => number(f64::from(u8::from(*yes))),
            other => {
                let n = other.to_plain_string().trim().parse::<f64>();
                number(n.map_err(|_| CellError::Value)?)
            }
        },
        F::LogicalFrom => match &first {
            Value::Bool(yes) => Ok(Value::Bool(*yes)),
            Value::Number(n) => Ok(Value::Bool(*n != 0.)),
            other => match other.to_plain_string().to_ascii_lowercase().as_str() {
                "true" => Ok(Value::Bool(true)),
                "false" => Ok(Value::Bool(false)),
                _ => Err(CellError::Value),
            },
        },
        F::Abs => number(number_of(&first)?.abs()),
        F::Mod => {
            let (a, b) = (number_of(&first)?, number_of(&rest[0])?);
            match b == 0. {
                true => Err(CellError::Div0),
                false => number(a - b * (a / b).trunc()),
            }
        }
        F::Round | F::RoundDown | F::RoundUp => {
            let n = number_of(&first)?;
            let scale = 10_f64.powi(count(0)?.clamp(-15, 15) as i32);
            let scaled = n * scale;
            number(match function {
                // Halves go to the even neighbour, as in Power Query.
                F::Round => scaled.round_ties_even() / scale,
                F::RoundDown => scaled.floor() / scale,
                _ => scaled.ceil() / scale,
            })
        }
        _ => {
            let own = text_of(first)?.unwrap_or_default();
            let other = |at: usize| -> std::result::Result<String, CellError> {
                let v = rest.get(at).cloned().unwrap_or_default();
                text_of(v)?.ok_or(CellError::Value)
            };
            let chars = |skip: i64, take: Option<i64>| -> Found {
                let (Ok(skip), Ok(take)) = (
                    usize::try_from(skip),
                    take.map_or(Ok(usize::MAX), usize::try_from),
                ) else {
                    return Err(CellError::Value);
                };
                text(own.chars().skip(skip).take(take).collect())
            };
            match function {
                F::Trim => text(own.trim().to_owned()),
                F::Clean => text(own.chars().filter(|c| !c.is_control()).collect()),
                F::Upper => text(own.to_uppercase()),
                F::Lower => text(own.to_lowercase()),
                F::Contains => Ok(Value::Bool(own.contains(&other(0)?))),
                F::StartsWith => Ok(Value::Bool(own.starts_with(&other(0)?))),
                F::EndsWith => Ok(Value::Bool(own.ends_with(&other(0)?))),
                F::Replace => {
                    let (old, new) = (other(0)?, other(1)?);
                    let found = own.matches(old.as_str()).count();
                    let is_fine = !old.is_empty()
                        && found.saturating_mul(new.len()) <= 4 * MAX_CELL_TEXT_CHARS;
                    match is_fine {
                        true => text(own.replace(old.as_str(), &new)),
                        false => Err(CellError::Value),
                    }
                }
                F::Length => number(own.chars().count() as f64),
                F::Start => chars(0, Some(count(0)?)),
                F::Middle => {
                    let take = rest.get(1).map(|_| count(1)).transpose()?;
                    chars(count(0)?, take)
                }
                // Only the end is left.
                _ => {
                    let take = count(0)?;
                    if take < 0 {
                        return Err(CellError::Value);
                    }
                    let all = own.chars().count() as i64;
                    chars((all - take).max(0), None)
                }
            }
        }
    }
}
