//! `SUMIFS`, `COUNTIFS`, `AVERAGEIFS`, `MAXIFS` and `MINIFS`.
use jadawel_core::formula::{evaluate_formula_str, recalculate_workbook, EvalLimits};
use jadawel_core::model::{Cell, CellError, CellValue, RichTextRun, Workbook};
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
        &["فرع الرياض", "'٥", "80"],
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

/// Whether the number that a file has for a formula stays.
fn is_left(book: &Workbook, formula: &str) -> bool {
    let mut book = book.clone();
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
    book.sheets[0].get_cell(9, 9).unwrap().value == CellValue::Number(-7.5)
}

/// Where no source says what Excel does, a file keeps what Excel had worked out.
#[test]
fn a_result_that_is_not_sure_is_left() {
    let s = session(&[
        &["TRUE", "x", "5", "1/2/2026"],
        &["2", "y", "'٥", "z"],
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
        assert_eq!(is_left(s.workbook(), formula), left, "{formula}");
    }
}

/// What is typed in a cell is read in more ways than a condition in a formula is.
#[test]
fn typing_numbers_in_arabic_digits_does_not_change_conditions() {
    let s = session(&[&["1", "٥"], &["2", "'٥"], &["4", "7"]]);
    let number = &s.workbook().sheets[0].get_cell(0, 1).unwrap().value;
    assert_eq!(*number, CellValue::Number(5.));
    check(
        &s,
        &[
            ("SUMIFS(A2:A3,B2:B3,\"٥\")", 2.),
            ("SUMIFS(A3:A3,B3:B3,\"٥\")", 0.),
        ],
    );
    // Whether Excel finds the number is not known, so no sum is made up.
    assert!(is_left(s.workbook(), "SUMIFS(A1:A3,B1:B3,\"٥\")"));
}

/// Excel finds a date that was typed as text, so a sum without it would be wrong.
#[test]
fn dates_stored_as_text_are_not_passed_over() {
    let mut book = EditSession::new_blank(false).workbook().clone();
    let texts = [
        "2026-12-01",
        "2026-12-02",
        "item 5",
        "050-123-4567",
        "1/12/2026",
        "1 décembre 2026",
        "50%",
    ];
    for (row, text) in texts.iter().enumerate() {
        for (col, value) in [CellValue::text(*text), CellValue::Number(5.)]
            .into_iter()
            .enumerate()
        {
            let cell = Cell {
                value,
                ..Cell::default()
            };
            book.sheets[0].set_cell(row as u32, col as u32, cell);
        }
    }
    for (rows, asked, left) in [
        ((1, 1), "DATE(2026,12,1)", true),
        ((1, 1), "\"2026-12-1\"", true),
        ((1, 1), "\"<>\"&DATE(2026,12,1)", true),
        // Another day, and texts that are no dates in any country.
        ((2, 4), "DATE(2026,12,1)", false),
        ((2, 4), "\"<>\"&DATE(2026,12,1)", false),
        // The first or the twelfth month.
        ((5, 5), "DATE(2026,12,1)", true),
        ((6, 6), "DATE(2026,12,1)", true),
        ((7, 7), "0.5", true),
        ((7, 7), "0.6", false),
        ((1, 7), "\"item 5\"", false),
    ] {
        let (r1, r2) = rows;
        let formula = format!("SUMIFS(B{r1}:B{r2},A{r1}:A{r2},{asked})");
        assert_eq!(is_left(&book, &formula), left, "{formula}");
    }
}

#[test]
fn a_number_in_formatted_text_is_found() {
    let mut book = session(&[&["", "7"], &["5", "8"]]).workbook().clone();
    let run = RichTextRun {
        text: "5".into(),
        font: None,
    };
    let cell = Cell {
        value: CellValue::RichText([run].into()),
        ..Cell::default()
    };
    book.sheets[0].set_cell(0, 0, cell);
    for (formula, expected) in [
        ("SUMIFS(B1:B2,A1:A2,5)", 15.),
        ("COUNTIFS(A1:A2,\"5\")", 2.),
        ("COUNTIF(A1:A2,5)", 2.),
    ] {
        assert_eq!(
            value(&book, formula),
            CellValue::Number(expected),
            "{formula}"
        );
    }
}

/// Ranges that share a column in any order, against the same ranges asked for alone.
#[test]
fn ranges_that_overlap_have_the_same_results() {
    let mut book = EditSession::new_blank(false).workbook().clone();
    for row in 0..60_u32 {
        let value = match row % 5 {
            0 => continue,
            1 => CellValue::text(format!("item {}", row % 3)),
            _ => CellValue::Number(f64::from(row % 7) - 3.),
        };
        let cell = Cell {
            value,
            ..Cell::default()
        };
        book.sheets[0].set_cell(row, 0, cell);
    }
    let mut formulas = Vec::new();
    for step in 0..40_u32 {
        // Back and forth, with gaps that are closed later.
        let first = step * 17 % 50 + 1;
        let last = first + step * 7 % 10;
        for asked in [
            "\">0\"",
            "\"item 1\"",
            "-2",
            "\"<>item 2\"",
            "\"i*\"",
            "\"\"",
        ] {
            formulas.push(format!("COUNTIFS(A{first}:A{last},{asked})"));
        }
    }
    let alone: Vec<_> = formulas.iter().map(|f| value(&book, f)).collect();
    for (row, formula) in formulas.iter().enumerate() {
        let cell = Cell {
            formula: Some(formula.as_str().into()),
            ..Cell::default()
        };
        book.sheets[0].set_cell(row as u32, 5, cell);
    }
    recalculate_workbook(&mut book, &EvalLimits::default()).unwrap();
    for (row, formula) in formulas.iter().enumerate() {
        let found = &book.sheets[0].get_cell(row as u32, 5).unwrap().value;
        assert_eq!(*found, alone[row], "{formula}");
    }
}

/// Each formula reads the results of those above it, which are not there from the start.
#[test]
fn a_running_count_can_read_its_own_column() {
    let mut s = session(&[&["2"], &["3"], &["2"], &["2"]]);
    for row in 0..4 {
        let formula = format!(
            "=COUNTIFS(A$1:A{0},A{0})+SUMIFS(B$1:B{0},B$1:B{0},\">9\")",
            row + 1
        );
        s.set_cell_input(0, row, 2, &formula).unwrap();
        let above = match row {
            0 => "10".to_owned(),
            _ => format!("=C{row}"),
        };
        s.set_cell_input(0, row, 1, &above).unwrap();
    }
    let book = s.workbook();
    let text = |row| book.sheets[0].formatted_cell_text(row, 2, book);
    let texts: Vec<_> = (0..4).map(text).collect();
    assert_eq!(texts, ["11", "22", "45", "91"]);
}

#[test]
fn a_running_count_leaves_time_for_other_formulas() {
    const ROWS: u32 = 5_000;
    let mut book = EditSession::new_blank(false).workbook().clone();
    for row in 0..ROWS {
        let text = Cell {
            value: CellValue::text(format!("item {}", row % 500)),
            ..Cell::default()
        };
        book.sheets[0].set_cell(row, 0, text);
        let count = Cell {
            formula: Some(format!("COUNTIFS(A$1:A{0},A{0})", row + 1).into()),
            ..Cell::default()
        };
        book.sheets[0].set_cell(row, 1, count);
    }
    let limits = EvalLimits {
        max_duration: Duration::from_secs(120),
        ..EvalLimits::default()
    };
    let report = recalculate_workbook(&mut book, &limits).unwrap();
    assert!(!report.timed_out, "{} steps", report.steps_used);
    assert!(report.steps_used < 250_000, "{} steps", report.steps_used);
    let last = &book.sheets[0].get_cell(ROWS - 1, 1).unwrap().value;
    assert_eq!(*last, CellValue::Number(10.));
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

/// Whether Excel reads the name of a month depends on the language of the computer.
#[test]
fn month_names_in_conditions_keep_the_result() {
    let days = session(&[
        &["=DATE(2016,1,1)", "5"],
        &["=DATE(2026,1,1)", "5"],
        &["=DATE(2026,1,5)", "5"],
        &["2016", "5"],
    ]);
    for (asked, left) in [
        ("januar 2016", true),
        ("<>januar 2016", true),
        ("1-janv-26", true),
        ("1 janvier 2026 10:00", true),
        ("2026年1月5日", true),
        // A month that is known in Morocco is never sure.
        ("٥ غشت ٢٠٢٦", true),
        (">=januar 2016", true),
        // No such day is there, or it is no date.
        ("januar 2017", false),
        ("2 janvier 2026", false),
        ("item 9", false),
        ("*januar 2016", false),
        ("part 12345", false),
    ] {
        let formula = format!("SUMIFS(B1:B4,A1:A4,\"{asked}\")");
        assert_eq!(is_left(days.workbook(), &formula), left, "{formula}");
    }
    let texts = session(&[
        &["januar 2016", "5"],
        &["item 5", "5"],
        &["1-janv-26", "5"],
        &["1 janvier 2026 10:00", "5"],
        &["2026年1月5日", "5"],
    ]);
    for (row, asked, left) in [
        (1, "DATE(2016,1,1)", true),
        (1, "\"<>\"&DATE(2016,1,1)", true),
        (1, "DATE(2016,1,2)", false),
        (1, "2016", false),
        (2, "\"item 5\"", false),
        (2, "DATE(2016,1,1)", false),
        (2, "5", false),
        (3, "DATE(2026,1,1)", true),
        (3, "DATE(2025,1,1)", false),
        (4, "DATE(2026,1,1)+10/24", true),
        (5, "DATE(2026,1,5)", true),
        (5, "DATE(2026,2,5)", false),
    ] {
        let formula = format!("SUMIFS(B{row}:B{row},A{row}:A{row},{asked})");
        assert_eq!(is_left(texts.workbook(), &formula), left, "{formula}");
    }
    let mut old = EditSession::new_blank(false).workbook().clone();
    old.date_1904 = true;
    for (row, value) in [CellValue::text("5 januar 2026"), CellValue::Number(5.)]
        .into_iter()
        .enumerate()
    {
        let cell = Cell {
            value,
            ..Cell::default()
        };
        old.sheets[0].set_cell(0, row as u32, cell);
    }
    assert!(is_left(&old, "SUMIFS(B1:B1,A1:A1,DATE(2026,1,5))"));
    assert!(!is_left(&old, "SUMIFS(B1:B1,A1:A1,DATE(2026,1,6))"));
}

fn long_enough() -> EvalLimits {
    // The time depends on the machine, the number of steps does not.
    EvalLimits {
        max_duration: Duration::from_secs(120),
        ..EvalLimits::default()
    }
}

fn formula(text: String) -> Cell {
    Cell {
        formula: Some(text.into()),
        ..Cell::default()
    }
}

#[test]
fn a_column_that_is_too_long_is_read_once() {
    let mut book = EditSession::new_blank(false).workbook().clone();
    let sheet = &mut book.sheets[0];
    for row in 0..200_001_u32 {
        let cell = Cell {
            value: CellValue::Number(1.),
            ..Cell::default()
        };
        sheet.set_cell(row, 0, cell);
    }
    for row in 0..60_u32 {
        sheet.set_cell(row, 3, formula(format!("COUNTIFS(A:A,{row})")));
    }
    // A part of it is not too long.
    sheet.set_cell(60, 3, formula("COUNTIFS(A1:A1000,1)".into()));
    let report = recalculate_workbook(&mut book, &long_enough()).unwrap();
    assert!(!report.timed_out, "{} steps", report.steps_used);
    let last = &book.sheets[0].get_cell(60, 3).unwrap().value;
    assert_eq!(*last, CellValue::Number(1_000.));
}

#[test]
fn ranks_and_counts_of_one_text_are_fast() {
    const ROWS: u32 = 10_000;
    let mut book = EditSession::new_blank(false).workbook().clone();
    let sheet = &mut book.sheets[0];
    for row in 0..ROWS {
        let number = Cell {
            value: CellValue::Number(f64::from(row * 7_919 % ROWS)),
            ..Cell::default()
        };
        sheet.set_cell(row, 0, number);
        let text = Cell {
            value: CellValue::text("Riyadh"),
            ..Cell::default()
        };
        sheet.set_cell(row, 1, text);
        let n = row + 1;
        sheet.set_cell(row, 3, formula(format!("COUNTIFS(A:A,\">\"&A{n})+1")));
        if row < ROWS / 2 {
            sheet.set_cell(row, 4, formula(format!("COUNTIFS(B$1:B{n},B{n})")));
        }
    }
    let report = recalculate_workbook(&mut book, &long_enough()).unwrap();
    assert!(!report.timed_out, "{} steps", report.steps_used);
    for row in [0, 1, 77, ROWS - 1] {
        let value = |col| book.sheets[0].get_cell(row, col).unwrap().value.clone();
        let rank = f64::from(ROWS - row * 7_919 % ROWS);
        assert_eq!(value(3), CellValue::Number(rank), "{row}");
    }
    let last = &book.sheets[0].get_cell(ROWS / 2 - 1, 4).unwrap().value;
    assert_eq!(*last, CellValue::Number(f64::from(ROWS / 2)));
}

/// The short way against the general one, with two conditions.
#[test]
fn a_count_by_size_leaves_out_text_and_blank_cells() {
    let mut book = session(&[&["3"], &["1"], &["x"], &["3"], &[""], &["TRUE"], &["-2"]])
        .workbook()
        .clone();
    let text = Cell {
        value: CellValue::text("9"),
        ..Cell::default()
    };
    book.sheets[0].set_cell(7, 0, text);
    for op in [">", ">=", "<", "<="] {
        for n in ["-3", "-2", "1", "2", "3", "4"] {
            let short = format!("COUNTIFS(A1:A8,\"{op}{n}\")");
            let general = format!("COUNTIFS(A1:A8,\"{op}{n}\",A1:A8,\"<>none\")");
            assert_eq!(value(&book, &short), value(&book, &general), "{short}");
        }
    }
    check(
        &session(&[&["3"], &["1"], &["3"]]),
        &[
            ("COUNTIFS(A:A,\">=3\")", 2.),
            ("COUNTIFS(A:A,\"<3\")", 1.),
            ("COUNTIFS(A2:A3,\">1\")", 1.),
        ],
    );
}

#[test]
fn a_condition_that_is_not_known_keeps_the_result() {
    let s = session(&[&["3"], &["1"]]);
    let typed = |formula: &str| {
        let mut s = EditSession::from_workbook(s.workbook().clone());
        s.set_cell_input(0, 9, 9, &format!("={formula}")).unwrap();
        s.workbook().sheets[0].get_cell(9, 9).unwrap().value.clone()
    };
    for (formula, number) in [
        // No cell has 5000 in it, and it is a day in September 1913.
        ("SUMPRODUCT(COUNTIFS(A1:A2,INDEX(ROW(A:A),5000)))", 0.),
        ("SUMPRODUCT(MONTH(INDEX(ROW(A:A),5000)))", 9.),
    ] {
        // Without Ctrl+Shift+Enter in the file it is not certain what an older Excel does.
        assert!(is_left(s.workbook(), formula), "{formula}");
        assert_eq!(typed(formula), CellValue::Number(number), "{formula}");
        let open = formula.replace("ROW(A:A)", "MOD(ROW(A:A),999999)");
        assert!(is_left(s.workbook(), &open), "{open}");
        assert_eq!(typed(&open), CellValue::Error(CellError::Unknown), "{open}");
    }
}

/// Codes such as these are no dates, although `10:00 p` is a time.
#[test]
fn codes_with_a_letter_are_only_text() {
    let s = session(&[&["P1", "5"], &["A4", "5"], &["E-12", "5"], &["7", "5"]]);
    for (asked, sum) in [
        ("\"P1\"", 5.),
        ("\"A4\"", 5.),
        ("\"E-12\"", 5.),
        ("\"<>P1\"", 15.),
        ("7", 5.),
    ] {
        let formula = format!("SUMIFS(B1:B4,A1:A4,{asked})");
        check(&s, &[(&formula, sum)]);
        assert!(!is_left(s.workbook(), &formula), "{formula}");
    }
    let times = session(&[&["=TIME(22,0,0)", "5"], &["7", "5"]]);
    for asked in ["10:00 p", "10 a", "10 م", "1/2/2026 10:00 a"] {
        let formula = format!("SUMIFS(B1:B2,A1:A2,\"{asked}\")");
        assert!(is_left(times.workbook(), &formula), "{formula}");
    }
}

#[test]
fn a_number_beside_a_month_is_its_day_or_year() {
    // 15 March 2023, 5 May 2026 and 1 May 1932.
    let s = session(&[
        &["45000", "5"],
        &["=DATE(2026,5,5)", "5"],
        &["=DATE(1932,5,1)", "5"],
    ]);
    for (row, asked, left) in [
        (1, "Room 3", false),
        (1, "Room 23", false),
        (1, "Room 15", true),
        (1, "may 5", false),
        (2, "may 5", true),
        (2, "5 مايو", true),
        (2, "<>may 5", true),
        (2, "may 6", false),
        (2, "may 5 10:00 pm", true),
        (3, "may 32", true),
        (3, "may 1932", true),
        (3, "may 1933", false),
    ] {
        let formula = format!("SUMIFS(B{row}:B{row},A{row}:A{row},\"{asked}\")");
        assert_eq!(is_left(s.workbook(), &formula), left, "{formula}");
    }
    let texts = session(&[&["may 5", "5"], &["Room 3", "5"]]);
    for (row, asked, left) in [
        (1, "DATE(2026,5,5)", true),
        (1, "DATE(2026,5,6)", false),
        (1, "7", false),
        (2, "45000", false),
    ] {
        let formula = format!("SUMIFS(B{row}:B{row},A{row}:A{row},{asked})");
        assert_eq!(is_left(texts.workbook(), &formula), left, "{formula}");
    }
}

/// Excel may find a day that another cell says in another way.
#[test]
fn a_day_can_be_written_in_two_ways() {
    let s = session(&[&["May 5"], &["5 May"], &["May 6"], &["item 5"], &["x"]]);
    let mut book = s.workbook().clone();
    let cell = Cell {
        value: CellValue::text("2026-05-07"),
        ..Cell::default()
    };
    book.sheets[0].set_cell(5, 0, cell);
    for (rows, asked, left) in [
        ("A1:A2", "May 5", true),
        ("A1:A2", "<>May 5", true),
        ("A1:A1", "May 5", false),
        ("A3:A5", "May 6", false),
        ("A5:A5", "May 7", false),
        ("A5:A6", "May 7", true),
        ("A5:A6", "May 8", false),
        ("A5:A5", ">May 7", true),
        ("A3:A5", "item 5", false),
    ] {
        let formula = format!("COUNTIFS({rows},\"{asked}\")");
        assert_eq!(is_left(&book, &formula), left, "{formula}");
    }
}

#[test]
fn a_word_for_no_number_is_not_equal_to_numbers() {
    let mut book = session(&[&["", "", "10"], &["y", "5", "20"]])
        .workbook()
        .clone();
    for (col, text) in [(0, "x"), (1, "INF")] {
        let cell = Cell {
            value: CellValue::text(text),
            ..Cell::default()
        };
        book.sheets[0].set_cell(0, col, cell);
    }
    let run = RichTextRun {
        text: "INF".into(),
        font: None,
    };
    let rich = Cell {
        value: CellValue::RichText([run].into()),
        ..Cell::default()
    };
    book.sheets[0].set_cell(0, 3, rich);
    for (formula, expected) in [
        ("COUNTIFS(B1:B1,\"<>0\")", 1.),
        ("COUNTIF(B1:B1,5)", 0.),
        ("COUNTIF(D1:D1,5)", 0.),
        ("COUNTIF(D1:D1,\"<>0\")", 1.),
        ("SUMIFS(C1:C2,A1:A2,\"x\",B1:B2,5)", 0.),
    ] {
        assert_eq!(
            value(&book, formula),
            CellValue::Number(expected),
            "{formula}"
        );
    }
}

#[test]
fn running_ranks_share_sorted_runs() {
    const ROWS: u32 = 10_000;
    for name in ["COUNTIFS", "COUNTIF"] {
        let mut book = EditSession::new_blank(false).workbook().clone();
        let sheet = &mut book.sheets[0];
        for row in 0..ROWS {
            sheet.set_cell(
                row,
                0,
                Cell {
                    value: CellValue::Number(f64::from(ROWS - row)),
                    ..Cell::default()
                },
            );
            let col = 1;
            sheet.set_cell(
                row,
                col,
                formula(format!("{name}(A$1:A{0},\">\"&A{0})", row + 1)),
            );
        }
        let report = recalculate_workbook(&mut book, &long_enough()).unwrap();
        assert!(
            !report.timed_out && report.steps_used < 250_000,
            "{} steps",
            report.steps_used
        );
        for row in 0..ROWS {
            let col = 1;
            assert_eq!(
                book.sheets[0].get_cell(row, col).unwrap().value,
                CellValue::Number(f64::from(row))
            );
        }
    }
}
