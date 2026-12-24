// SPDX-License-Identifier: MPL-2.0
//! Results of formulas over several sheets, such as `SUM(Jan:Apr!B2)`.
use jadawel_core::{Cell, CellValue, EditSession};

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

#[test]
fn stacks_have_the_cells_of_each_sheet() {
    let s = with("VSTACK(Jan:Apr!B2:C2)");
    assert_eq!(column(&s, "A", 1..=5), ["1", "2", "4", "8", ""]);
    assert_eq!(column(&s, "B", 1..=4), ["10"; 4]);
    let s = with("HSTACK(Jan:Apr!B2)");
    let found = ["A1", "B1", "C1", "D1", "E1"].map(|cell| shown(&s, cell));
    assert_eq!(found, ["1", "2", "4", "8", ""]);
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
        let cell = Cell {
            value: CellValue::Number(99.),
            formula: Some(formula.into()),
            ..Default::default()
        };
        wb.sheets[0].set_cell(0, 0, cell);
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

#[test]
fn the_formula_and_its_result_are_in_the_saved_file() {
    let s = with("SUM('Jan:Feb 2'!B2)");
    let mut s = EditSession::from_workbook(reopened(s.workbook()));
    assert_eq!(formula(&s, "A1"), "SUM('Jan:Feb 2'!B2)");
    assert_eq!(shown(&s, "A1"), "3");
    s.set_cell_input(1, 1, 1, "5").unwrap();
    assert_eq!(shown(&s, "A1"), "7");
}
