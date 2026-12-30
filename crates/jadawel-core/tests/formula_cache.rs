// SPDX-License-Identifier: MPL-2.0
//! A formula is read once, and not again for each edit.
use jadawel_core::EditSession;

fn put(s: &mut EditSession, row: u32, col: u32, text: &str) {
    s.set_cell_input(0, row, col, text).unwrap();
}

#[test]
fn an_edit_does_not_read_unchanged_formulas_again() {
    let mut s = EditSession::new_blank(false);
    for row in 0..500 {
        put(&mut s, row, 0, &row.to_string());
    }
    for row in 0..500 {
        let line = row + 1;
        put(&mut s, row, 1, &format!("=A{line}*2+SUM(A$1:A{line})"));
    }
    let value = |s: &EditSession, row: u32| {
        let sheet = &s.workbook().sheets[0];
        sheet.formatted_cell_text(row, 1, s.workbook())
    };
    assert_eq!(value(&s, 499), (499 * 2 + 499 * 500 / 2).to_string());

    let before = s.parsed_formulas();
    put(&mut s, 0, 0, "1000");
    assert_eq!(value(&s, 0), "3000");
    assert_eq!(
        value(&s, 499),
        (499 * 2 + 499 * 500 / 2 + 1_000).to_string()
    );
    assert!(s.undo() && s.redo());
    assert_eq!(value(&s, 0), "3000");
    assert_eq!(s.parsed_formulas(), before);

    // Only the new one is read, however often that happens for one edit.
    put(&mut s, 7, 1, "=A8*3");
    assert_eq!(value(&s, 7), "21");
    let new = s.parsed_formulas() - before;
    assert!((1..=4).contains(&new), "{new} formulas");
}

#[test]
fn a_formula_that_is_read_once_follows_names_and_rows() {
    let mut s = EditSession::new_blank(false);
    put(&mut s, 0, 0, "5");
    put(&mut s, 1, 0, "6");
    s.set_name(None, None, "Rate", "Sheet1!$A$1", "").unwrap();
    put(&mut s, 0, 1, "=Rate*2");
    let value = |s: &EditSession, row: u32, col: u32| {
        let sheet = &s.workbook().sheets[0];
        sheet.formatted_cell_text(row, col, s.workbook())
    };
    assert_eq!(value(&s, 0, 1), "10");
    s.set_name(None, Some("Rate"), "Rate", "Sheet1!$A$2", "")
        .unwrap();
    assert_eq!(value(&s, 0, 1), "12");
    s.insert_rows(0, 1, 2).unwrap();
    assert_eq!(value(&s, 0, 1), "12");
    put(&mut s, 3, 0, "7");
    assert_eq!(value(&s, 0, 1), "14");
}
