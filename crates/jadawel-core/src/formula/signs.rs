// SPDX-License-Identifier: MPL-2.0
//! Formulas with the signs of a region. Where `1,5` is one and a half, `;` stands between
//! the arguments and `\` between the columns of `{1\2;3\4}`. The file has the standard
//! signs everywhere.
use std::borrow::Cow;

/// A piece of a formula.
#[derive(Clone, Copy, PartialEq)]
enum Piece {
    /// Text, a name or a sheet, which stay as they are.
    Kept,
    Number,
    /// A sign, and whether it is within braces.
    Sign(bool),
}

/// Cut a formula in pieces. `decimal` stands before the parts of one.
fn pieces(chars: &[char], decimal: char, mut each: impl FnMut(Piece, &[char])) {
    let is_digit = |at: usize| chars.get(at).is_some_and(char::is_ascii_digit);
    let digits = |mut at: usize| {
        while is_digit(at) {
            at += 1;
        }
        at
    };
    let mut in_braces = false;
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        let (piece, end) = match c {
            '"' | '\'' => (Piece::Kept, after_quote(chars, at)),
            // Another workbook, or a part of a table: `[[#Data],[Price]]`.
            '[' => {
                bracket(chars, at, &mut each);
                at = after_bracket(chars, at);
                continue;
            }
            _ if c.is_alphabetic() || matches!(c, '_' | '$') => {
                let rest = chars[at..].iter();
                let is_name = |c: &&char| c.is_alphanumeric() || matches!(**c, '_' | '.' | '$');
                (Piece::Kept, at + rest.take_while(is_name).count())
            }
            _ if is_digit(at) || (c == decimal && is_digit(at + 1)) => {
                let mut end = digits(at);
                if chars.get(end) == Some(&decimal) && (is_digit(end + 1) || decimal == '.') {
                    end = digits(end + 1);
                }
                if matches!(chars.get(end), Some('e' | 'E')) {
                    let sign = usize::from(matches!(chars.get(end + 1), Some('+' | '-')));
                    if is_digit(end + 1 + sign) {
                        end = digits(end + 1 + sign);
                    }
                }
                (Piece::Number, end)
            }
            _ => {
                in_braces = c == '{' || (in_braces && c != '}');
                (Piece::Sign(in_braces), at + 1)
            }
        };
        each(piece, &chars[at..end]);
        at = end;
    }
}

/// After a text or the name of a sheet. Two quotes are one of them.
fn after_quote(chars: &[char], start: usize) -> usize {
    let mut at = start + 1;
    while let Some(c) = chars.get(at) {
        at += 1;
        if *c == chars[start] {
            if chars.get(at) != Some(c) {
                return at;
            }
            at += 1;
        }
    }
    chars.len()
}

fn after_bracket(chars: &[char], start: usize) -> usize {
    let (mut depth, mut at) = (0_usize, start);
    while let Some(c) = chars.get(at) {
        at += 1;
        match c {
            // The next character has no meaning.
            '\'' => at += 1,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return at;
                }
            }
            _ => {}
        }
    }
    chars.len()
}

/// Only what stands between `[Price]` and `[Tax]` is a sign.
fn bracket(chars: &[char], start: usize, each: &mut impl FnMut(Piece, &[char])) {
    let end = after_bracket(chars, start);
    let mut at = start + 1;
    each(Piece::Kept, &chars[start..at]);
    while at < end {
        let next = match chars[at] {
            '[' => after_bracket(chars, at).min(end),
            '\'' => (at + 2).min(end),
            _ => at + 1,
        };
        let is_between = matches!(chars[at], ',' | ';') && chars[at - 1] == ']';
        let piece = if is_between {
            Piece::Sign(false)
        } else {
            Piece::Kept
        };
        each(piece, &chars[at..next]);
        at = next;
    }
}

/// A standard formula as people write it where a comma stands before the parts of one.
pub(crate) fn with_comma(formula: &str) -> Cow<'_, str> {
    if !formula.contains(['.', ',']) {
        return formula.into();
    }
    let chars: Vec<char> = formula.chars().collect();
    let mut out = String::with_capacity(formula.len());
    pieces(&chars, '.', |piece, text| match (piece, text) {
        (Piece::Number, text) => {
            out.extend(text.iter().map(|&c| if c == '.' { ',' } else { c }));
        }
        (Piece::Sign(in_braces), [',']) => out.push(if in_braces { '\\' } else { ';' }),
        (_, text) => out.extend(text),
    });
    out.into()
}

/// The way back. `None` for `1.5`, which is not a number there. A comma that is not in a
/// number stands between arguments, as people know it from other places.
pub(crate) fn from_comma(formula: &str) -> Option<Cow<'_, str>> {
    if !formula.contains(['.', ',', ';', '\\']) {
        return Some(formula.into());
    }
    let chars: Vec<char> = formula.chars().collect();
    let mut out = String::with_capacity(formula.len());
    let (mut is_known, mut follows_number) = (true, false);
    pieces(&chars, ',', |piece, text| {
        match (piece, text) {
            (Piece::Number, text) => {
                // `1,5,2` could be two numbers or three.
                is_known &= !(follows_number && text[0] == ',');
                out.extend(text.iter().map(|&c| if c == ',' { '.' } else { c }));
            }
            (Piece::Sign(false), [';']) | (Piece::Sign(true), ['\\']) => out.push(','),
            (Piece::Sign(_), ['.']) => is_known = false,
            (_, text) => out.extend(text),
        }
        follows_number = piece == Piece::Number;
    });
    is_known.then(|| out.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_change_only_their_signs() {
        for (file, typed) in [
            ("SUM(A1,B1)", "SUM(A1;B1)"),
            ("ROUND(1.25,1)*.5", "ROUND(1,25;1)*,5"),
            ("IF(A1>1.5E-3,\"1.5, a\",B2)", "IF(A1>1,5E-3;\"1.5, a\";B2)"),
            ("STDEV.S(A1:A9)+my.name", "STDEV.S(A1:A9)+my.name"),
            ("'a, b.c'!A1+Sheet1!B2", "'a, b.c'!A1+Sheet1!B2"),
            ("'it''s 1.5'!A1", "'it''s 1.5'!A1"),
            ("SUM({1.5,2;3,4})", "SUM({1,5\\2;3\\4})"),
            ("SUM({\"a,b\",2},3)", "SUM({\"a,b\"\\2};3)"),
            (
                "SUM(T[[#Data],[a.b,c]],T[x])",
                "SUM(T[[#Data];[a.b,c]];T[x])",
            ),
            ("SUM([1]Sheet!A1,2)", "SUM([1]Sheet!A1;2)"),
            ("SUM(1:3,$A$1:$B$2)", "SUM(1:3;$A$1:$B$2)"),
            ("مبيعات+1.5", "مبيعات+1,5"),
            ("A1#+1", "A1#+1"),
            ("\"open 1.5", "\"open 1.5"),
        ] {
            assert_eq!(with_comma(file), typed);
            assert_eq!(from_comma(typed).as_deref(), Some(file), "{typed}");
        }
    }

    #[test]
    fn a_number_is_not_guessed() {
        for typed in ["1.5+1", "ROUND(1.234;2)", "SUM(1,5,2)", "1.000,5"] {
            assert_eq!(from_comma(typed), None, "{typed}");
        }
        // A comma after something else cannot be in a number.
        assert_eq!(from_comma("SUM(A1,B1)").unwrap(), "SUM(A1,B1)");
        assert_eq!(from_comma("IF(A1, 2, 3)").unwrap(), "IF(A1, 2, 3)");
    }

    #[test]
    fn broken_formulas_do_no_harm() {
        for typed in [
            "[", "[[", "['", "'", "\"", "{", "1e", "1E+", ",", "[a]]", "T[a],",
        ] {
            with_comma(typed);
            from_comma(typed);
        }
    }
}
