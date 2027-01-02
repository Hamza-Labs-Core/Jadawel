use crate::error::{JadawelError, Result};
use crate::formula::ast::{BinaryOp, Expr, Grid, UnaryOp};
use crate::formula::lexer::{tokenize, Token};
use crate::model::{col_name_to_index, parse_cell_ref, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};

/// Parses a formula string into an [`Expr`] AST with bounded recursion depth.
pub fn parse_formula(input: &str, max_depth: usize) -> Result<Expr> {
    let tokens = tokenize(input)?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
        max_depth,
        percent_depth: 0,
        given: Vec::new(),
    };
    let expr = parser.parse_comparison()?;
    if !matches!(parser.peek(), Token::Eof) {
        return Err(JadawelError::FormulaParse(format!(
            "unexpected trailing token {:?}",
            parser.peek()
        )));
    }
    Ok(expr)
}

/// One side of a reference to whole columns or rows, as in `$B:D` or `4:4`.
#[derive(Clone, Copy)]
enum AxisEnd {
    Row(u32),
    Col(u32),
}

fn axis_end(token: &Token) -> Option<AxisEnd> {
    let row = |row: u32| {
        (1..=MAX_EXCEL_ROWS)
            .contains(&row)
            .then(|| AxisEnd::Row(row - 1))
    };
    match token {
        Token::Number(n) if n.fract() == 0. && (1. ..=f64::from(MAX_EXCEL_ROWS)).contains(n) => {
            row(*n as u32)
        }
        Token::Ident(text) => {
            let name = text.strip_prefix('$').unwrap_or(text);
            if name.bytes().all(|b| b.is_ascii_digit()) {
                return row(name.parse().ok()?);
            }
            if name.len() > 3 || !name.bytes().all(|b| b.is_ascii_alphabetic()) {
                return None;
            }
            col_name_to_index(name)
                .filter(|&col| col < MAX_EXCEL_COLS)
                .map(AxisEnd::Col)
        }
        _ => None,
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    max_depth: usize,
    percent_depth: usize,
    /// The names that `LET` and `LAMBDA` around this part give, in small letters.
    given: Vec<String>,
}

/// A name of `LET` or `LAMBDA` without what a file puts before it.
fn plain_given(name: &str) -> &str {
    let plain = name.get(.."_xlpm.".len()).filter(|start| {
        start.eq_ignore_ascii_case("_xlpm.") || start.eq_ignore_ascii_case("_xlop.")
    });
    plain.map_or(name, |start| &name[start.len()..])
}

/// The name that an argument of `LET` or `LAMBDA` gives.
fn given_by(arg: &Expr) -> Option<String> {
    let name = match arg {
        Expr::Name(name) => plain_given(name),
        // A parameter that may be left out.
        Expr::StructuredRef(raw) => raw.strip_prefix('[')?.strip_suffix(']')?,
        _ => return None,
    };
    Some(name.to_lowercase())
}

// Keep one node per precedence level, including for mixed + / - chains.
fn binary(left: Expr, rest: Vec<(BinaryOp, Expr)>) -> Expr {
    if rest.is_empty() {
        left
    } else {
        Expr::Binary {
            left: Box::new(left),
            rest,
        }
    }
}

impl Parser {
    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&Token::Eof)
    }

    fn advance(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(JadawelError::SecurityLimit(format!(
                "formula AST depth exceeds limit {}",
                self.max_depth
            )));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// The rest of a reference to whole columns or rows that starts with `first`.
    /// They are a range from edge to edge.
    fn whole_axis(&mut self, first: &Token, sheet: &Option<String>) -> Option<Expr> {
        if !matches!(self.peek(), Token::Colon) {
            return None;
        }
        let ends = (axis_end(first)?, axis_end(self.tokens.get(self.pos + 1)?)?);
        let (rows, cols) = match ends {
            (AxisEnd::Row(a), AxisEnd::Row(b)) => ((a.min(b), a.max(b)), (0, MAX_EXCEL_COLS - 1)),
            (AxisEnd::Col(a), AxisEnd::Col(b)) => ((0, MAX_EXCEL_ROWS - 1), (a.min(b), a.max(b))),
            _ => return None,
        };
        self.pos += 2;
        Some(Expr::RangeRef {
            sheet: sheet.clone(),
            start_row: rows.0,
            start_col: cols.0,
            end_row: rows.1,
            end_col: cols.1,
        })
    }

    /// A reference to a table, up to a second one if a colon follows: `Sales[Units]:Sales[Cost]`.
    fn table_ref(&mut self, mut first: String) -> Expr {
        let after = |by: usize| self.tokens.get(self.pos + by);
        let (name, spec, count) = match (after(0), after(1), after(2)) {
            (Some(Token::Colon), Some(Token::StructuredRef(spec)), _) => ("", spec, 2),
            (Some(Token::Colon), Some(Token::Ident(name)), Some(Token::StructuredRef(spec))) => {
                (name.as_str(), spec, 3)
            }
            _ => return Expr::StructuredRef(first),
        };
        first.push_str(&format!(":{name}{spec}"));
        self.pos += count;
        Expr::StructuredRef(first)
    }

    /// `A1`, or all that the formula in it gives if a `#` follows.
    fn one_or_all(&mut self, cell: Expr) -> Expr {
        if matches!(self.peek(), Token::Hash) {
            self.pos += 1;
            return Expr::Spilled(Box::new(cell));
        }
        cell
    }

    fn parse_comparison(&mut self) -> Result<Expr> {
        let left = self.parse_concat()?;
        let mut rest = Vec::new();
        loop {
            let op = match self.peek() {
                Token::Eq => BinaryOp::Eq,
                Token::Neq => BinaryOp::Neq,
                Token::Lt => BinaryOp::Lt,
                Token::Lte => BinaryOp::Lte,
                Token::Gt => BinaryOp::Gt,
                Token::Gte => BinaryOp::Gte,
                _ => break,
            };
            self.advance();
            let right = self.parse_concat()?;
            rest.push((op, right));
        }
        Ok(binary(left, rest))
    }

    fn parse_concat(&mut self) -> Result<Expr> {
        let left = self.parse_add_sub()?;
        let mut rest = Vec::new();
        while matches!(self.peek(), Token::Ampersand) {
            self.advance();
            let right = self.parse_add_sub()?;
            rest.push((BinaryOp::Concat, right));
        }
        Ok(binary(left, rest))
    }

    fn parse_add_sub(&mut self) -> Result<Expr> {
        let left = self.parse_mul_div()?;
        let mut rest = Vec::new();
        loop {
            let op = match self.peek() {
                Token::Plus => BinaryOp::Add,
                Token::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.advance();
            let right = self.parse_mul_div()?;
            rest.push((op, right));
        }
        Ok(binary(left, rest))
    }

    fn parse_mul_div(&mut self) -> Result<Expr> {
        let left = self.parse_power()?;
        let mut rest = Vec::new();
        loop {
            let op = match self.peek() {
                Token::Star => BinaryOp::Mul,
                Token::Slash => BinaryOp::Div,
                _ => break,
            };
            self.advance();
            let right = self.parse_power()?;
            rest.push((op, right));
        }
        Ok(binary(left, rest))
    }

    fn parse_power(&mut self) -> Result<Expr> {
        let left = self.parse_unary()?;
        let mut rest = Vec::new();
        while matches!(self.peek(), Token::Caret) {
            self.advance();
            let right = self.parse_unary()?;
            rest.push((BinaryOp::Pow, right));
        }
        Ok(binary(left, rest))
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        self.enter()?;
        let res = match self.peek() {
            Token::Minus => {
                self.advance();
                let inner = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(inner),
                })
            }
            Token::Plus => {
                self.advance();
                let inner = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnaryOp::Pos,
                    expr: Box::new(inner),
                })
            }
            _ => self.parse_postfix(),
        };
        self.leave();
        res
    }

    fn parse_postfix(&mut self) -> Result<Expr> {
        // Sibling operands share no nesting. Keep only the deepest suffix path.
        let sibling_depth = std::mem::take(&mut self.percent_depth);
        let mut expr = self.parse_primary()?;
        if matches!(&expr,Expr::Call{name,..} if name=="LAMBDA")
            && matches!(self.peek(), Token::LParen)
        {
            self.enter()?;
            let mut args = self.arguments("LAMBDA(...)")?;
            self.leave();
            args.insert(0, expr);
            expr = Expr::Call {
                name: "@APPLY".into(),
                args,
            };
        }
        while matches!(self.peek(), Token::Percent) {
            self.advance();
            self.percent_depth += 1;
            if self.percent_depth > self.max_depth {
                return Err(JadawelError::SecurityLimit(
                    "too many postfix operators".into(),
                ));
            }
            expr = Expr::Unary {
                op: UnaryOp::Percent,
                expr: Box::new(expr),
            };
        }
        self.percent_depth = self.percent_depth.max(sibling_depth);
        Ok(expr)
    }

    /// Whether a call is one of a value that `LET` or `LAMBDA` gives this name. A function of
    /// Excel is called by its name all the same.
    fn calls_given(&self, ident: &str) -> bool {
        if self.given.is_empty() || !matches!(self.peek(), Token::LParen) {
            return false;
        }
        let name = plain_given(ident);
        self.given.contains(&name.to_lowercase())
            && !super::excel_names::is_prefixed(name)
            && super::functions::function(name).is_none()
    }

    fn arguments(&mut self, ident: &str) -> Result<Vec<Expr>> {
        self.advance(); // consume '('
        let function = super::excel_names::plain_function(ident);
        let is_let = function.eq_ignore_ascii_case("LET");
        let is_lambda = function.eq_ignore_ascii_case("LAMBDA");
        let outside = self.given.len();
        let mut next = None;
        let mut args = Vec::new();
        if !matches!(self.peek(), Token::RParen) {
            loop {
                args.push(if matches!(self.peek(), Token::Comma | Token::RParen) {
                    Expr::Missing
                } else {
                    self.parse_comparison()?
                });
                // The last argument is the result. A value of `LET` does not know its own name.
                let is_last = !matches!(self.peek(), Token::Comma);
                let given = args.last().filter(|_| !is_last).and_then(given_by);
                if is_lambda {
                    self.given.extend(given);
                } else if is_let && args.len() % 2 == 1 {
                    next = given;
                } else if is_let {
                    self.given.extend(next.take());
                }
                if matches!(self.peek(), Token::Comma) {
                    self.advance();
                } else {
                    break;
                }
            }
        }
        if !matches!(self.advance(), Token::RParen) {
            return Err(JadawelError::FormulaParse(format!(
                "expected ')' after arguments to {ident}"
            )));
        }
        self.given.truncate(outside);
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        self.enter()?;
        let res = match self.advance() {
            Token::Number(n) => Ok(self
                .whole_axis(&Token::Number(n), &None)
                .unwrap_or(Expr::Number(n))),
            Token::String(s) => Ok(Expr::Text(s)),
            Token::Bool(b) => {
                // `TRUE()` is the same value, and takes no arguments.
                if matches!(self.peek(), Token::LParen) {
                    self.advance();
                    if !matches!(self.advance(), Token::RParen) {
                        return Err(JadawelError::FormulaParse(
                            "expected ')' after TRUE( or FALSE(".into(),
                        ));
                    }
                }
                Ok(Expr::Bool(b))
            }
            Token::Error(e) => Ok(Expr::Error(e)),
            Token::Array(cols, cells) => Ok(Expr::Array(std::sync::Arc::new(Grid::new(
                cells.len() / cols,
                cols,
                cells,
            )))),
            Token::ExternalRef(mut raw) => {
                // The quoted form leaves the address in the following tokens.
                if let Token::Ident(address) = self.peek() {
                    raw.push('!');
                    raw.push_str(address);
                }
                if matches!(self.peek(), Token::Ident(_) | Token::Number(_)) {
                    self.advance();
                    if matches!(self.peek(), Token::Colon) {
                        self.advance();
                        if let Token::Ident(end) = self.peek() {
                            raw.push(':');
                            raw.push_str(end);
                        }
                        if matches!(self.peek(), Token::Ident(_) | Token::Number(_)) {
                            self.advance();
                        }
                    }
                }
                Ok(Expr::ExternalInert(raw))
            }
            Token::StructuredRef(raw) => Ok(self.table_ref(raw)),
            Token::LParen => {
                let inner = self.parse_comparison()?;
                if !matches!(self.advance(), Token::RParen) {
                    return Err(JadawelError::FormulaParse("expected closing ')'".into()));
                }
                Ok(inner)
            }
            Token::SheetPrefix(sheet_name) => self.parse_ref_with_sheet(Some(sheet_name)),
            Token::Ident(ident) if self.calls_given(&ident) => {
                let mut args = self.arguments(&ident)?;
                args.insert(0, Expr::Name(ident));
                Ok(Expr::Call {
                    name: "@APPLY".into(),
                    args,
                })
            }
            Token::Ident(ident) => {
                if matches!(self.peek(), Token::LParen) {
                    let mut args = self.arguments(&ident)?;
                    let clean_name =
                        super::excel_names::plain_function(&ident).to_ascii_uppercase();
                    if clean_name == "LAMBDA" {
                        let count = args.len().saturating_sub(1);
                        for parameter in &mut args[..count] {
                            if let Expr::StructuredRef(raw) = parameter {
                                if let Some(inner) =
                                    raw.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
                                {
                                    *parameter = Expr::Name(format!("_xlop.{inner}"));
                                }
                            }
                        }
                    }
                    // What a file has for `A1#`.
                    if clean_name == "ANCHORARRAY" && matches!(args[..], [Expr::CellRef { .. }]) {
                        Ok(Expr::Spilled(Box::new(args.remove(0))))
                    } else {
                        Ok(Expr::Call {
                            name: clean_name,
                            args,
                        })
                    }
                } else if matches!(self.peek(), Token::StructuredRef(_)) {
                    let Token::StructuredRef(spec) = self.advance() else {
                        unreachable!();
                    };
                    Ok(self.table_ref(format!("{ident}{spec}")))
                } else if let Some((r1, c1)) = parse_cell_ref(&ident) {
                    if matches!(self.peek(), Token::Colon) {
                        self.advance();
                        match self.advance() {
                            Token::Ident(end_ident) => {
                                let (r2, c2) = parse_cell_ref(&end_ident).ok_or_else(|| {
                                    JadawelError::FormulaParse(format!(
                                        "invalid range end '{end_ident}'"
                                    ))
                                })?;
                                Ok(Expr::RangeRef {
                                    sheet: None,
                                    start_row: r1.min(r2),
                                    start_col: c1.min(c2),
                                    end_row: r1.max(r2),
                                    end_col: c1.max(c2),
                                })
                            }
                            other => Err(JadawelError::FormulaParse(format!(
                                "expected cell ref after ':', got {other:?}"
                            ))),
                        }
                    } else {
                        Ok(self.one_or_all(Expr::CellRef {
                            sheet: None,
                            row: r1,
                            col: c1,
                        }))
                    }
                } else {
                    let ident = Token::Ident(ident);
                    if let Some(range) = self.whole_axis(&ident, &None) {
                        Ok(range)
                    } else {
                        let Token::Ident(ident) = ident else {
                            unreachable!();
                        };
                        Ok(Expr::Name(ident))
                    }
                }
            }
            other => Err(JadawelError::FormulaParse(format!(
                "unexpected token {other:?}"
            ))),
        };
        self.leave();
        res
    }

    fn parse_ref_with_sheet(&mut self, sheet: Option<String>) -> Result<Expr> {
        let first = self.advance();
        if let Some(range) = self.whole_axis(&first, &sheet) {
            return Ok(range);
        }
        let Token::Ident(first) = first else {
            return Err(JadawelError::FormulaParse(
                "expected cell reference after '!'".into(),
            ));
        };
        let Some((r1, c1)) = parse_cell_ref(&first) else {
            if let Some(on) = sheet.filter(|_| crate::table::validate_table_name(&first).is_ok()) {
                return Ok(Expr::Name(format!("{on}!{first}")));
            }
            return Err(JadawelError::FormulaParse(format!(
                "invalid cell reference '{first}'"
            )));
        };
        if matches!(self.peek(), Token::Colon) {
            self.advance();
            let Token::Ident(second) = self.advance() else {
                return Err(JadawelError::FormulaParse(
                    "expected range end reference after ':'".into(),
                ));
            };
            let (r2, c2) = parse_cell_ref(&second).ok_or_else(|| {
                JadawelError::FormulaParse(format!("invalid range end '{second}'"))
            })?;
            Ok(Expr::RangeRef {
                sheet,
                start_row: r1.min(r2),
                start_col: c1.min(c2),
                end_row: r1.max(r2),
                end_col: c1.max(c2),
            })
        } else {
            Ok(self.one_or_all(Expr::CellRef {
                sheet,
                row: r1,
                col: c1,
            }))
        }
    }
}
