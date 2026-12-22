use crate::error::{JadawelError, Result};
use crate::model::CellError;

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Number(f64),
    String(String),
    Bool(bool),
    Error(CellError),
    Ident(String),
    SheetPrefix(String),
    ExternalRef(String),
    StructuredRef(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Ampersand,
    Percent,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    LParen,
    RParen,
    Comma,
    Colon,
    Eof,
}

/// Tokenizes an Excel-style formula (with or without a leading `=`).
pub fn tokenize(input: &str) -> Result<Vec<Token>> {
    tokenize_with_strings(input, |_| {})
}

/// Report string literal character spans in the original formula.
pub(crate) fn tokenize_with_strings(
    input: &str,
    mut record: impl FnMut(std::ops::Range<usize>),
) -> Result<Vec<Token>> {
    let s = input.trim().strip_prefix('=').unwrap_or(input.trim());
    if s.len() > 65_536 {
        return Err(JadawelError::FormulaParse(
            "formula length exceeds 64 KiB limit".into(),
        ));
    }

    let offset =
        input.len() - input.trim_start().len() + usize::from(input.trim_start().starts_with('='));
    let offset = input[..offset].chars().count();
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len();
    let mut i = 0usize;
    let mut tokens = Vec::new();

    while i < len {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }

        // String literal `"..."` with `""` escapes.
        if ch == '"' {
            let start = i;
            i += 1;
            let mut val = String::new();
            let mut closed = false;
            while i < len {
                if chars[i] == '"' {
                    if i + 1 < len && chars[i + 1] == '"' {
                        val.push('"');
                        i += 2;
                    } else {
                        i += 1;
                        closed = true;
                        break;
                    }
                } else {
                    val.push(chars[i]);
                    i += 1;
                }
            }
            if !closed {
                return Err(JadawelError::FormulaParse(
                    "unterminated string literal".into(),
                ));
            }
            record(start + offset..i + offset);
            tokens.push(Token::String(val));
            continue;
        }

        // Quoted sheet name `'My Sheet'!` or external workbook `'[Book.xlsx]Sheet1'!`
        if ch == '\'' {
            i += 1;
            let mut name = String::new();
            let mut closed = false;
            while i < len {
                if chars[i] == '\'' {
                    if i + 1 < len && chars[i + 1] == '\'' {
                        name.push('\'');
                        i += 2;
                    } else {
                        i += 1;
                        closed = true;
                        break;
                    }
                } else {
                    name.push(chars[i]);
                    i += 1;
                }
            }
            if !closed {
                return Err(JadawelError::FormulaParse(
                    "unterminated quoted sheet name".into(),
                ));
            }
            if i < len && chars[i] == '!' {
                i += 1;
                if name.contains('[') && name.contains(']') {
                    tokens.push(Token::ExternalRef(name));
                } else {
                    tokens.push(Token::SheetPrefix(name));
                }
                continue;
            }
            return Err(JadawelError::FormulaParse(
                "expected '!' after quoted sheet name".into(),
            ));
        }

        // Unquoted external workbook reference `[1]Sheet1!A1` OR structured table
        // reference `[Amount]`, `[@Price]`, `[[#Data],[Col1]:[Col2]]`.
        if ch == '[' {
            let start = i;
            i += 1;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if chars[i] == '\'' && i + 1 < len {
                    // Excel structured-ref escape (`'[`, `']`, `'#`, `'@`, `''`).
                    i += 2;
                    continue;
                }
                if chars[i] == '[' {
                    depth += 1;
                } else if chars[i] == ']' {
                    depth -= 1;
                }
                i += 1;
            }
            // Check whether a sheet qualifier `Sheet1!` follows the closing bracket.
            let after_bracket = i;
            let mut k = after_bracket;
            let mut saw_bang = false;
            while k < len
                && !matches!(
                    chars[k],
                    '+' | '-' | '*' | '/' | '^' | '&' | '=' | '<' | '>' | ',' | ';' | ')' | ' '
                )
            {
                if chars[k] == '!' {
                    saw_bang = true;
                }
                k += 1;
            }
            if saw_bang {
                i = k;
                let raw: String = chars[start..i].iter().collect();
                tokens.push(Token::ExternalRef(raw));
            } else {
                let raw: String = chars[start..after_bracket].iter().collect();
                tokens.push(Token::StructuredRef(raw));
            }
            continue;
        }

        // Error literal (`#DIV/0!`, `#N/A`, `#NAME?`, `#REF!`, `#VALUE!`, `#NUM!`, `#NULL!`)
        if ch == '#' {
            let start = i;
            i += 1;
            while i < len
                && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '/' | '!' | '?' | '_'))
            {
                let c = chars[i];
                i += 1;
                if c == '!' || c == '?' {
                    break;
                }
            }
            let raw: String = chars[start..i].iter().collect();
            let err = CellError::from_code(&raw).unwrap_or(CellError::Value);
            tokens.push(Token::Error(err));
            continue;
        }

        // Number literal
        if ch.is_ascii_digit() || (ch == '.' && i + 1 < len && chars[i + 1].is_ascii_digit()) {
            let start = i;
            while i < len && chars[i].is_ascii_digit() {
                i += 1;
            }
            if i < len && chars[i] == '.' {
                i += 1;
                while i < len && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if i < len && (chars[i] == 'e' || chars[i] == 'E') {
                let save = i;
                i += 1;
                if i < len && (chars[i] == '+' || chars[i] == '-') {
                    i += 1;
                }
                if i < len && chars[i].is_ascii_digit() {
                    while i < len && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                } else {
                    i = save;
                }
            }
            let raw: String = chars[start..i].iter().collect();
            let num = raw
                .parse::<f64>()
                .map_err(|_| JadawelError::FormulaParse(format!("invalid number '{raw}'")))?;
            tokens.push(Token::Number(num));
            continue;
        }

        // Two-char comparison operators
        if ch == '<' && i + 1 < len {
            if chars[i + 1] == '=' {
                tokens.push(Token::Lte);
                i += 2;
                continue;
            }
            if chars[i + 1] == '>' {
                tokens.push(Token::Neq);
                i += 2;
                continue;
            }
        }
        if ch == '>' && i + 1 < len && chars[i + 1] == '=' {
            tokens.push(Token::Gte);
            i += 2;
            continue;
        }

        // Single-char operators & punctuation
        let single = match ch {
            '+' => Some(Token::Plus),
            '-' => Some(Token::Minus),
            '*' => Some(Token::Star),
            '/' => Some(Token::Slash),
            '^' => Some(Token::Caret),
            '&' => Some(Token::Ampersand),
            '%' => Some(Token::Percent),
            '=' => Some(Token::Eq),
            '<' => Some(Token::Lt),
            '>' => Some(Token::Gt),
            '(' => Some(Token::LParen),
            ')' => Some(Token::RParen),
            ',' | ';' => Some(Token::Comma),
            ':' => Some(Token::Colon),
            _ => None,
        };
        if let Some(tok) = single {
            tokens.push(tok);
            i += 1;
            continue;
        }

        // Identifier, cell ref, function name, or unquoted sheet prefix (`Sheet2!`).
        if ch.is_alphabetic() || ch == '_' || ch == '$' {
            let start = i;
            while i < len && (chars[i].is_alphanumeric() || matches!(chars[i], '_' | '.' | '$')) {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            if i < len && chars[i] == '!' {
                i += 1;
                tokens.push(Token::SheetPrefix(ident));
                continue;
            }
            if ident.eq_ignore_ascii_case("TRUE") {
                tokens.push(Token::Bool(true));
            } else if ident.eq_ignore_ascii_case("FALSE") {
                tokens.push(Token::Bool(false));
            } else {
                tokens.push(Token::Ident(ident));
            }
            continue;
        }

        return Err(JadawelError::FormulaParse(format!(
            "unexpected character '{ch}' in formula"
        )));
    }

    tokens.push(Token::Eof);
    Ok(tokens)
}
