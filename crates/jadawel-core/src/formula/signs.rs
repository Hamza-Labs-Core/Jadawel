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
    /// Between two parts of a table, as in `T[[#Data],[Price]]`.
    Between,
}

/// Cut a formula in pieces. `decimal` stands before the parts of one. After a value, such as
/// `A1` or `)`, a comma always stands between arguments.
fn pieces(chars: &[char], decimal: char, mut each: impl FnMut(Piece, &[char])) {
    let is_digit = |at: usize| chars.get(at).is_some_and(char::is_ascii_digit);
    let digits = |mut at: usize| {
        while is_digit(at) {
            at += 1;
        }
        at
    };
    let mut in_braces = false;
    let mut follows_value = false;
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        let (piece, end) = match c {
            '"' | '\'' => (Piece::Kept, after_quote(chars, at)),
            // Another workbook, or a part of a table: `[[#Data],[Price]]`.
            '[' => {
                bracket(chars, at, &mut each);
                at = after_bracket(chars, at);
                follows_value = true;
                continue;
            }
            _ if c.is_alphabetic() || matches!(c, '_' | '$') => {
                let rest = chars[at..].iter();
                let is_name = |c: &&char| c.is_alphanumeric() || matches!(**c, '_' | '.' | '$');
                (Piece::Kept, at + rest.take_while(is_name).count())
            }
            _ if is_digit(at)
                || (c == decimal && is_digit(at + 1) && !(c == ',' && follows_value)) =>
            {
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
        follows_value = match piece {
            Piece::Kept => true,
            // `1,5,2` is for the caller to decide.
            Piece::Number => false,
            _ if c.is_whitespace() => follows_value,
            // The last ones are of `A1#` and `#REF!`.
            _ => matches!(c, ')' | '}' | ']' | '%' | '#' | '!' | '?'),
        };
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
            Piece::Between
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
        (Piece::Between, [',']) => out.push(';'),
        (Piece::Sign(in_braces), [',']) => out.push(if in_braces { '\\' } else { ';' }),
        (_, text) => out.extend(text),
    });
    out.into()
}

/// The way back. `None` for `1.5`, which is not a number there. A comma that is not in a
/// number stands between arguments, as people know it from other places. A formula with both
/// kinds of commas is not guessed: `SUM(A1,5,2)` could have two arguments or three.
pub(crate) fn from_comma(formula: &str) -> Option<Cow<'_, str>> {
    if !formula.contains(['.', ',', ';', '\\']) {
        return Some(formula.into());
    }
    let chars: Vec<char> = formula.chars().collect();
    let mut out = String::with_capacity(formula.len());
    let (mut is_known, mut has_decimals, mut has_commas) = (true, false, false);
    // The last piece that is not a space, and whether it is a number with a comma.
    let mut last = None;
    let mut ends_in_decimal = false;
    pieces(&chars, ',', |piece, text| {
        // `3,5:7` is no range of rows.
        is_known &= !(ends_in_decimal && text == [':']);
        match (piece, text) {
            (Piece::Number, text) => {
                let has_decimal = text.contains(&',');
                has_decimals |= has_decimal;
                // `1,5,2` could be two numbers or three, and `1:3,5` is no range of rows.
                let is_part = match last {
                    Some((Piece::Number, _)) => text[0] == ',',
                    Some((_, sign)) => sign == ':' && has_decimal,
                    None => false,
                };
                is_known &= !is_part;
                out.extend(text.iter().map(|&c| if c == ',' { '.' } else { c }));
            }
            (Piece::Sign(false) | Piece::Between, [';']) | (Piece::Sign(true), ['\\']) => {
                out.push(',');
            }
            (Piece::Sign(_), ['.']) => is_known = false,
            (_, text) => {
                has_commas |= piece != Piece::Between && piece != Piece::Kept && text == [','];
                out.extend(text);
            }
        }
        if !text[0].is_whitespace() {
            last = Some((piece, text[0]));
            ends_in_decimal = piece == Piece::Number && text.contains(&',');
        }
    });
    (is_known && !(has_decimals && has_commas)).then(|| out.into())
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
        for typed in [
            "1.5+1",
            "ROUND(1.234;2)",
            "SUM(1,5,2)",
            "SUM(1 ,5)",
            "1.000,5",
            "SUM(A1,5,2)",
            "SUM(1, 5,2)",
            "ROUND(A1,2)+1,5",
            "SUM(1:3,5)",
            "SUM(3,5:7)",
        ] {
            assert_eq!(from_comma(typed), None, "{typed}");
        }
        // A comma after something else cannot be in a number.
        assert_eq!(from_comma("SUM(A1,B1)").unwrap(), "SUM(A1,B1)");
        assert_eq!(from_comma("IF(A1, 2, 3)").unwrap(), "IF(A1, 2, 3)");
    }

    #[test]
    fn a_comma_after_a_value_stands_between_arguments() {
        for typed in [
            "ROUND(A1,2)",
            "EDATE(A1,3)",
            "EOMONTH($A$1,0)",
            "ROUND(SUM(A1:A2),2)",
            "ROUND(A1 ,2)",
            "ROUND(50%,1)",
            "SUM(C1#,5)",
            "SUM(T[Price],5)",
            "SUM({1;2},5)",
            "IFERROR(#REF!,0)",
            "COUNTIF(A1:A9,5)",
            "SUM(A1,5:7)",
            "IF(A1=\"x\",1)",
            "ROUND('a b'!A1,2)",
        ] {
            assert_eq!(from_comma(typed).as_deref(), Some(typed), "{typed}");
        }
        for (typed, wanted) in [
            ("ROUND(,5;0)", "ROUND(.5,0)"),
            ("A1*,5", "A1*.5"),
            ("-,5", "-.5"),
            ("A1>=,5", "A1>=.5"),
            ("SUM(A1;,5)", "SUM(A1,.5)"),
            ("SUM(T[[#Data],[a]];1,5)", "SUM(T[[#Data],[a]],1.5)"),
        ] {
            assert_eq!(from_comma(typed).as_deref(), Some(wanted), "{typed}");
        }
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
