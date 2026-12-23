//! `SUMIFS`, `COUNTIFS`, `AVERAGEIFS`, `MAXIFS` and `MINIFS`.
use jadawel_core::formula::{evaluate_formula_str, recalculate_workbook, EvalLimits};
use jadawel_core::model::{Cell, CellError, CellValue, Workbook};
use jadawel_core::EditSession;
use std::time::Duration;

fn session(rows: &[&[&str]]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            if !text.is_empty() {
                s.set_cell_input(0, r as u32, c as u32, text).unwrap();
            }
        }
    }
    s
}

fn value(book: &Workbook, formula: &str) -> CellValue {
    evaluate_formula_str(book, 0, 60, 60, formula, &EvalLimits::default())
}

fn check(s: &EditSession, cases: &[(&str, f64)]) {
    for (formula, expected) in cases {
        assert_eq!(
            value(s.workbook(), formula),
            CellValue::Number(*expected),
            "{formula}"
        );
    }
}

/// The table on the page of `SUMIFS` on support.microsoft.com.
fn fruit() -> EditSession {
    session(&[
        &["Quantity Sold", "Product", "Salesperson"],
        &["5", "Apples", "Tom"],
        &["4", "Apples", "Sarah"],
        &["15", "Artichokes", "Tom"],
        &["3", "Artichokes", "Sarah"],
        &["22", "Bananas", "Tom"],
        &["12", "Bananas", "Sarah"],
        &["10", "Carrots", "Tom"],
        &["33", "Carrots", "Sarah"],
    ])
}

#[test]
fn the_examples_of_the_documentation_have_their_results() {
    check(
        &fruit(),
        &[
            ("SUMIFS(A2:A9,B2:B9,\"=A*\",C2:C9,\"Tom\")", 20.),
            ("SUMIFS(A2:A9,B2:B9,\"<>Bananas\",C2:C9,\"Tom\")", 30.),
        ],
    );
    // The first table on the page of `MAXIFS`, and the same with `MINIFS`.
    let grades = session(&[
        &["Grade", "Weight"],
        &["89", "1"],
        &["93", "2"],
        &["96", "2"],
        &["85", "3"],
        &["91", "1"],
        &["88", "1"],
    ]);
    check(
        &grades,
        &[
            ("MAXIFS(A2:A7,B2:B7,1)", 91.),
            ("MINIFS(A2:A7,B2:B7,1)", 88.),
            ("MAXIFS(A2:A7,B2:B7,9)", 0.),
        ],
    );
    // "All of the ranges have to be of the same size": the page has this one as well.
    assert_eq!(
        value(grades.workbook(), "MAXIFS(A2:A7,B2:B6,1)"),
        CellValue::Error(CellError::Value)
    );
}

#[test]
fn all_conditions_have_to_be_true() {
    check(
        &fruit(),
        &[
            ("COUNTIFS(B2:B9,\"apples\",C2:C9,\"TOM\")", 1.),
            ("COUNTIFS(A2:A9,\">=4\",A2:A9,\"<=12\")", 4.),
            ("COUNTIFS(A2:A9,\">4\",A2:A9,\"<12\")", 2.),
            ("COUNTIFS(A2:A9,\">12\",A2:A9,\"<4\")", 0.),
            ("COUNTIFS(B2:B9,\"?a*\",A2:A9,\">\"&A2)", 4.),
            ("AVERAGEIFS(A2:A9,C2:C9,\"Tom\")", 13.),
            ("AVERAGEIFS(A:A,B:B,\"Bananas\")", 17.),
            ("SUMIFS(A:A,C:C,\"Sarah\",A:A,\">10\")", 45.),
            (
                "SUMPRODUCT(SUMIFS(A2:A9,B2:B9,{\"Apples\",\"Carrots\"}))",
                52.,
            ),
        ],
    );
    let none = value(fruit().workbook(), "AVERAGEIFS(A2:A9,C2:C9,\"Ali\")");
    assert_eq!(none, CellValue::Error(CellError::Div0));
}

/// The rules on the pages of `COUNTIFS` and `COUNTIF`: a blank cell as a condition is 0,
/// and `"="` finds cells with nothing in them.
#[test]
fn blank_cells_can_be_asked_for() {
    let s = session(&[
        &["1", "x", ""],
        &["2", "", ""],
        &["4", "0", ""],
        &["8", "=\"\"", ""],
        &["16", "y", ""],
        &["", "", ""],
        &["32", "", ""],
    ]);
    check(
        &s,
        &[
            ("SUMIFS(A1:A7,B1:B7,\"=\")", 34.),
            ("SUMIFS(A1:A7,B1:B7,\"\")", 42.),
            ("SUMIFS(A1:A7,B1:B7,\"<>\")", 29.),
            ("SUMIFS(A1:A7,B1:B7,\"<>x\")", 62.),
            ("SUMIFS(A1:A7,B1:B7,C1)", 4.),
            ("COUNTIFS(B1:B7,\"=\")", 3.),
            ("COUNTIFS(B1:B7,\"=\",A1:A7,\"=\")", 1.),
            ("COUNTIFS(B1:B7,\"=\",A1:A7,\"<>\")", 2.),
            ("COUNTIFS(B:B,\"<>x\")", 1_048_575.),
            ("COUNTIFS(A1:A7,\">1\",B1:B7,\"=\")", 2.),
        ],
    );
}

#[test]
fn arabic_text_is_found() {
    let s = session(&[
        &["فرع الرياض", "تين", "10"],
        &["فرع جدة", "تين", "20"],
        &["فرع الرياض", "تمر", "40"],
        &["فرع الرياض", "٥", "80"],
    ]);
    check(
        &s,
        &[
            ("SUMIFS(C1:C4,A1:A4,\"فرع الرياض\",B1:B4,\"تين\")", 10.),
            ("SUMIFS(C1:C4,A1:A4,\"*الرياض\")", 130.),
            ("COUNTIFS(A1:A4,\"فرع *\",B1:B4,\"ت*\")", 3.),
            ("SUMIFS(C1:C4,B1:B4,\"٥\")", 80.),
        ],
    );
}

#[test]
fn dates_and_percentages_can_be_written_as_text() {
    let s = session(&[
        &["=DATE(2026,11,30)", "1", "0.1"],
        &["=DATE(2026,12,1)", "2", "0.5"],
        &["=DATE(2026,12,31)", "4", "0.9"],
        &["=DATE(2027,1,1)", "8", "1"],
    ]);
    check(
        &s,
        &[
            (
                "SUMIFS(B1:B4,A1:A4,\">=2026-12-01\",A1:A4,\"<2027-01-01\")",
                6.,
            ),
            (
                "SUMIFS(B1:B4,A1:A4,\">=\"&DATE(2026,12,1),A1:A4,\"<=\"&EOMONTH(A2,0))",
                6.,
            ),
            ("SUMIFS(B1:B4,C1:C4,\">=50%\")", 14.),
        ],
    );
}

#[test]
fn an_error_counts_only_where_the_conditions_are_true() {
    let s = session(&[&["=1/0", "x"], &["2", "y"], &["3", "y"]]);
    check(&s, &[("SUMIFS(A1:A3,B1:B3,\"y\")", 5.)]);
    let error = value(s.workbook(), "SUMIFS(A1:A3,B1:B3,\"x\")");
    assert_eq!(error, CellValue::Error(CellError::Div0));
}

/// Where no source says what Excel does, a file keeps what Excel had worked out.
#[test]
fn a_result_that_is_not_sure_is_left() {
    let s = session(&[
        &["TRUE", "x", "5", "1/2/2026"],
        &["2", "y", "٥", "z"],
        &["3", "y", "7", "z"],
    ]);
    for (formula, left) in [
        ("SUMIFS(A1:A3,B1:B3,\"x\")", true),
        ("SUMIFS(A1:A3,B1:B3,\"y\")", false),
        ("SUMIFS(A1:A3,B1:B3,#N/A)", true),
        ("SUMIFS(A1:A3,C1:C3,5)", true),
        ("SUMIFS(A1:A3,C1:C3,7)", false),
        ("SUMIFS(A1:A3,C1:C3,\"٥\")", true),
        ("SUMIFS(A1:A3,D1:D3,\"1/2/2026\")", true),
        ("SUMIFS(A1:A3,D1:D3,\"z\")", false),
        ("SUMIFS(A1:A3,B1:B3,\"050-123-4567\")", false),
    ] {
        let mut book = s.workbook().clone();
        book.sheets[0].set_cell(
            9,
            9,
            Cell {
                value: CellValue::Number(-7.5),
                formula: Some(formula.into()),
                ..Cell::default()
            },
        );
        recalculate_workbook(&mut book, &EvalLimits::default()).unwrap();
        let value = &book.sheets[0].get_cell(9, 9).unwrap().value;
        assert_eq!(*value == CellValue::Number(-7.5), left, "{formula}");
    }
}

#[test]
fn a_formula_takes_127_conditions() {
    let s = fruit();
    let formula = |count: usize| format!("SUMIFS(A2:A9{})", ",C2:C9,\"Tom\"".repeat(count));
    check(&s, &[(&formula(127), 52.)]);
    let error = value(s.workbook(), &formula(128));
    assert_eq!(error, CellValue::Error(CellError::Value));
}

#[test]
fn a_change_reaches_the_formula() {
    let mut s = fruit();
    s.set_cell_input(0, 0, 5, "=SUMIFS(A:A,B:B,\"Apples\")")
        .unwrap();
    s.set_cell_input(0, 1, 5, "=SUMIFS(A:A,B:B,\"Bananas\")")
        .unwrap();
    s.set_cell_input(0, 1, 1, "Bananas").unwrap();
    let book = s.workbook();
    let text = |row| book.sheets[0].formatted_cell_text(row, 5, book);
    assert_eq!((text(0), text(1)), ("4".into(), "39".into()));
}

#[test]
fn thousands_of_formulas_share_a_hundred_thousand_rows() {
    const ROWS: u32 = 100_000;
    const FORMULAS: u32 = 5_000;
    let mut book = EditSession::new_blank(false).workbook().clone();
    let sheet = &mut book.sheets[0];
    let cell = |value| Cell {
        value,
        ..Cell::default()
    };
    for row in 0..ROWS {
        sheet.set_cell(row, 0, cell(CellValue::Number(f64::from(row % 7))));
        sheet.set_cell(row, 1, cell(CellValue::text(format!("item {}", row % 500))));
        sheet.set_cell(
            row,
            2,
            cell(CellValue::Number(f64::from(46_000 + row / 300))),
        );
    }
    for row in 0..FORMULAS {
        let formula = format!(
            "SUMIFS(A:A,B:B,\"item {}\",C:C,\">={}\",C:C,\"<{}\")",
            row % 500,
            46_000 + row % 12 * 30,
            46_030 + row % 12 * 30,
        );
        let formula = Cell {
            formula: Some(formula.into()),
            ..Cell::default()
        };
        sheet.set_cell(row, 5, formula);
    }
    // The time depends on the machine, the number of steps does not.
    let limits = EvalLimits {
        max_duration: Duration::from_secs(120),
        ..EvalLimits::default()
    };
    let report = recalculate_workbook(&mut book, &limits).unwrap();
    assert!(!report.timed_out, "{} steps", report.steps_used);
    assert_eq!(report.unsupported_cells, 0);
    let expected: u32 = (0..ROWS)
        .filter(|row| row % 500 == 13 && (30..60).contains(&(row / 300)))
        .map(|row| row % 7)
        .sum();
    let value = &book.sheets[0].get_cell(13, 5).unwrap().value;
    assert_eq!(*value, CellValue::Number(f64::from(expected)));
}
