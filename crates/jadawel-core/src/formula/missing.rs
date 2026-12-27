// SPDX-License-Identifier: MPL-2.0
//! What a formula that is typed still needs. A formula that is whole but that Jadawel does
//! not know needs nothing: Excel may know it.

/// What is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// The `"` at the end of a text.
    TextQuote,
    /// The `'` at the end of the name of a sheet.
    SheetQuote,
    /// So many `)` at the end, and nothing else.
    Closing(usize),
    /// `(` before a `)`.
    Opening,
    SquareBracket,
    Brace,
    /// After the name of a sheet.
    Cell,
    /// After an operator such as `+`, or after a `,` or a `(` at the end.
    Value,
}

/// What this formula, with its `=`, still needs, and where, in bytes. `None` if it is whole.
pub fn missing(formula: &str) -> Option<(Missing, usize)> {
    let mut chars = formula.char_indices().peekable();
    if chars.next_if(|&(_, c)| c == '=').is_none() || formula[1..].trim().is_empty() {
        return None;
    }
    let mut open = 0;
    let mut in_braces = false;
    // What stood last that is no space, and where it ended.
    let (mut last, mut end) = ('=', 1);
    while let Some((at, c)) = chars.next() {
        if c.is_whitespace() {
            continue;
        }
        // An operator, or the name of a sheet, with nothing after it.
        let is_end = matches!(c, ')' | ',' | ';' | '}' | '*' | '/' | '^' | '&')
            || (last == '!' && "+-=<>".contains(c));
        if let Some(missing) = wants_more(last).filter(|_| is_end) {
            return Some((missing, end));
        }
        last = c;
        end = at + c.len_utf8();
        match c {
            '"' | '\'' => {
                // Two of them within are one sign, and make no difference here.
                let Some((close, _)) = chars.by_ref().find(|&(_, other)| other == c) else {
                    let quote = match c {
                        '"' => Missing::TextQuote,
                        _ => Missing::SheetQuote,
                    };
                    return Some((quote, formula.len()));
                };
                end = close + 1;
            }
            '[' => {
                let mut depth = 1;
                while depth > 0 {
                    let Some((at, c)) = chars.next() else {
                        return Some((Missing::SquareBracket, formula.len()));
                    };
                    match c {
                        // The next one has no meaning.
                        '\'' => {
                            chars.next();
                        }
                        '[' => depth += 1,
                        ']' => depth -= 1,
                        _ => {}
                    }
                    end = at + c.len_utf8();
                }
                last = ']';
            }
            // `#REF!` ends with the sign that stands after the name of a sheet.
            '#' => {
                let rest = &formula[end..];
                let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '_');
                let name = rest.len() - rest.trim_start_matches(is_name).len();
                if name > 0 && rest[name..].starts_with(['!', '?']) {
                    end += name + 1;
                    while chars.next_if(|&(at, _)| at < end).is_some() {}
                }
            }
            '{' => in_braces = true,
            '}' => in_braces = false,
            '(' => open += 1,
            ')' if open == 0 => return Some((Missing::Opening, at)),
            ')' => open -= 1,
            _ => {}
        }
    }
    if let Some(missing) = wants_more(last) {
        return Some((missing, end));
    }
    if in_braces {
        return Some((Missing::Brace, end));
    }
    // A `)` here would add an empty argument, which counts as zero.
    let is_empty = match last {
        ',' | ';' => true,
        '(' => !works_without_arguments(&formula[..end - 1]),
        _ => false,
    };
    if open > 0 && is_empty {
        return Some((Missing::Value, end));
    }
    (open > 0).then_some((Missing::Closing(open), end))
}

fn wants_more(last: char) -> Option<Missing> {
    match last {
        '!' => Some(Missing::Cell),
        '+' | '-' | '*' | '/' | '^' | '&' | '=' | '<' | '>' | ':' => Some(Missing::Value),
        _ => None,
    }
}

/// The text before a `(` ends with such a function.
fn works_without_arguments(before: &str) -> bool {
    let is_name = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_');
    let name = &before[before.trim_end_matches(is_name).len()..];
    [
        "COLUMN",
        "FALSE",
        "HIJRI.TODAY",
        "HIJRI_TODAY",
        "NA",
        "NOW",
        "PI",
        "RAND",
        "RANDARRAY",
        "ROW",
        "SHEET",
        "SHEETS",
        "TODAY",
        "TRUE",
    ]
    .iter()
    .any(|function| name.eq_ignore_ascii_case(function))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_formulas_need_nothing() {
        for text in [
            "",
            "5+",
            "=",
            "=A1",
            "=-A1%",
            "=SUM(A1:B2, -3)",
            "=SUM(A1,)",
            "=IF(A1=\"\",,\"a (\"\"b\"\"\")",
            "='it''s (1'!A1",
            "=T[[#Data],[a']b]]",
            "=[1]Data!B2",
            "=#REF!",
            "=IFERROR(#N/A,#DIV/0!)",
            "=Data!#REF!",
            "=A1#",
            "=SUM(A1#)",
            "={1,-2;3,4}",
            "=NEW.FUNCTION(A1)",
            "=LAMBDA(x,x+1)(2)",
            "=@A1",
            "=SUM(A1 B2)",
            "=مبيعات!A1+1",
        ] {
            assert_eq!(missing(text), None, "{text}");
        }
    }

    #[test]
    fn it_says_what_is_missing_and_where() {
        // `|` is where.
        for (text, wanted) in [
            ("=\"hello |", Missing::TextQuote),
            ("='ورقة!A1|", Missing::SheetQuote),
            ("=SUM(A1:A5|", Missing::Closing(1)),
            ("=ROUND(SUM(A1|  ", Missing::Closing(2)),
            ("=SUM(\"(\"|", Missing::Closing(1)),
            ("=YEAR(today(|", Missing::Closing(2)),
            ("=SUM(A1,PI(|", Missing::Closing(2)),
            ("=AVERAGE(A1:A5,|", Missing::Value),
            ("=AVERAGE(A1:A5;|  ", Missing::Value),
            ("=SUM(|", Missing::Value),
            ("=(|", Missing::Value),
            ("=NEW.TODAY(|", Missing::Value),
            ("=HIJRI.TODAY(|", Missing::Closing(1)),
            ("=A1+B1|)", Missing::Opening),
            ("=T[a|", Missing::SquareBracket),
            ("={1,2|", Missing::Brace),
            ("=Prices!|", Missing::Cell),
            ("='ورقة'!|", Missing::Cell),
            ("=SUM(Prices!|)", Missing::Cell),
            ("=Prices!|+1", Missing::Cell),
            ("=A1+|", Missing::Value),
            ("=(A1*| )", Missing::Value),
            ("=SUM(A1:|", Missing::Value),
            ("=A1+|*2", Missing::Value),
            ("=SUM(A1;Prices!|;2)", Missing::Cell),
            ("=SUM(A1+|,2)", Missing::Value),
        ] {
            let at = text.find('|').unwrap();
            let formula = text.replace('|', "");
            assert_eq!(missing(&formula), Some((wanted, at)), "{text}");
        }
    }
}
