// SPDX-License-Identifier: MPL-2.0
//! References to several sheets at once without quotes, such as `Jan:Mar!B2`.
use std::borrow::Cow;

/// Where the first name and both names of `Jan:Mar!` end, if they start at `start`.
pub(crate) fn sheet_range(chars: &[char], start: usize) -> Option<(usize, usize)> {
    let first = name_end(chars, start);
    if first == start || chars.get(first) != Some(&':') {
        return None;
    }
    let last = name_end(chars, first + 1);
    (last > first + 1 && chars.get(last) == Some(&'!')).then_some((first, last))
}

fn is_in_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.')
}

fn name_end(chars: &[char], start: usize) -> usize {
    let name = chars[start..].iter().take_while(|c| is_in_name(**c));
    start + name.count()
}

/// The formula with quotes around such names where Excel needs them. Without them, the
/// first one in `Q1:Q4!B2` could be taken for a cell.
pub(crate) fn with_quotes(formula: &str, needs_quotes: impl Fn(&str) -> bool) -> Cow<'_, str> {
    if !formula.contains(':') || !formula.contains('!') {
        return formula.into();
    }
    let chars: Vec<char> = formula.chars().collect();
    let mut out = String::with_capacity(formula.len() + 2);
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        match chars[i] {
            // A doubled sign ends one text and starts the next.
            sign @ ('"' | '\'') => {
                i += 1;
                while i < chars.len() && chars[i] != sign {
                    i += 1;
                }
                i += 1;
            }
            '[' => {
                let mut depth = 0;
                while i < chars.len() {
                    match chars[i] {
                        '\'' => i += 1,
                        '[' => depth += 1,
                        ']' => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                }
                // The names after a file belong to it.
                while chars.get(i).is_some_and(|c| is_in_name(*c) || *c == ':') {
                    i += 1;
                }
            }
            c if is_in_name(c) || c == '$' => {
                let follows_sheet = start > 0 && chars[start - 1] == '!';
                let names = sheet_range(&chars, start).filter(|_| !follows_sheet);
                if let Some((first, last)) = names {
                    let name = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
                    i = last;
                    if needs_quotes(&name(start, first)) || needs_quotes(&name(first + 1, last)) {
                        out.push('\'');
                        out.extend(&chars[start..last]);
                        out.push('\'');
                        continue;
                    }
                } else {
                    while chars.get(i).is_some_and(|c| is_in_name(*c) || *c == '$') {
                        i += 1;
                    }
                }
            }
            _ => i += 1,
        }
        i = i.min(chars.len());
        out.extend(&chars[start..i]);
    }
    if out == formula {
        return formula.into();
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_get_quotes_only_where_they_need_them() {
        let needs = |name: &str| name.chars().any(|c| c.is_ascii_digit() || !c.is_ascii());
        for (formula, wanted) in [
            ("SUM(Jan:Mar!B2)", "SUM(Jan:Mar!B2)"),
            ("SUM(Q1:Q4!B2,A1:B2)", "SUM('Q1:Q4'!B2,A1:B2)"),
            ("SUM(2024:2026!B2:C9)", "SUM('2024:2026'!B2:C9)"),
            ("SUM(يناير:مارس!B2)", "SUM('يناير:مارس'!B2)"),
            ("SUM(Sales!A1:Sales!B2)", "SUM(Sales!A1:Sales!B2)"),
            ("'Q1:Q4'!B2&\"Q1:Q4!B2\"", "'Q1:Q4'!B2&\"Q1:Q4!B2\""),
            ("[1]Q1:Q4!B2", "[1]Q1:Q4!B2"),
            ("T[[#All],[Q1:Q4!]]", "T[[#All],[Q1:Q4!]]"),
            ("$A1:Sheet!B2 \"a:b!", "$A1:Sheet!B2 \"a:b!"),
            ("A1:B2+Sales!A1", "A1:B2+Sales!A1"),
        ] {
            assert_eq!(with_quotes(formula, needs), wanted);
        }
    }
}
