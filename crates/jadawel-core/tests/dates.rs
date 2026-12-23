//! Date and time functions, against results that are written down somewhere.
use jadawel_core::formula::{evaluate_formula_str, recalculate_workbook, EvalLimits};
use jadawel_core::model::{Cell, CellError, CellValue, Workbook};
use jadawel_core::EditSession;

fn book() -> Workbook {
    EditSession::new_blank(false).workbook().clone()
}

fn value(book: &Workbook, formula: &str) -> CellValue {
    evaluate_formula_str(book, 0, 50, 50, formula, &EvalLimits::default())
}

/// Every formula has the number beside it.
fn check(book: &Workbook, cases: &[(&str, f64)]) {
    for (formula, expected) in cases {
        match value(book, formula) {
            CellValue::Number(n) => {
                assert!(
                    (n - expected).abs() < 1e-6,
                    "{formula}: {n}, not {expected}"
                )
            }
            other => panic!("{formula}: {other:?}, not {expected}"),
        }
    }
}

/// Whether the number that a file has for a formula stays.
fn is_left(book: &Workbook, formula: &str) -> bool {
    let mut book = book.clone();
    book.sheets[0].set_cell(
        40,
        40,
        Cell {
            value: CellValue::Number(-7.5),
            formula: Some(formula.into()),
            ..Cell::default()
        },
    );
    let report = recalculate_workbook(&mut book, &EvalLimits::default()).unwrap();
    let value = &book.sheets[0].get_cell(40, 40).unwrap().value;
    let left = *value == CellValue::Number(-7.5);
    assert_eq!(report.unsupported_cells, usize::from(left), "{formula}");
    left
}

/// The examples of support.microsoft.com, on the page of each function. Dates that the
/// page writes as text are written with `DATE` here.
#[test]
fn the_examples_of_the_documentation_have_their_results() {
    check(
        &book(),
        &[
            ("WEEKDAY(DATE(2008,2,14))", 5.),
            ("WEEKDAY(DATE(2008,2,14),2)", 4.),
            ("WEEKDAY(DATE(2008,2,14),3)", 3.),
            ("WEEKNUM(DATE(2012,3,9))", 10.),
            ("WEEKNUM(DATE(2012,3,9),2)", 11.),
            ("ISOWEEKNUM(DATE(2012,3,9))", 10.),
            ("EDATE(DATE(2011,1,15),1)-DATE(2011,2,15)", 0.),
            ("EDATE(DATE(2011,1,15),-1)-DATE(2010,12,15)", 0.),
            ("EDATE(DATE(2011,1,15),2)-DATE(2011,3,15)", 0.),
            ("EOMONTH(DATE(2011,1,1),1)-DATE(2011,2,28)", 0.),
            ("EOMONTH(DATE(2011,1,1),-3)-DATE(2010,10,31)", 0.),
            ("DATEDIF(DATE(2001,1,1),DATE(2003,1,1),\"Y\")", 2.),
            ("DATEDIF(DATE(2001,6,1),DATE(2002,8,15),\"D\")", 440.),
            ("DATEDIF(DATE(2001,6,1),DATE(2002,8,15),\"YD\")", 75.),
            ("DAYS360(DATE(2011,1,30),DATE(2011,2,1))", 1.),
            ("DAYS360(DATE(2011,1,1),DATE(2011,12,31))", 360.),
            ("DAYS360(DATE(2011,1,1),DATE(2011,2,1))", 30.),
            ("YEARFRAC(DATE(2012,1,1),DATE(2012,7,30))", 0.58055556),
            ("YEARFRAC(DATE(2012,1,1),DATE(2012,7,30),1)", 0.57650273),
            ("YEARFRAC(DATE(2012,1,1),DATE(2012,7,30),3)", 0.57808219),
            ("NETWORKDAYS(DATE(2012,10,1),DATE(2013,3,1))", 110.),
            ("NETWORKDAYS(DATE(2012,10,1),DATE(2013,3,1),DATE(2012,11,22))", 109.),
            ("NETWORKDAYS.INTL(DATE(2006,1,1),DATE(2006,1,31))", 22.),
            ("NETWORKDAYS.INTL(DATE(2006,2,28),DATE(2006,1,31))", -21.),
            (
                "NETWORKDAYS.INTL(DATE(2006,1,1),DATE(2006,2,1),7,{\"2006/1/2\",\"2006/1/16\"})",
                22.,
            ),
            (
                "NETWORKDAYS.INTL(DATE(2006,1,1),DATE(2006,2,1),17,{\"2006/1/2\",\"2006/1/16\"})",
                26.,
            ),
            (
                "NETWORKDAYS.INTL(DATE(2006,1,1),DATE(2006,2,1),\"0010001\",{\"2006/1/2\",\"2006/1/16\"})",
                20.,
            ),
            ("WORKDAY(DATE(2008,10,1),151)-DATE(2009,4,30)", 0.),
            ("WORKDAY.INTL(DATE(2012,1,1),90,11)", 41013.),
            ("WORKDAY.INTL(DATE(2012,1,1),30,17)", 40944.),
            ("TIME(12,0,0)", 0.5),
            ("TIME(16,48,10)", 0.7001157),
            ("TIME(27,0,0)", 0.125),
            ("TIME(0,750,0)", 0.520833333),
            ("TIME(0,0,2000)", 0.023148148),
            ("HOUR(0.75)", 18.),
            ("DATEVALUE(\"22-MAY-2011\")", 40685.),
            ("DATEVALUE(\"2011/02/23\")", 40597.),
            ("TIMEVALUE(\"2:24 AM\")", 0.1),
            ("TIMEVALUE(\"22-Aug-2011 6:35 AM\")", 0.274305556),
        ],
    );
}

#[test]
fn holidays_are_read_from_cells() {
    let mut s = EditSession::new_blank(false);
    for (row, day) in ["=DATE(2008,11,26)", "=DATE(2008,12,4)", "=DATE(2009,1,21)"]
        .iter()
        .enumerate()
    {
        s.set_cell_input(0, row as u32, 0, day).unwrap();
    }
    // The example on the page of WORKDAY.
    check(
        s.workbook(),
        &[
            ("WORKDAY(DATE(2008,10,1),151,A1:A3)-DATE(2009,5,5)", 0.),
            ("WORKDAY(DATE(2008,10,1),151,A1:A9)-DATE(2009,5,5)", 0.),
            ("WORKDAY(DATE(2009,5,5),-151,A:A)-DATE(2008,10,1)", 0.),
        ],
    );
}

#[test]
fn a_week_can_end_on_thursday() {
    // December 2026 has four Fridays and four Saturdays. The 16th is a Wednesday.
    check(
        &book(),
        &[
            ("NETWORKDAYS.INTL(DATE(2026,12,1),DATE(2026,12,31),7)", 23.),
            (
                "NETWORKDAYS.INTL(DATE(2026,12,1),DATE(2026,12,31),\"0000110\")",
                23.,
            ),
            ("NETWORKDAYS.INTL(DATE(2026,12,1),DATE(2026,12,31),16)", 27.),
            (
                "NETWORKDAYS.INTL(DATE(2026,12,1),DATE(2026,12,31),,DATE(2026,12,1))",
                22.,
            ),
            ("WORKDAY.INTL(DATE(2026,12,17),1,7)-DATE(2026,12,20)", 0.),
            ("WORKDAY.INTL(DATE(2026,12,20),-1,7)-DATE(2026,12,17)", 0.),
            ("WORKDAY.INTL(DATE(2026,12,18),0,7)-DATE(2026,12,18)", 0.),
            ("NETWORKDAYS.INTL(1,9,\"1111111\")", 0.),
            // Sunday is the first day of the week.
            ("WEEKDAY(DATE(2026,12,20),17)", 1.),
            ("WEEKNUM(DATE(2026,12,20),17)", 52.),
            ("WEEKNUM(DATE(2026,12,20),21)", 51.),
        ],
    );
}

/// The day that Excel has and the calendar has not, as described on
/// learn.microsoft.com: "Excel incorrectly assumes that the year 1900 is a leap year".
#[test]
fn the_29th_of_february_1900_is_a_day() {
    check(
        &book(),
        &[
            ("DAY(60)", 29.),
            ("MONTH(60)", 2.),
            ("DAY(61)", 1.),
            ("DAY(0)", 0.),
            ("WEEKDAY(1)", 1.),
            ("WEEKDAY(60)", 4.),
            ("WEEKDAY(61)", 5.),
            ("EOMONTH(32,0)", 60.),
            ("DAYS(61,59)", 2.),
        ],
    );
}

/// The page of `DATEDIF` warns: "The "MD" argument may result in a negative number, a zero,
/// or an inaccurate result".
#[test]
fn md_counts_with_the_month_before() {
    check(
        &book(),
        &[
            ("DATEDIF(DATE(2023,1,31),DATE(2023,3,1),\"md\")", -2.),
            ("DATEDIF(DATE(2024,1,15),DATE(2024,3,10),\"md\")", 24.),
            ("DATEDIF(DATE(2024,1,15),DATE(2024,3,20),\"md\")", 5.),
            ("DATEDIF(DATE(1990,5,10),DATE(2026,12,23),\"y\")", 36.),
            ("DATEDIF(DATE(1990,5,10),DATE(2026,12,23),\"ym\")", 7.),
            ("DATEDIF(DATE(1990,5,10),DATE(2026,12,23),\"m\")", 439.),
        ],
    );
}

/// From the tables in David A. Wheeler's description of `YEARFRAC` and from its rules.
#[test]
fn parts_of_a_year_follow_the_calendar() {
    check(
        &book(),
        &[
            ("YEARFRAC(DATE(2000,1,1),DATE(2001,1,1),1)", 1.),
            ("YEARFRAC(DATE(2001,1,1),DATE(2002,1,1),1)", 1.),
            ("YEARFRAC(DATE(2004,2,29),DATE(2008,2,29),1)", 1461. / 365.4),
            ("YEARFRAC(DATE(2011,2,28),DATE(2012,2,29),0)", 1.),
            ("YEARFRAC(DATE(2012,7,30),DATE(2012,1,1),2)", 211. / 360.),
            ("YEARFRAC(DATE(2011,1,31),DATE(2011,3,31),4)", 60. / 360.),
        ],
    );
}

#[test]
fn a_book_that_counts_from_1904_has_the_same_days() {
    let mut book = book();
    book.date_1904 = true;
    check(
        &book,
        &[
            ("DATE(2012,1,1)", 39447.),
            ("WEEKDAY(DATE(2008,2,14))", 5.),
            ("WEEKNUM(DATE(2012,3,9),2)", 11.),
            ("ISOWEEKNUM(DATE(2012,3,9))", 10.),
            ("EOMONTH(DATE(2011,1,1),1)-DATE(2011,2,28)", 0.),
            ("EDATE(DATE(2011,1,31),1)-DATE(2011,2,28)", 0.),
            ("WORKDAY.INTL(DATE(2012,1,1),90,11)-DATE(2012,4,14)", 0.),
            ("NETWORKDAYS(DATE(2012,10,1),DATE(2013,3,1))", 110.),
            ("DATEVALUE(\"2011-02-23\")-DATE(2011,2,23)", 0.),
            ("DATEDIF(DATE(2001,6,1),DATE(2002,8,15),\"yd\")", 75.),
            ("YEAR(0)", 1904.),
        ],
    );
    assert_eq!(
        value(&book, "EDATE(5,-1)"),
        CellValue::Error(CellError::Num)
    );
}

#[test]
fn text_is_read_as_a_date() {
    check(
        &book(),
        &[
            ("YEAR(\"2026-12-23\")", 2026.),
            ("DAYS(\"2026-12-23\",\"2026-12-1\")", 22.),
            ("DATEVALUE(\"23 December 2026\")-DATE(2026,12,23)", 0.),
            ("DATEVALUE(\"Dec 23, 2026\")-DATE(2026,12,23)", 0.),
            ("DATEVALUE(\"2026-12-23 18:30\")-DATE(2026,12,23)", 0.),
            ("DATEVALUE(\"٢٠٢٦/١٢/٢٣\")-DATE(2026,12,23)", 0.),
            ("DATEVALUE(\"18:30\")", 0.),
            ("TIMEVALUE(\"25:00\")", 1. / 24.),
            ("TIMEVALUE(\"12:00 AM\")", 0.),
            ("TIMEVALUE(\"12:00 PM\")", 0.5),
            ("HOUR(\"2026-12-23 18:30\")", 18.),
            ("MINUTE(\"6:45:30 pm\")", 45.),
            ("SECOND(\"6:45:30 pm\")", 30.),
        ],
    );
    for formula in [
        "DATEVALUE(\"tomorrow\")",
        "DATEVALUE(\"2026-13-01\")",
        "DATEVALUE(45000)",
        "WEEKDAY(\"Fig\")",
    ] {
        assert_eq!(
            value(&book(), formula),
            CellValue::Error(CellError::Value),
            "{formula}"
        );
        assert!(!is_left(&book(), formula), "{formula}");
    }
}

#[test]
fn what_no_function_can_answer_is_an_error() {
    use CellError::{Num, Value};
    for (formula, error) in [
        ("WEEKDAY(-1)", Num),
        ("WEEKDAY(1,4)", Num),
        ("WEEKNUM(1,3)", Num),
        ("TIME(-1,0,0)", Num),
        ("TIME(40000,0,0)", Num),
        ("DATEDIF(9,8,\"d\")", Num),
        ("DATEDIF(8,9,\"w\")", Num),
        ("EDATE(DATE(9999,12,1),1)", Num),
        ("YEARFRAC(100,200,5)", Num),
        ("NETWORKDAYS.INTL(1,9,8)", Num),
        ("NETWORKDAYS.INTL(1,9,\"000011\")", Value),
        ("WORKDAY.INTL(1,9,\"1111111\")", Value),
        ("WORKDAY(9,-90)", Num),
        ("WEEKDAY()", Value),
    ] {
        assert_eq!(
            value(&book(), formula),
            CellValue::Error(error),
            "{formula}"
        );
    }
    let error = value(&book(), "YEAR(#N/A)");
    assert_eq!(error, CellValue::Error(CellError::Na));
}

/// Where no source says what Excel does, a file keeps what Excel had worked out.
#[test]
fn a_result_that_depends_on_the_country_is_left() {
    for formula in [
        "DATEVALUE(\"1/2/2026\")",
        "DATEVALUE(\"23/12/2026\")",
        "DATEVALUE(\"1 May\")",
        "DATEVALUE(\"1 مايو 2026\")",
        "DATEVALUE(\"1-May-40\")",
        "DAYS360(DATE(2024,1,15),DATE(2024,2,29))",
        "EDATE(TRUE,1)",
        "DATEDIF(DATE(2020,2,10),DATE(2021,3,1),\"yd\")",
    ] {
        assert!(is_left(&book(), formula), "{formula}");
    }
    for formula in [
        "DATEVALUE(\"2/2/2026\")",
        "DATEVALUE(\"050-123-4567\")",
        "DATEVALUE(\"يناير\")",
    ] {
        assert!(!is_left(&book(), formula), "{formula}");
    }
}

#[test]
fn month_names_of_other_languages_are_left() {
    for text in [
        "januar 2016",
        "1 janvier 2026",
        "5 de enero de 2026",
        "15 كانون الثاني 2026",
        "3 تشرين الأول 2026",
        "5 أوت 2026",
        "٥ غشت ٢٠٢٦",
    ] {
        for formula in [
            format!("DATEVALUE(\"{text}\")"),
            format!("YEAR(\"{text}\")"),
        ] {
            assert!(is_left(&book(), &formula), "{formula}");
        }
    }
}

#[test]
fn a_block_gives_a_date_for_each_value() {
    let mut s = EditSession::new_blank(false);
    for row in 0..7 {
        s.set_cell_input(0, row, 0, &format!("=DATE(2026,12,{})", 20 + row))
            .unwrap();
    }
    s.set_cell_input(0, 0, 2, "=SUMPRODUCT(--(WEEKDAY(A1:A7)>=6))")
        .unwrap();
    s.set_cell_input(0, 0, 3, "=WEEKDAY(A1:A7)").unwrap();
    let book = s.workbook();
    let text = |row, col| book.sheets[0].formatted_cell_text(row, col, book);
    assert_eq!(text(0, 2), "2");
    assert_eq!((text(0, 3), text(6, 3)), ("1".into(), "7".into()));
}
