// SPDX-License-Identifier: MPL-2.0
//! Picking the cells of a formula while it is typed: where a reference can stand, and how
//! it is written.
use crate::model::{col_index_to_name, format_cell_ref, MergedRange};
use crate::model::{MAX_EXCEL_COLS, MAX_EXCEL_ROWS};

/// Whether a reference can stand at these bytes of a formula, in place of what is there: after
/// the `=`, an operator, a bracket or a separator, and not in a text or the name of a sheet.
/// Where numbers have a decimal comma, `=1,` is the start of a number.
pub fn takes_reference(text: &str, start: usize, end: usize, has_decimal_comma: bool) -> bool {
    let (Some(before), Some(after)) = (text.get(..start), text.get(end..)) else {
        return false;
    };
    let Some(before) = before.strip_prefix('=') else {
        return false;
    };
    let mut chars = before.chars();
    let (mut last, mut in_braces) = ('=', false);
    while let Some(c) = chars.next() {
        match c {
            // Two quotes in a text are another text here, which makes no difference.
            '"' | '\'' if !chars.any(|other| other == c) => return false,
            '[' if !skip_brackets(&mut chars) => return false,
            '{' => in_braces = true,
            '}' => in_braces = false,
            _ => {}
        }
        if !c.is_whitespace() {
            last = c;
        }
    }
    let next = after.trim_start().chars().next();
    !in_braces
        && !(last == ',' && has_decimal_comma)
        && "=+-*/^&<>(,;:@".contains(last)
        && next.is_none_or(|c| "=+-*/^&<>),;:%".contains(c))
}

/// Go behind the bracket that closes this one. `false` if there is none.
fn skip_brackets(chars: &mut std::str::Chars<'_>) -> bool {
    let mut depth = 1;
    while let Some(c) = chars.next() {
        match c {
            // The next character has no meaning.
            '\'' => {
                chars.next();
            }
            '[' => depth += 1,
            ']' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return true;
        }
    }
    false
}

/// These cells as a formula names them: `B2`, `B2:C5`, `B:C` or `2:5`.
pub fn reference_text(area: MergedRange) -> String {
    let MergedRange {
        start_row,
        start_col,
        end_row,
        end_col,
    } = area;
    if (start_row, start_col) == (end_row, end_col) {
        return format_cell_ref(start_row, start_col);
    }
    if start_row == 0 && end_row >= MAX_EXCEL_ROWS - 1 {
        let name = col_index_to_name;
        return format!("{}:{}", name(start_col), name(end_col));
    }
    if start_col == 0 && end_col >= MAX_EXCEL_COLS - 1 {
        return format!("{}:{}", start_row + 1, end_row + 1);
    }
    format!(
        "{}:{}",
        format_cell_ref(start_row, start_col),
        format_cell_ref(end_row, end_col)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` is where the caret is.
    fn takes(text: &str) -> bool {
        let at = text.find('|').unwrap();
        takes_reference(&text.replace('|', ""), at, at, false)
    }

    #[test]
    fn a_reference_stands_after_an_operator() {
        for text in [
            "=|",
            "= |",
            "=A1+|",
            "=SUM(|",
            "=SUM(|)",
            "=SUM(A1,|)",
            "=SUM(A1;|)",
            "=SUM(A1:|",
            "=A1>=|",
            "=|+B1",
            "=\"a\"&|",
            "=\"say \"\"a\"\"\"&|",
            "='ورقة'!A1+|",
            "='it''s'!A1*|",
            "=مبيعات-|",
            "=T[[#Data],[a']b]]+|",
            "=SUM({1,2},|",
            "=@|",
        ] {
            assert!(takes(text), "{text}");
        }
        for text in [
            "|",
            "|=",
            "5+|",
            "'=|",
            "=A1|",
            "=5|",
            "=SUM(A1)|",
            "=\"a|",
            "=\"a+|\"",
            "='ور+|",
            "='ورقة'!|",
            "=T[a+|",
            "=T[a]|",
            "={1,|",
            "=|A1",
            "=A1+|B1",
            "=|SUM(A1)",
            "=50%|",
        ] {
            assert!(!takes(text), "{text}");
        }
        // Not in the middle of a letter, and not beyond the end.
        assert!(!takes_reference("=م", 2, 2, false));
        assert!(!takes_reference("=", 5, 5, false));
        assert!(takes_reference("=A1+B1", 4, 6, false), "in place of B1");
        // Where `1,5` is one and a half.
        assert!(!takes_reference("=1,", 3, 3, true));
        assert!(takes_reference("=ROUND(1,5;", 11, 11, true));
    }

    #[test]
    fn picked_cells_are_written_as_people_write_them() {
        let area = |r1, c1, r2, c2| reference_text(MergedRange::clamped(r1, c1, r2, c2));
        assert_eq!(area(1, 1, 1, 1), "B2");
        assert_eq!(area(1, 1, 4, 2), "B2:C5");
        assert_eq!(area(0, 1, MAX_EXCEL_ROWS - 1, 2), "B:C");
        assert_eq!(area(1, 0, 4, MAX_EXCEL_COLS - 1), "2:5");
    }
}
