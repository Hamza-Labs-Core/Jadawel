// SPDX-License-Identifier: MPL-2.0
//! Results of formulas over several sheets, such as `SUM(Jan:Apr!B2)`.
use jadawel_core::{Cell, CellValue, EditSession, Sheet, SourceFormat, Workbook};

mod cells;
use cells::*;

/// The sheet `Total`, and four more with 1, 2, 4 and 8 in B2 and 10 in C2.
fn book() -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.rename_sheet(0, "Total").unwrap();
    let months = [("Jan", "1"), ("Feb 2", "2"), ("مارس", "4"), ("Apr", "8")];
    for (name, number) in months {
        let sheet = s.add_sheet(name, false).unwrap();
        s.set_cell_input(sheet, 1, 1, number).unwrap();
        s.set_cell_input(sheet, 1, 2, "10").unwrap();
    }
    s.set_cell_input(1, 2, 1, "text").unwrap();
    s.set_cell_input(4, 2, 1, "TRUE").unwrap();
    s
}

fn with(formula: &str) -> EditSession {
    let mut s = book();
    put(&mut s, "A1", &format!("={formula}"));
    s
}

#[test]
fn each_sheet_from_one_to_the_other_counts() {
    for (formula, wanted) in [
        ("SUM(Jan:Apr!B2)", "15"),
        ("SUM('Jan:Feb 2'!B2)", "3"),
        ("SUM('Feb 2:مارس'!B2)", "6"),
        ("SUM(مارس:Apr!B2)", "12"),
        ("SUM('مارس:Apr'!B2)", "12"),
        ("SUM(Jan:Jan!B2)", "1"),
        // From the last one to the first one, and in small letters.
        ("SUM(Apr:Jan!B2)", "15"),
        ("SUM(jan:APR!B2)", "15"),
        ("SUM(Jan:Apr!B2:C2)", "55"),
        ("SUM(Jan:Apr!$B$2:$C$2)", "55"),
        ("SUM(Jan:Apr!2:2)", "55"),
        // Text and logical values in cells do not count.
        ("SUM(Jan:Apr!B:B)", "15"),
        ("SUM(Jan:Apr!B2,Jan!B2,100)", "116"),
        ("SUM(Jan:Apr!B2)*2+1", "31"),
        ("AVERAGE(Jan:Apr!B2)", "3.75"),
        ("MIN(Jan:Apr!B2)", "1"),
        ("MAX(Jan:Apr!B2:B9)", "8"),
        ("PRODUCT(Jan:Apr!B2)", "64"),
        ("COUNT(Jan:Apr!B2:B3)", "4"),
        ("COUNTA(Jan:Apr!B2:B3)", "6"),
        ("IF(SUM(Jan:Apr!B2)>10,\"yes\",\"no\")", "yes"),
        ("SUM(Jan:Apr!Z99)", "0"),
    ] {
        assert_eq!(shown(&with(formula), "A1"), wanted, "{formula}");
    }
    assert_eq!(formula(&with("SUM(Jan:Apr!B2)"), "A1"), "SUM(Jan:Apr!B2)");
}

/// Excel does not take these, or there is no such sheet.
#[test]
fn others_have_no_known_result() {
    for formula in [
        "MEDIAN(Jan:Apr!B2)",
        "SUMPRODUCT(Jan:Apr!B2)",
        "COUNTIF(Jan:Apr!B2,\">1\")",
        "SUM(Jan:Apr!B2*2)",
        "Jan:Apr!B2",
        "SUM(Jan:Dec!B2)",
        "IFERROR(SUM(Jan:Dec!B2),0)",
    ] {
        assert_eq!(shown(&with(formula), "A1"), "#UNKNOWN!", "{formula}");
    }
}

#[test]
fn the_result_of_the_file_stays_where_there_is_none() {
    for (formula, wanted) in [
        ("SUM(Jan:Apr!B2)", "15"),
        ("MEDIAN(Jan:Apr!B2)", "99"),
        ("SUM(Jan:Dec!B2)", "99"),
        ("SUM('[1]Jan:Apr'!B2)", "99"),
    ] {
        let mut wb = book().workbook().clone();
        wb.sheets[0].set_cell(0, 0, saved_cell(formula, 99.));
        let mut s = EditSession::from_workbook(wb);
        put(&mut s, "H1", "7");
        assert_eq!(shown(&s, "A1"), wanted, "{formula}");
    }
}

#[test]
fn the_sum_follows_every_change() {
    let mut s = with("SUM(Jan:Apr!B2)");
    put(&mut s, "A2", "=A1*2");
    let check = |s: &EditSession, wanted: [&str; 2]| {
        assert_eq!(["A1", "A2"].map(|cell| shown(s, cell)), wanted);
    };
    s.set_cell_input(3, 1, 1, "=C2*2").unwrap();
    check(&s, ["31", "62"]);
    s.set_cell_input(3, 1, 2, "2").unwrap();
    check(&s, ["15", "30"]);
    // A hidden sheet counts too.
    s.hide_sheet(2).unwrap();
    check(&s, ["15", "30"]);
    s.set_cell_input(2, 1, 1, "3").unwrap();
    check(&s, ["16", "32"]);
    // A copy, a new sheet that moves in, and one that goes.
    assert_eq!(s.duplicate_sheet(1).unwrap(), 2);
    check(&s, ["17", "34"]);
    let new = s.add_sheet("New", false).unwrap();
    s.set_cell_input(new, 1, 1, "100").unwrap();
    check(&s, ["17", "34"]);
    s.move_sheet(new, 2).unwrap();
    check(&s, ["117", "234"]);
    s.set_cell_input(2, 1, 1, "200").unwrap();
    check(&s, ["217", "434"]);
    s.delete_sheet(2).unwrap();
    check(&s, ["17", "34"]);
    assert!(s.undo());
    check(&s, ["217", "434"]);
}

#[test]
fn errors_and_circles_are_found_on_each_sheet() {
    let mut s = with("SUM(Jan:Apr!B2)");
    put(&mut s, "A2", "=COUNT(Jan:Apr!B2)");
    s.set_cell_input(2, 1, 1, "=1/0").unwrap();
    assert_eq!(["A1", "A2"].map(|cell| shown(&s, cell)), ["#DIV/0!", "3"]);
    // Nobody knows what is in the other workbook.
    s.set_cell_input(2, 1, 1, "=[1]Data!A1").unwrap();
    assert_eq!(shown(&s, "A1"), "#UNKNOWN!");
    s.set_cell_input(2, 1, 1, "=Total!A1").unwrap();
    assert_eq!(shown(&s, "A1"), "#CIRC!");
    s.set_cell_input(2, 1, 1, "2").unwrap();
    assert_eq!(shown(&s, "A1"), "15");
}

#[test]
fn a_name_can_stand_for_cells_of_several_sheets() {
    let mut wb = book().workbook().clone();
    let name = "Jan:Apr!$B$2".to_owned();
    wb.defined_names.insert("Quarter".into(), name);
    let mut s = EditSession::from_workbook(wb);
    for (typed, wanted) in [
        ("=SUM(Quarter)", "15"),
        ("=COUNT(Quarter,1)", "5"),
        ("=LET(Quarter,1,SUM(Quarter))", "1"),
        ("=MEDIAN(Quarter)", "#UNKNOWN!"),
    ] {
        put(&mut s, "A1", typed);
        assert_eq!(shown(&s, "A1"), wanted, "{typed}");
    }
    put(&mut s, "A1", "=SUM(Quarter)");
    s.set_cell_input(4, 1, 1, "9").unwrap();
    assert_eq!(shown(&s, "A1"), "16");
}

/// A formula with a result that Excel saved.
fn saved_cell(formula: &str, value: f64) -> Cell {
    Cell {
        value: CellValue::Number(value),
        formula: Some(formula.into()),
        ..Default::default()
    }
}

/// `Jan!B2` in a name is as seen from A1. In another cell the name means another cell.
#[test]
fn names_are_calculated_at_each_caller_even_with_a_cached_result() {
    for (name, formula, wanted) in [
        ("Jan:Apr!$B$2", "SUM(Quarter)", "15"),
        ("Jan:Apr!B2", "SUM(Quarter)", "8"),
        ("Jan:Apr!B$2", "SUM(Quarter)", "8"),
        ("SUM(Jan:Apr!$B$2)", "Quarter*2", "30"),
        ("SUM(Jan:Apr!B2)", "Quarter*2", "16"),
        // For one sheet as well.
        ("Apr!$B$2", "Quarter", "8"),
        ("Apr!B2", "Quarter", "8"),
        ("Apr!B2", "SUM(Quarter,1)", "9"),
        ("Apr!B2:C2", "SUM(Quarter)", "18"),
        ("Apr!B2:C2", "SUMIF(Quarter,\">5\")", "18"),
        ("Apr!B2:C2", "VLOOKUP(8,Quarter,2,FALSE)", "10"),
        ("Apr!B2:C2", "ROWS(Quarter)", "1"),
        ("Apr!B2", "IFERROR(Quarter,0)", "8"),
        ("Apr!B2", "Other+1", "9"),
        ("Apr!B2", "SUM(Other)", "8"),
        ("Apr!B2", "ROWS(Other)", "1"),
        ("Apr!B2", "LET(Quarter,2,Quarter+1)", "3"),
    ] {
        let mut wb = book().workbook().clone();
        wb.defined_names.insert("Quarter".into(), name.into());
        wb.defined_names.insert("Other".into(), "Quarter".into());
        // E6 and E7 are B2 as seen from D5 and D6. Only April has numbers there.
        for row in [1, 5, 6] {
            for (col, value) in [(4, 8.), (5, 10.)] {
                wb.sheets[4].set_cell(
                    row,
                    col,
                    Cell {
                        value: CellValue::Number(value),
                        ..Default::default()
                    },
                );
            }
        }
        wb.sheets[0].set_cell(4, 3, saved_cell(formula, 99.));
        let mut s = EditSession::from_workbook(wb);
        put(&mut s, "H1", "7");
        assert_eq!(shown(&s, "D5"), wanted, "{name}: {formula}");
        put(&mut s, "D6", &format!("={formula}"));
        assert_eq!(shown(&s, "D6"), wanted, "typed, {name}: {formula}");
    }
}

/// Twelve sheets with 1 in 2,000 rows of five columns, 25 formulas over all of them in
/// column B of the first sheet, and `=A1+1` on the last one.
fn long_columns(functions: [&str; 5]) -> EditSession {
    let mut wb = Workbook::new("Year", SourceFormat::Xlsx);
    wb.sheets.push(Sheet::new("Total"));
    for month in 1..=12 {
        let mut sheet = Sheet::new(format!("M{month}"));
        for row in 0..2_000 {
            for col in 0..5 {
                let cell = Cell {
                    value: CellValue::Number(1.),
                    ..Default::default()
                };
                sheet.set_cell(row, col, cell);
            }
        }
        wb.sheets.push(sheet);
    }
    wb.sheets.push(Sheet::new("Last"));
    let columns = ["A", "B", "C", "D", "E"];
    let formulas = columns.iter().flat_map(|column| {
        functions.map(|function| format!("{function}('M1:M12'!{column}:{column})"))
    });
    for (row, formula) in (0..).zip(formulas) {
        wb.sheets[0].set_cell(row, 1, saved_cell(&formula, -1.));
    }
    wb.sheets[13].set_cell(0, 1, saved_cell("A1+1", -1.));
    EditSession::from_workbook(wb)
}

fn number(s: &EditSession, sheet: usize, row: u32) -> f64 {
    match s.workbook().sheets[sheet].get_cell(row, 1).unwrap().value {
        CellValue::Number(number) => number,
        ref other => panic!("{other:?}"),
    }
}

/// Each column is read once, whatever is worked out with it.
#[test]
fn many_sums_over_long_columns_leave_time_for_other_formulas() {
    let mut s = long_columns(["SUM", "AVERAGE", "COUNT", "MIN", "MAX"]);
    let report = s.set_cell_input(13, 0, 0, "41").unwrap();
    assert!(!report.timed_out);
    assert_eq!(number(&s, 13, 0), 42.);
    for first in [0, 5, 10, 15, 20] {
        let results = [0, 1, 2, 3, 4].map(|row| number(&s, 0, first + row));
        assert_eq!(results, [24_000., 1., 24_000., 1., 1.]);
    }
}

/// These read the cells for each formula. The first ones have a result, always the same
/// ones, and the others keep theirs.
#[test]
fn what_takes_too_long_keeps_its_result_and_stops_nothing_else() {
    let rows = |s: &EditSession| -> Vec<f64> { (0..25).map(|row| number(s, 0, row)).collect() };
    let mut found = Vec::new();
    for _ in 0..3 {
        let mut s = long_columns(["PRODUCT"; 5]);
        let report = s.set_cell_input(13, 0, 0, "41").unwrap();
        assert!(!report.timed_out);
        assert_eq!(number(&s, 13, 0), 42.);
        found.push(rows(&s));
    }
    assert_eq!((found[0][0], found[0][24]), (1., -1.));
    assert!(found[0].windows(2).all(|pair| pair[0] >= pair[1]));
    assert!(found.iter().all(|rows| *rows == found[0]));
}

#[test]
fn the_formula_and_its_result_are_in_the_saved_file() {
    let s = with("SUM('Jan:Feb 2'!B2)");
    let mut s = EditSession::from_workbook(reopened(s.workbook()));
    assert_eq!(formula(&s, "A1"), "SUM('Jan:Feb 2'!B2)");
    assert_eq!(shown(&s, "A1"), "3");
    s.set_cell_input(1, 1, 1, "5").unwrap();
    assert_eq!(shown(&s, "A1"), "7");
}
