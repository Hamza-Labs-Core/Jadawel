// SPDX-License-Identifier: MPL-2.0
//! `LARGE`, `RANK`, `STDEV`, `PERCENTILE`, `CORREL`, `TREND` and the like. Most of the lists
//! and results are those that Microsoft has in the description of each function. The digits
//! after them were worked out apart, with fractions.
use jadawel_core::model::{CellError, CellValue};
use jadawel_core::{Cell, EditSession, Sheet, SourceFormat, Workbook};

mod cells;
use cells::*;

const STRENGTH: &str = "1345 1301 1368 1322 1310 1370 1318 1350 1303 1299";
const SMALL: &str = "4 5 8 7 11 4 3";
const MIXED: &str = "10 7 9 text TRUE";
const RANKED: &str = "13 12 11 8 4 3 2 1 1 1";
const EXCLUSIVE: &str = "1 2 3 6 6 6 7 8 9";
const ODD: &str = "6 7 15 36 39 40 41 42 43 47 49";
const MONTHS: &str = "1 2 3 4 5 6 7 8 9 10 11 12";
const COSTS: &str =
    "133890 135000 135790 137300 138130 139100 139900 141120 141890 143230 144000 145290";

/// The lists are in the columns A, B and so on, from the first row down.
fn lists(lists: &[&str]) -> EditSession {
    let mut s = session(&[]);
    for (col, list) in ('A'..).zip(lists) {
        for (row, input) in (1..).zip(list.split_whitespace()) {
            put(&mut s, &format!("{col}{row}"), input);
        }
    }
    s
}

fn result(columns: &[&str], formula: &str) -> CellValue {
    let mut s = lists(columns);
    put(&mut s, "H1", &format!("={formula}"));
    value(&s, "H1")
}

fn is_near(found: &CellValue, wanted: f64) -> bool {
    match found {
        CellValue::Number(n) => (n - wanted).abs() <= wanted.abs() * 1e-12,
        _ => false,
    }
}

#[test]
fn results_are_those_of_excel() {
    let xy = ["2 3 9 1 8 7 5", "6 5 11 7 5 4 4"];
    let mode = "5.6 4 4 3 2 4";
    for (columns, formula, wanted) in [
        (&["3 5 3 5 4", "4 2 4 6 7"][..], "LARGE(A1:B5,3)", 5.),
        (&["3 5 3 5 4", "4 2 4 6 7"], "LARGE(A1:B5,7)", 4.),
        (&["3 4 5 2 3 4 6 4 7"], "SMALL(A1:A9,4)", 4.),
        (&["7 3.5 3.5 1 2"], "RANK(A2,A1:A5,1)", 3.),
        (&["7 3.5 3.5 1 2"], "RANK(A1,A1:A5,1)", 5.),
        (&["7 3.5 3.5 1 2"], "RANK.EQ(A5,A1:A5)", 4.),
        (&["7 3.5 3.5 1 2"], "RANK.AVG(A2,A1:A5)", 2.5),
        (&["89 88 92 101 94 97 95"], "RANK.AVG(94,A1:A7)", 4.),
        (&[STRENGTH], "STDEV(A1:A10)", 27.463915719843495),
        (&[STRENGTH], "STDEV.S(A1:A10)", 27.463915719843495),
        (&[STRENGTH], "STDEVP(A1:A10)", 26.054558142482477),
        (&[STRENGTH], "STDEV.P(A1:A10)", 26.054558142482477),
        (&[STRENGTH], "VAR(A1:A10)", 754.2666666666667),
        (&[STRENGTH], "VAR.S(A1:A5,A6:A10)", 754.2666666666667),
        (&[STRENGTH], "VARP(A:A)", 678.84),
        (&[STRENGTH], "VAR.P(A1:A10)", 678.84),
        (&["10 7 9 2 text"], "AVERAGEA(A1:A5)", 5.6),
        (&[MIXED], "STDEVA(A1:A5)", 4.61519230368573),
        (&[MIXED], "VARA(A1:A5)", 21.3),
        (&[MIXED], "VARPA(A1:A5)", 17.04),
        (&[MIXED], "STDEVPA(A1:A5)^2", 17.04),
        (&[MIXED], "VAR.P(A1:A5)", 14. / 9.),
        (&[MIXED], "MINA(A1:A5)", 0.),
        (&["0 0.2 0.5 TRUE"], "MAXA(A1:A4)", 1.),
        (&["0 0.2 0.5 TRUE"], "MAXA(A1:A3)", 0.5),
        (&["1 3 2 4"], "PERCENTILE(A1:A4,0.3)", 1.9),
        (&["1 3 2 4"], "PERCENTILE.INC(A1:A4,0.3)", 1.9),
        (&[EXCLUSIVE], "PERCENTILE.EXC(A1:A9,0.25)", 2.5),
        (&["1 2 4 7 8 9 10 12"], "QUARTILE(A1:A8,1)", 3.5),
        (&["1 2 4 7 8 9 10 12"], "QUARTILE.INC(A1:A8,2)", 7.5),
        (&[ODD], "QUARTILE.EXC(A1:A11,1)", 15.),
        (&[ODD], "QUARTILE.EXC(A1:A11,3)", 43.),
        (&[RANKED], "PERCENTRANK(A1:A10,2)", 0.333),
        (&[RANKED], "PERCENTRANK.INC(A1:A10,4)", 0.555),
        (&[RANKED], "PERCENTRANK.INC(A1:A10,8)", 0.666),
        (&[RANKED], "PERCENTRANK.INC(A1:A10,5)", 0.583),
        (&[EXCLUSIVE], "PERCENTRANK.EXC(A1:A9,7)", 0.7),
        (&[EXCLUSIVE], "PERCENTRANK.EXC(A1:A9,5.43)", 0.381),
        (&[EXCLUSIVE], "PERCENTRANK.EXC(A1:A9,5.43,1)", 0.3),
        (&[mode], "MODE(A1:A6)", 4.),
        (&[], "MODE({3,3,1,1})", 3.),
        (&["1 2 4"], "QUARTILE(A1:A3,4.5)", 4.),
        (&["1 2 4"], "QUARTILE.INC(A1:A3,-0.5)", 1.),
        (&["1 2 4"], "TRIMMEAN(A1:A3,1)", 2.),
        (&[], "DEVSQ(F1:F3)", 0.),
        (&[mode], "MODE.SNGL(A1:A6)", 4.),
        (&[SMALL], "GEOMEAN(A1:A7)", 5.476986969656962),
        (&[SMALL], "HARMEAN(A1:A7)", 5.028375962061728),
        (&[SMALL], "DEVSQ(A1:A7)", 48.),
        (&["4 5 6 7 5 4 3"], "AVEDEV(A1:A7)", 1.0204081632653061),
        (&["4 5 6 7 2 3 4 5 1 2 3"], "TRIMMEAN(A1:A11,0.2)", 34. / 9.),
        (
            &["3 2 4 5 6", "9 7 12 15 17"],
            "CORREL(A1:A5,B1:B5)",
            0.9970544855015816,
        ),
        (
            &["3 2 4 5 6", "9 7 12 15 17"],
            "PEARSON(A1:A5,B1:B5)",
            0.9970544855015816,
        ),
        (&["3 2 4 5 6", "9 7 12 15 17"], "COVAR(A1:A5,B1:B5)", 5.2),
        (
            &["3 2 4 5 6", "9 7 12 15 17"],
            "COVARIANCE.P(A1:A5,B1:B5)",
            5.2,
        ),
        (&["2 4 8", "5 11 12"], "COVARIANCE.S(A1:A3,B1:B3)", 29. / 3.),
        (&xy, "SLOPE(A1:A7,B1:B7)", 0.3055555555555556),
        (&xy, "INTERCEPT(A1:A7,B1:B7)", 19. / 6.),
        (&xy, "RSQ(A1:A7,B1:B7)", 0.05795019157088123),
        (
            &["6 7 9 15 21", "20 28 31 38 40"],
            "FORECAST(30,A1:A5,B1:B5)",
            10.607253086419753,
        ),
        (
            &["6 7 9 15 21", "20 28 31 38 40"],
            "FORECAST.LINEAR(30,A1:A5,B1:B5)",
            10.607253086419753,
        ),
        // Together with other functions, and with lists in the formula.
        (&[], "SUM(LARGE({3,5,3,5,4},{1,2,3}))", 14.),
        (&[], "MEDIAN({1,2,3})+STDEV.P({1,1,1})", 2.),
        (&[STRENGTH], "ROUND(STDEV.S(A1:A10),2)", 27.46),
    ] {
        let mut s = lists(columns);
        put(&mut s, "H1", &format!("={formula}"));
        let found = value(&s, "H1");
        let mut again = EditSession::from_workbook(reopened(s.workbook()));
        put(&mut again, "G1", "1");
        assert!(
            is_near(&value(&again, "H1"), wanted),
            "after XLSX round trip: {formula}"
        );
        assert!(
            is_near(&found, wanted),
            "{formula}: {found:?}, not {wanted}"
        );
    }
}

#[test]
fn errors_are_those_of_excel() {
    for (columns, formula, wanted) in [
        (&["1 2 3"][..], "LARGE(A1:A3,0)", "#NUM!"),
        (&["1 2 3"], "LARGE(A1:A3,4)", "#NUM!"),
        (&["1 2 3"], "SMALL(B1:B3,1)", "#NUM!"),
        (&["1 2 3"], "RANK(5,A1:A3)", "#N/A"),
        (&["1 2 3"], "MODE(A1:A3)", "#N/A"),
        (&["1 2 3"], "QUARTILE.EXC(A1:A3,-0.5)", "#NUM!"),
        (&["1 2 3"], "LARGE(A1:A3,\"bad\")", "#VALUE!"),
        (
            &["1 2 3"],
            "FORECAST.LINEAR(\"bad\",A1:A3,A1:A3)",
            "#VALUE!",
        ),
        (&["1 2 3"], "TRIMMEAN(A1:A2,1)", "#DIV/0!"),
        (&["1 2 =1/0"], "RANK(1,A1:A3)", "#DIV/0!"),
        (&["1 2 =1/0"], "FREQUENCY(A1:A3,A1:A2)", "#DIV/0!"),
        (&["1 2 =1/0"], "FREQUENCY(A1:A2,A1:A3)", "#DIV/0!"),
        (&[], "SLOPE(A1:A3,B1:B3)", "#N/A"),
        (&[], "AVEDEV(F1:F3)", "#DIV/0!"),
        (&[], "GEOMEAN(F1:F3)", "#DIV/0!"),
        (&[], "HARMEAN(F1:F3)", "#DIV/0!"),
        (&["1 2 3"], "STDEV.S(A1)", "#DIV/0!"),
        (&["1 2 3"], "VAR.P(B1:B3)", "#DIV/0!"),
        (&["1 2 3"], "PERCENTILE.INC(A1:A3,1.1)", "#NUM!"),
        (&["1 2 3"], "PERCENTILE.EXC(A1:A3,0)", "#NUM!"),
        (&["1 2 3"], "PERCENTILE.EXC(A1:A3,0.1)", "#NUM!"),
        (&["1 2 3"], "QUARTILE.INC(A1:A3,5)", "#NUM!"),
        (&["1 2 3"], "PERCENTRANK.INC(A1:A3,2,0)", "#NUM!"),
        (&["1 2 3"], "PERCENTRANK.INC(A1:A3,9)", "#N/A"),
        (&["1 2 0"], "GEOMEAN(A1:A3)", "#NUM!"),
        (&["1 2 0"], "HARMEAN(A1:A3)", "#NUM!"),
        (&["1 2 3"], "TRIMMEAN(A1:A3,-1)", "#NUM!"),
        (&["1 2 3", "4 5"], "CORREL(A1:A3,B1:B2)", "#N/A"),
        (&["1 2 3", "4 4 4"], "CORREL(A1:A3,B1:B3)", "#DIV/0!"),
        (&["1 2 3", "4 4 4"], "SLOPE(A1:A3,B1:B3)", "#DIV/0!"),
        (&["1 2 =1/0"], "STDEV.S(A1:A3)", "#DIV/0!"),
        (&["1 2 =1/0"], "LARGE(A1:A3,1)", "#DIV/0!"),
    ] {
        let found = result(columns, formula);
        assert_eq!(found.to_plain_string(), wanted, "{formula}");
    }
}

#[test]
fn some_fill_more_than_one_cell() {
    let filled = |s: &EditSession, cells: &str, wanted: &[f64]| {
        for (cell, wanted) in cells.split_whitespace().zip(wanted) {
            let found = value(s, cell);
            assert!(is_near(&found, *wanted), "{cell}: {found:?}, not {wanted}");
        }
    };
    let mut s = lists(&["79 85 78 85 50 81 95 88 97", "70 79 89"]);
    put(&mut s, "D1", "=FREQUENCY(A1:A9,B1:B3)");
    filled(&s, "D1 D2 D3 D4", &[1., 2., 4., 2.]);
    assert_eq!(value(&s, "D5"), CellValue::Empty);
    put(&mut s, "F1", "=FREQUENCY(A1:A9,G1:G3)");
    filled(&s, "F1", &[9.]);
    assert_eq!(value(&s, "F2"), CellValue::Empty);
    put(&mut s, "A5", "75");
    filled(&s, "D1 D2 D3 D4", &[0., 3., 4., 2.]);

    let mut s = lists(&["1 2 3 4 3 2 1 2 3 5 6 1"]);
    put(&mut s, "D1", "=MODE.MULT(A1:A12)");
    filled(&s, "D1 D2 D3", &[1., 2., 3.]);
    assert_eq!(value(&s, "D4"), CellValue::Empty);
    put(&mut s, "F1", "=LARGE(A1:A12,{1,2,3})");
    filled(&s, "F1 G1 H1", &[6., 5., 4.]);

    let mut s = lists(&[MONTHS, COSTS, "13 17"]);
    put(&mut s, "D1", "=TREND(B1:B12,A1:A12)");
    let first = [133953.33333333334, 134971.51515151514];
    filled(&s, "D1 D2 D12", &[first[0], first[1], 145153.33333333334]);
    put(&mut s, "E1", "=TREND(B1:B12)");
    filled(&s, "E1 E2", &first);
    put(&mut s, "F1", "=TREND(B1:B12,A1:A12,C1:C2)");
    filled(&s, "F1 F2", &[146171.51515151514, 150244.24242424243]);
    put(&mut s, "H1", "=TREND(B1:B12,A1:A12,13,)");
    filled(&s, "H1", &[146171.51515151514]);
    put(&mut s, "G1", "=TREND(B1:B12,A1:A12,13,FALSE)");
    filled(&s, "G1", &[220615.2]);
}

/// Microsoft does not say what comes of these, or Jadawel does not work them out.
#[test]
fn the_result_of_the_file_stays_where_nobody_knows() {
    for formula in [
        "LARGE(A1:A3,1.5)",
        "LARGE(A1:A3)",
        "CORREL({1E200,-1E200,5},{1,2,3})",
        "SLOPE({1,2,3},{1E200,-1E200,5})",
    ] {
        let mut s = lists(&["1 2 4", "1 2 3", "3 5 4", "3 3 1 1", "1 1 3 3"]);
        put(&mut s, "H1", &format!("={formula}"));
        assert_eq!(shown(&s, "H1"), "#UNKNOWN!", "{formula}");
        let mut wb = s.workbook().clone();
        let cell = Cell {
            value: CellValue::Number(99.),
            formula: Some(formula.into()),
            ..Default::default()
        };
        wb.sheets[0].set_cell(0, 7, cell);
        let mut s = EditSession::from_workbook(wb);
        put(&mut s, "G9", "1");
        assert_eq!(shown(&s, "H1"), "99", "{formula}");
    }
}

#[test]
fn mode_returns_the_first_of_the_tied_numbers() {
    for (list, wanted) in [
        ("3 3 1 1", 3.),
        ("1 1 3 3", 1.),
        ("5 1 3 1 3 2", 1.),
        ("3 1 3 1 3", 3.),
    ] {
        let found = result(&[list], "MODE.SNGL(A1:A9)");
        assert_eq!(found, CellValue::Number(wanted), "{list}");
    }
}

/// What is worked out from a list counts in full, not only its first number.
#[test]
fn a_list_can_be_worked_out_first() {
    let mut s = lists(&["1 2 3 4", "2"]);
    put(&mut s, "D1", "=FREQUENCY(A1:A4*1,B1)");
    assert_eq!(column(&s, "D", 1..=3), ["2", "2", ""]);
    put(&mut s, "A1", "9");
    assert_eq!(column(&s, "D", 1..=3), ["1", "3", ""]);

    let mut s = lists(&["2 2 5 5 7 1"]);
    put(&mut s, "D1", "=MODE.MULT(A1:A6*1)");
    assert_eq!(column(&s, "D", 1..=3), ["2", "5", ""]);

    let mut s = lists(&["-3 -3 -3 4 6 4 6 8 0"]);
    put(&mut s, "D1", "=MODE.MULT(IF(A1:A9>0,A1:A9))");
    assert_eq!(column(&s, "D", 1..=3), ["4", "6", ""]);
}

/// How many different texts a list has, as many workbooks count them.
#[test]
fn different_texts_can_be_counted() {
    let formula = "SUM(--(FREQUENCY(MATCH(A2:A9,A2:A9,0),ROW(A2:A9)-ROW(A2)+1)>0))";
    let list = "title a b a c b a d c";
    assert_eq!(result(&[list], formula), CellValue::Number(4.));

    // In a file, with Ctrl+Shift+Enter and the result that Excel saved.
    let mut wb = lists(&[list]).workbook().clone();
    let cell = Cell {
        value: CellValue::Number(4.),
        formula: Some(formula.into()),
        array_range: Some(at("H1")),
        ..Default::default()
    };
    wb.sheets[0].set_cell(0, 7, cell);
    let mut s = EditSession::from_workbook(reopened(&wb));
    put(&mut s, "G9", "1");
    assert_eq!(shown(&s, "H1"), "4");
    put(&mut s, "A9", "e");
    assert_eq!(shown(&s, "H1"), "5");
}

/// Each of 800 rows asks for the spread of all of them, and for the line through them.
#[test]
fn a_long_column_leaves_time_for_other_formulas() {
    let mut wb = Workbook::new("Grades", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Grades");
    let formula = |text: String| Cell {
        value: CellValue::Number(-9.),
        formula: Some(text.into()),
        ..Default::default()
    };
    for row in 1..=800 {
        let cell = Cell {
            value: CellValue::Number(f64::from(row)),
            ..Default::default()
        };
        sheet.set_cell(row, 0, cell);
        let n = row + 1;
        let texts = [
            format!("(A{n}-AVERAGE(A$2:A$801))/STDEV.S(A$2:A$801)"),
            format!("FORECAST(A{n},A$2:A$801,A$2:A$801)"),
        ];
        for (col, text) in (1..).zip(texts) {
            sheet.set_cell(row, col, formula(text));
        }
    }
    wb.sheets.push(sheet);
    let mut other = Sheet::new("Other");
    other.set_cell(0, 3, formula("C1+1".into()));
    wb.sheets.push(other);
    let mut s = EditSession::from_workbook(wb);
    let report = s.set_cell_input(1, 0, 2, "41").unwrap();
    assert!(!report.timed_out);
    let other = s.workbook().sheets[1].get_cell(0, 3).unwrap();
    assert_eq!(other.value, CellValue::Number(42.));
    let spread = (800_f64 * 801. / 12.).sqrt();
    for (cell, wanted) in [
        ("B2", (1. - 400.5) / spread),
        ("B801", (800. - 400.5) / spread),
        ("C2", 1.),
        ("C801", 800.),
    ] {
        let found = value(&s, cell);
        assert!(is_near(&found, wanted), "{cell}: {found:?}, not {wanted}");
    }
    // The next calculation has the new numbers.
    put(&mut s, "A2", "801");
    assert!(is_near(&value(&s, "B2"), (801. - 401.5) / spread));
}

/// The squares of these are too small for a number. That is no list without a spread.
#[test]
fn very_small_numbers_have_no_wrong_result() {
    for formula in [
        "CORREL(A1:A3,B1:B3)",
        "SLOPE(B1:B3,A1:A3)",
        "STDEV.S(A1:A3)",
        "VAR.P(A1:A3)",
    ] {
        let found = result(&["1E-200 2E-200 4E-200", "1 2 4"], formula);
        assert_eq!(found, CellValue::Error(CellError::Unknown), "{formula}");
    }
    let same = result(&["1E-200 1E-200", "1 2"], "CORREL(A1:A2,B1:B2)");
    assert_eq!(same, CellValue::Error(CellError::Div0));
}

/// Every row asks for the same list, which is only sorted once for each calculation.
#[test]
fn a_column_of_ranks_follows_the_numbers() {
    let mut s = lists(&["10 40 20 30"]);
    for row in 1..=4 {
        put(
            &mut s,
            &format!("B{row}"),
            &format!("=RANK(A{row},A$1:A$4)"),
        );
    }
    assert_eq!(column(&s, "B", 1..=4), ["4", "1", "3", "2"]);
    put(&mut s, "A1", "35");
    assert_eq!(column(&s, "B", 1..=4), ["2", "1", "4", "3"]);
    // The list can have results of formulas.
    put(&mut s, "A4", "=A2*2");
    assert_eq!(column(&s, "B", 1..=4), ["3", "2", "4", "1"]);
    assert!(s.undo());
    assert_eq!(column(&s, "B", 1..=4), ["2", "1", "4", "3"]);
}

#[test]
fn those_that_excel_allows_take_several_sheets() {
    let mut s = lists(&["10"]);
    for (name, input) in [("Jan", "7"), ("Feb", "text"), ("Mar", "4")] {
        let sheet = s.add_sheet(name, false).unwrap();
        s.set_cell_input(sheet, 0, 0, input).unwrap();
    }
    for (formula, wanted) in [
        ("AVERAGEA(Jan:Mar!A1)", 11. / 3.),
        ("MAXA(Jan:Mar!A1)", 7.),
        ("MINA(Jan:Mar!A1)", 0.),
        ("VAR(Jan:Mar!A1)", 4.5),
        ("VARP(Jan:Mar!A1)", 2.25),
        ("STDEVP(Jan:Mar!A1)", 1.5),
    ] {
        put(&mut s, "H1", &format!("={formula}"));
        let found = value(&s, "H1");
        assert!(is_near(&found, wanted), "{formula}: {found:?}");
    }
    put(&mut s, "H1", "=LARGE(Jan:Mar!A1,1)");
    assert_eq!(shown(&s, "H1"), "#UNKNOWN!");
}

#[test]
fn tied_modes_follow_input_order_after_reopening() {
    let mut s = lists(&["3 3 1 1", "1 1 3 3"]);
    put(&mut s, "D1", "=MODE.MULT(A1:B4)");
    assert_eq!(column(&s, "D", 1..=3), ["3", "1", ""]);
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    put(&mut again, "A1", "1");
    assert_eq!(column(&again, "D", 1..=3), ["1", "", ""]);
}

#[test]
fn trend_uses_each_predictor_in_either_orientation() {
    // y = 1 + 2x + 3z on the corners of a unit square.
    let mut s = lists(&["1 3 4 6", "0 1 0 1", "0 0 1 1", "2 3", "3 4"]);
    put(&mut s, "F1", "=TREND(A1:A4,B1:C4,D1:E2)");
    put(
        &mut s,
        "F4",
        "=TREND({1,3,4,6},{0,1,0,1;0,0,1,1},{2,3;3,4})",
    );
    put(&mut s, "F6", "=TREND({2;3;5},{1,0;0,1;1,1},{2,3},FALSE)");
    put(&mut s, "F8", "=TREND(A1:A4,B1:C4)");
    for (cell, expected) in [
        ("F1", 14.),
        ("F2", 19.),
        ("F4", 14.),
        ("G4", 19.),
        ("F6", 13.),
        ("F8", 1.),
        ("F11", 6.),
    ] {
        assert!(
            is_near(&value(&s, cell), expected),
            "{cell}: {:?}",
            value(&s, cell)
        );
    }
    let mut again = EditSession::from_workbook(reopened(s.workbook()));
    put(&mut again, "D1", "5");
    assert!(is_near(&value(&again, "F1"), 20.));
    assert!(is_near(&value(&again, "F2"), 19.));
}

#[test]
fn tails_domains_and_samples() {
    for (formula, expected) in [
        ("NORM.S.DIST(-8,TRUE)", 6.220960574271784e-16),
        ("NORM.S.INV(1E-12)", -7.034483825301131),
        ("T.INV.2T(0.05,10)", 2.228138851986275),
        ("CHISQ.DIST.RT(100,2)", 1.928749847963918e-22),
        ("F.INV.RT(0.05,5,10)", 3.325834530413011),
        ("BETA.INV(0.25,2,1,2,6)", 4.),
        ("GAMMA.INV(0.5,1,3)", 2.079441541679836),
        ("BINOM.DIST(0,20,0,FALSE)", 1.),
        ("POISSON.DIST(0,0,TRUE)", 1.),
        ("WEIBULL.DIST(0,1,2,FALSE)", 0.5),
        ("T.TEST(A1:A3,B1:B3,2,2)", 0.2878641347266908),
        ("Z.TEST(A1:A3,2)", 0.5),
    ] {
        let found = result(&["1 2 3", "2 3 4"], formula);
        assert!(
            matches!(found,CellValue::Number(x) if (x-expected).abs()<1e-10*expected.abs()),
            "{formula} {found:?}"
        );
    }
    for formula in [
        "NORM.S.INV(0)",
        "NORMINV(1,0,1)",
        "BINOM.DIST(5,4,0.5,1)",
        "GAMMA(-2)",
        "F.INV.RT(0,1,1)",
    ] {
        assert_eq!(
            result(&[], formula),
            CellValue::Error(CellError::Num),
            "{formula}"
        );
    }
}

#[test]
fn distributions_keep_recalculating_after_save() {
    let s = session(&[
        ("A1", "0"),
        ("B1", "=NORM.S.DIST(A1,TRUE)"),
        ("C1", "=NORMSDIST(A1)"),
    ]);
    for (file, bytes) in [
        ("copy.xlsx", jadawel_core::write_xlsx(s.workbook()).unwrap()),
        ("copy.ods", jadawel_core::write_ods(s.workbook()).unwrap()),
    ] {
        let book = jadawel_core::parse_bytes(&bytes, Some(file), &Default::default()).unwrap();
        let mut copy = EditSession::from_workbook(book);
        put(&mut copy, "A1", "1");
        for cell in ["B1", "C1"] {
            assert!(
                is_near(&value(&copy, cell), 0.8413447460685429),
                "{file} {cell}"
            );
        }
    }
}

#[test]
fn regression_spills_coefficients_and_predictions() {
    let s = session(&[
        ("A1", "=LINEST({3,5,7})"),
        ("A3", "=LOGEST({2,4,8})"),
        ("A5", "=GROWTH({2,4,8},,{4,5})"),
    ]);
    for (cell, n) in [
        ("A1", 2.),
        ("B1", 1.),
        ("A3", 2.),
        ("B3", 1.),
        ("A5", 16.),
        ("B5", 32.),
    ] {
        assert!(is_near(&value(&s, cell), n), "{cell}");
    }
}

#[test]
fn seasonal_forecasts_sort_fill_and_aggregate_the_timeline() {
    for (formula, expected) in [
        ("FORECAST.ETS.SEASONALITY({2,5,2,5,2,5},{1,2,3,4,5,6})", 2.),
        ("FORECAST.ETS(7,{2,5,2,5,2,5},{1,2,3,4,5,6},2)", 2.),
        ("FORECAST.ETS(5,{8,2,6},{4,1,3},0)", 10.),
        ("FORECAST.ETS(5,{2,1,3,6,8},{1,2,2,3,4},0,1,7)", 10.),
        ("FORECAST.ETS.STAT({1,2,3},{2,4,6},8)", 2.),
        ("FORECAST.ETS.CONFINT(4,{1,2,3},{1,2,3},0.95,0)", 0.),
    ] {
        assert!(is_near(&result(&[], formula), expected), "{formula}");
    }
    assert_eq!(
        result(&[], "FORECAST.ETS(9,{1,2,3},{1,2,8},0)"),
        CellValue::Error(CellError::Num)
    );
}

#[test]
fn multiple_regression_returns_coefficients_in_reverse_predictor_order() {
    let s = session(&[("A1", "=LINEST({1;3;4;6},{0,0;1,0;0,1;1,1},TRUE,TRUE)")]);
    for (cell, wanted) in [
        ("A1", 3.),
        ("B1", 2.),
        ("C1", 1.),
        ("A3", 1.),
        ("B4", 1.),
        ("A5", 13.),
    ] {
        assert!(is_near(&value(&s, cell), wanted), "{cell}");
    }
    assert_eq!(value(&s, "C5"), CellValue::Error(CellError::Na));
}
