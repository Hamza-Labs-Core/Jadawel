// SPDX-License-Identifier: MPL-2.0
//! Picking the cells of a formula while it is typed: where a reference can stand, and how
//! it is written.
use crate::model::{col_index_to_name, format_cell_ref, MergedRange};
use crate::model::{MAX_EXCEL_COLS, MAX_EXCEL_ROWS};

/// Whether a reference can stand at these bytes of a formula, in place of what is there: after
/// the `=`, an operator, a bracket or a separator, and not in a text or the name of a sheet.
/// Where numbers have a decimal comma, `=1,` is the start of a number, and `=SUM(A1,` is not.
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
        && !(has_decimal_comma && ends_in_number(before))
        && "=+-*/^&<>(,;:@".contains(last)
        && next.is_none_or(|c| "=+-*/^&<>),;:%".contains(c))
}

/// Whether every quote and square bracket is closed.
pub(crate) fn is_closed(formula: &str) -> bool {
    let mut chars = formula.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' if !chars.any(|other| other == c) => return false,
            '[' if !skip_brackets(&mut chars) => return false,
            _ => {}
        }
    }
    true
}

/// Whether this ends with a number and its decimal comma, as in `ROUND(1,`.
pub(super) fn ends_in_number(text: &str) -> bool {
    let Some(text) = text.trim_end().strip_suffix(',') else {
        return false;
    };
    let is_part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '$');
    let rest = text.trim_end_matches(is_part);
    text[rest.len()..].starts_with(|c: char| c.is_ascii_digit())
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

/// The same on another sheet: `Data!B2` or `'ورقة'!B2:C5`.
pub fn reference_on_sheet(sheet: &str, area: MergedRange) -> String {
    crate::edit::format_sheet_qualifier(sheet) + &reference_text(area)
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
        assert!(!takes_reference("=ROUND(A1,2,", 12, 12, true));
        for text in [
            "=ROUND(1,5;",
            "=SUM(A1,",
            "=SUM(مبيعات,",
            "=SUM(B1:B2, ",
            "=ROUND(SUM(A1),",
        ] {
            assert!(
                takes_reference(text, text.len(), text.len(), true),
                "{text}"
            );
        }
    }

    #[test]
    fn the_start_of_a_formula_is_not_one() {
        let book = crate::model::Workbook::new("", crate::model::SourceFormat::Xlsx);
        for text in ["=A1", "= SUM(A1:B2) ", "=T[a]", "='ورقة'!A1", "=\"a [\""] {
            assert!(book.reads_as_formula(text), "{text}");
        }
        for text in [
            "5",
            "=",
            "=\"a ",
            "=Prices!",
            "='ورقة'!",
            "=T[",
            "=T[[a]",
            "=SUM(A1",
            "=A1)",
            "=A1+",
        ] {
            assert!(!book.reads_as_formula(text), "{text}");
        }
    }

    #[test]
    fn picked_cells_are_written_as_people_write_them() {
        let area = |r1, c1, r2, c2| reference_text(MergedRange::clamped(r1, c1, r2, c2));
        assert_eq!(area(1, 1, 1, 1), "B2");
        assert_eq!(area(1, 1, 4, 2), "B2:C5");
        assert_eq!(area(0, 1, MAX_EXCEL_ROWS - 1, 2), "B:C");
        assert_eq!(area(1, 0, 4, MAX_EXCEL_COLS - 1), "2:5");
        for (sheet, wanted) in [
            ("Data", "Data!B2"),
            ("ورقة", "'ورقة'!B2"),
            ("Bob's", "'Bob''s'!B2"),
            ("My data", "'My data'!B2"),
            ("Q1", "'Q1'!B2"),
            ("2026", "'2026'!B2"),
        ] {
            let text = reference_on_sheet(sheet, MergedRange::clamped(1, 1, 1, 1));
            assert_eq!(text, wanted);
        }
    }
}
