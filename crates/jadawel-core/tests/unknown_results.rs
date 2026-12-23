// SPDX-License-Identifier: MPL-2.0
//! Formulas that cannot be worked out here: a result of the file stays, and nothing that was
//! worked out before is shown once it is out of date.
use jadawel_core::{
    model::{Cell, CellValue},
    parse_bytes, write_xlsx, EditSession, FillDirection, SecurityLimits,
};

mod cells;
use cells::*;

const UNKNOWN: &str = "#UNKNOWN!";

/// Nobody knows whether `TRUE` counts in a sum with conditions.
const SUM: &str = "=SUMIFS(A1:A3,B1:B3,\"x\")";
const TABLE: &[(&str, &str)] = &[
    ("A1", "1"),
    ("A2", "2"),
    ("A3", "TRUE"),
    ("B1", "x"),
    ("B2", "x"),
    ("B3", "x"),
];

/// A file with this formula in E1, and its result.
fn file(cells: &[(&str, &str)], formula: &str, result: CellValue) -> EditSession {
    let mut wb = session(cells).workbook().clone();
    let cell = Cell {
        value: result,
        formula: Some(formula.trim_start_matches('=').into()),
        ..Cell::default()
    };
    wb.sheets[0].set_cell(0, 4, cell);
    EditSession::from_workbook(wb)
}

#[test]
fn a_typed_formula_never_shows_a_guess() {
    let mut s = session(TABLE);
    for formula in [
        SUM,
        "=IFERROR(FACT(5),-1)",
        "=ROUND(INDEX(ROW(A:A),5000),0)",
        "=IF(FACT(5)>1,1,2)&\"\"",
    ] {
        put(&mut s, "E1", formula);
        let found = shown(&s, "E1");
        assert!(found == UNKNOWN || found == "#NAME?", "{formula}: {found}");
        put(&mut s, "A1", "5");
        put(&mut s, "A1", "1");
        let found = shown(&s, "E1");
        assert!(found == UNKNOWN || found == "#NAME?", "{formula}: {found}");
    }
    put(&mut s, "E1", "=IFERROR(FACT(5),-1)");
    assert_eq!(shown(&s, "E1"), UNKNOWN);
    // An unknown name is its own reason.
    put(&mut s, "E1", "=FACT(5)");
    assert_eq!(shown(&s, "E1"), "#NAME?");
}

#[test]
fn a_result_goes_when_it_can_no_longer_be_worked_out() {
    let mut s = session(TABLE);
    put(&mut s, "A3", "4");
    put(&mut s, "E1", SUM);
    put(&mut s, "F1", "=E1*2");
    assert_eq!(
        (shown(&s, "E1"), shown(&s, "F1")),
        ("7".into(), "14".into())
    );
    put(&mut s, "A3", "TRUE");
    assert_eq!(
        (shown(&s, "E1"), shown(&s, "F1")),
        (UNKNOWN.into(), UNKNOWN.into())
    );
    assert!(s.undo());
    assert_eq!(
        (shown(&s, "E1"), shown(&s, "F1")),
        ("7".into(), "14".into())
    );
    assert!(s.redo());
    assert_eq!(shown(&s, "E1"), UNKNOWN);
    put(&mut s, "A3", "5");
    assert_eq!(
        (shown(&s, "E1"), shown(&s, "F1")),
        ("8".into(), "16".into())
    );
}

#[test]
fn the_result_of_a_file_stays() {
    let mut s = file(TABLE, SUM, CellValue::Number(4.));
    put(&mut s, "H9", "1");
    assert_eq!(shown(&s, "E1"), "4");
    put(&mut s, "A1", "10");
    assert_eq!(shown(&s, "E1"), "4");
    // The same number again is still the one of the file.
    let known: Vec<_> = TABLE
        .iter()
        .filter(|(cell, _)| *cell != "A3")
        .copied()
        .collect();
    let mut s = file(&known, SUM, CellValue::Number(3.));
    put(&mut s, "H9", "1");
    put(&mut s, "A3", "TRUE");
    assert_eq!(shown(&s, "E1"), "3");
    // Another one is not.
    put(&mut s, "A3", "4");
    assert_eq!(shown(&s, "E1"), "7");
    put(&mut s, "A3", "TRUE");
    assert_eq!(shown(&s, "E1"), UNKNOWN);
}

#[test]
fn a_file_without_a_result_shows_no_guess() {
    let mut s = file(TABLE, SUM, CellValue::Empty);
    put(&mut s, "H9", "1");
    assert_eq!(shown(&s, "E1"), UNKNOWN);
}

#[test]
fn filled_and_pasted_formulas_show_no_guess() {
    let mut s = file(
        TABLE,
        "=SUMIFS(A$1:A$3,B$1:B$3,\"x\")",
        CellValue::Number(4.),
    );
    s.fill_range(0, 0, 4, 1, 4, FillDirection::Down).unwrap();
    assert_eq!(
        (shown(&s, "E1"), shown(&s, "E2")),
        ("4".into(), UNKNOWN.into())
    );
    let clip = copy(&s, "E1");
    paste(&mut s, "E5", &clip);
    assert_eq!(shown(&s, "E5"), UNKNOWN);
}

#[test]
fn a_formula_that_fills_cells_lets_go_of_its_old_ones() {
    let mut s = session(TABLE);
    put(&mut s, "A3", "4");
    put(
        &mut s,
        "E1",
        "=FILTER(A1:A3,(SUMIFS(A1:A3,B1:B3,\"x\")>0)*(A1:A3>0))",
    );
    let block = |s: &EditSession| ["E1", "E2", "E3"].map(|cell| shown(s, cell));
    assert_eq!(block(&s), ["1", "2", "4"]);
    put(&mut s, "A3", "TRUE");
    assert_eq!(block(&s), [UNKNOWN, "", ""]);
    put(&mut s, "A3", "6");
    assert_eq!(block(&s), ["1", "2", "6"]);
}

/// Excel does not know the error, and works the formula out when it opens the file.
#[test]
fn the_saved_file_has_an_error_that_excel_knows() {
    let mut s = session(TABLE);
    put(&mut s, "E1", SUM);
    assert_eq!(shown(&s, "E1"), UNKNOWN);
    let bytes = write_xlsx(s.workbook()).unwrap();
    let wb = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let s = EditSession::from_workbook(wb);
    assert_eq!(shown(&s, "E1"), "#VALUE!");
    assert_eq!(formula(&s, "E1"), SUM.trim_start_matches('='));
}
