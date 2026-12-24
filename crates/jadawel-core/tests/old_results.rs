// SPDX-License-Identifier: MPL-2.0
//! Which cells show a result that may be out of date, and why.
use jadawel_core::{Cell, CellValue, EditSession, EvalLimits, OldResult, SourceFormat, Workbook};

fn cell(value: f64, formula: Option<&str>) -> Cell {
    Cell {
        value: CellValue::Number(value),
        formula: formula.map(Into::into),
        ..Default::default()
    }
}

/// A1 is a number, and what the others show is from the file.
fn opened(formulas: &[(u32, u32, f64, &str)]) -> EditSession {
    let mut wb = Workbook::new("a", SourceFormat::Xlsx);
    let mut sheet = jadawel_core::Sheet::new("One");
    sheet.set_cell(0, 0, cell(5., None));
    for (row, col, value, formula) in formulas {
        sheet.set_cell(*row, *col, cell(*value, Some(formula)));
    }
    wb.sheets = vec![sheet];
    EditSession::from_workbook(wb)
}

fn old(s: &EditSession) -> Vec<((u32, u32), OldResult)> {
    let old = &s.recalc_report().old_results;
    old.iter()
        .map(|(at, why)| ((at.1, at.2), why.clone()))
        .collect()
}

fn function(name: &str) -> OldResult {
    OldResult::Function(name.into())
}

#[test]
fn a_result_of_the_file_says_which_function_is_missing() {
    let mut s = opened(&[(0, 1, 120., "MYSTERY(A1)"), (0, 2, 10., "A1*2")]);
    assert!(old(&s).is_empty(), "an opened file is as Excel saved it");
    s.set_cell_input(0, 0, 0, "6").unwrap();
    assert_eq!(old(&s), [((0, 1), function("MYSTERY"))]);
    assert_eq!(
        s.old_result(0, 0, 1),
        Some(((0, 0, 1), &function("MYSTERY")))
    );
    assert!(s.old_result(0, 0, 2).is_none());
    // A formula that is known has a new result.
    s.set_cell_input(0, 0, 1, "=A1*20").unwrap();
    assert!(old(&s).is_empty());
    s.undo();
    assert_eq!(old(&s), [((0, 1), function("MYSTERY"))]);
}

#[test]
fn what_reads_an_old_result_is_old_too() {
    let mut s = opened(&[
        (0, 1, 120., "MYSTERY(A1)"),
        (0, 2, 121., "B1+1"),
        (0, 3, 122., "C1+1"),
        (0, 4, 6., "A1+1"),
    ]);
    s.set_cell_input(0, 0, 0, "6").unwrap();
    let reads = || OldResult::Reads((0, 0, 1));
    assert_eq!(
        old(&s),
        [
            ((0, 1), function("MYSTERY")),
            ((0, 2), reads()),
            ((0, 3), reads())
        ]
    );
}

#[test]
fn a_name_and_other_gaps_are_told_apart() {
    let mut s = opened(&[(0, 1, 9., "A1+No_such_name"), (1, 1, 9., "A1+(")]);
    s.set_cell_input(0, 0, 0, "6").unwrap();
    assert_eq!(
        old(&s),
        [
            ((0, 1), OldResult::Name("No_such_name".into())),
            ((1, 1), OldResult::Formula)
        ]
    );
}

/// An error that says itself that there is no result needs no mark.
#[test]
fn a_new_formula_without_a_result_is_not_marked() {
    let mut s = opened(&[]);
    s.set_cell_input(0, 0, 1, "=MYSTERY(A1)").unwrap();
    assert!(old(&s).is_empty(), "{:?}", old(&s));
}

#[test]
fn a_calculation_without_time_leaves_old_results() {
    let mut s = opened(&[(0, 1, 6., "A1+1"), (0, 2, 7., "B1+1")]);
    s.set_eval_limits(EvalLimits {
        max_duration: std::time::Duration::ZERO,
        ..Default::default()
    });
    s.set_cell_input(0, 0, 0, "6").unwrap();
    let old = old(&s);
    assert_eq!(old[0], ((0, 1), OldResult::TooLarge));
    assert_eq!(old.len(), 2);
}
