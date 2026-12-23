use crate::error::{JadawelError, Result};
use crate::formula::ast::{BinaryOp, Expr, UnaryOp};
use crate::formula::lexer::{tokenize, Token};
use crate::model::parse_cell_ref;

/// Parses a formula string into an [`Expr`] AST with bounded recursion depth.
pub fn parse_formula(input: &str, max_depth: usize) -> Result<Expr> {
    let tokens = tokenize(input)?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
        max_depth,
        joined: 0,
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

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    max_depth: usize,
    /// How many operators have been read. `1+1+1` is as deep as it is long.
    joined: usize,
}

/// The most operators in one formula. Everything that walks through a formula goes as
/// deep as this, which has to fit on the stack.
const MAX_OPERATORS: usize = 1_000;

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

    fn join(&mut self) -> Result<()> {
        self.joined += 1;
        if self.joined > MAX_OPERATORS {
            return Err(JadawelError::SecurityLimit(format!(
                "formula has more than {MAX_OPERATORS} operators"
            )));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_comparison(&mut self) -> Result<Expr> {
        let mut left = self.parse_concat()?;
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
            self.join()?;
            let right = self.parse_concat()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_concat(&mut self) -> Result<Expr> {
        let mut left = self.parse_add_sub()?;
        while matches!(self.peek(), Token::Ampersand) {
            self.advance();
            self.join()?;
            let right = self.parse_add_sub()?;
            left = Expr::Binary {
                op: BinaryOp::Concat,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_add_sub(&mut self) -> Result<Expr> {
        let mut left = self.parse_mul_div()?;
        loop {
            let op = match self.peek() {
                Token::Plus => BinaryOp::Add,
                Token::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.advance();
            self.join()?;
            let right = self.parse_mul_div()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_mul_div(&mut self) -> Result<Expr> {
        let mut left = self.parse_power()?;
        loop {
            let op = match self.peek() {
                Token::Star => BinaryOp::Mul,
                Token::Slash => BinaryOp::Div,
                _ => break,
            };
            self.advance();
            self.join()?;
            let right = self.parse_power()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_power(&mut self) -> Result<Expr> {
        let mut left = self.parse_unary()?;
        while matches!(self.peek(), Token::Caret) {
            self.advance();
            self.join()?;
            let right = self.parse_unary()?;
            left = Expr::Binary {
                op: BinaryOp::Pow,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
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
        let mut expr = self.parse_primary()?;
        while matches!(self.peek(), Token::Percent) {
            self.advance();
            self.join()?;
            expr = Expr::Unary {
                op: UnaryOp::Percent,
                expr: Box::new(expr),
            };
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        self.enter()?;
        let res = match self.advance() {
            Token::Number(n) => Ok(Expr::Number(n)),
            Token::String(s) => Ok(Expr::Text(s)),
            Token::Bool(b) => Ok(Expr::Bool(b)),
            Token::Error(e) => Ok(Expr::Error(e)),
            Token::ExternalRef(raw) => {
                // Consume optional trailing cell/range reference after external prefix.
                if matches!(self.peek(), Token::Ident(_)) {
                    self.advance();
                    if matches!(self.peek(), Token::Colon) {
                        self.advance();
                        if matches!(self.peek(), Token::Ident(_)) {
                            self.advance();
                        }
                    }
                }
                Ok(Expr::ExternalInert(raw))
            }
            Token::StructuredRef(raw) => Ok(Expr::StructuredRef(raw)),
            Token::LParen => {
                let inner = self.parse_comparison()?;
                if !matches!(self.advance(), Token::RParen) {
                    return Err(JadawelError::FormulaParse("expected closing ')'".into()));
                }
                Ok(inner)
            }
            Token::SheetPrefix(sheet_name) => self.parse_ref_with_sheet(Some(sheet_name)),
            Token::Ident(ident) => {
                if matches!(self.peek(), Token::LParen) {
                    self.advance(); // consume '('
                    let mut args = Vec::new();
                    if !matches!(self.peek(), Token::RParen) {
                        loop {
                            args.push(self.parse_comparison()?);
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
                    let clean_name =
                        super::excel_names::plain_function(&ident).to_ascii_uppercase();
                    Ok(Expr::Call {
                        name: clean_name,
                        args,
                    })
                } else if matches!(self.peek(), Token::StructuredRef(_)) {
                    let Token::StructuredRef(spec) = self.advance() else {
                        unreachable!();
                    };
                    Ok(Expr::StructuredRef(format!("{ident}{spec}")))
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
                        Ok(Expr::CellRef {
                            sheet: None,
                            row: r1,
                            col: c1,
                        })
                    }
                } else {
                    Ok(Expr::Name(ident))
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
        let Token::Ident(first) = self.advance() else {
            return Err(JadawelError::FormulaParse(
                "expected cell reference after '!'".into(),
            ));
        };
        let (r1, c1) = parse_cell_ref(&first).ok_or_else(|| {
            JadawelError::FormulaParse(format!("invalid cell reference '{first}'"))
        })?;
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
            Ok(Expr::CellRef {
                sheet,
                row: r1,
                col: c1,
            })
        }
    }
}
