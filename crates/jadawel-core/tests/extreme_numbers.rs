// SPDX-License-Identifier: MPL-2.0
//! Numbers that no sheet needs but a file can contain. None of them may stop the program.

use std::time::Duration;

use jadawel_core::formula::{evaluate_formula_str, EvalLimits};
use jadawel_core::model::{Cell, CellError, CellValue, Sheet, SourceFormat, Workbook};

const FUNCTIONS: &[&str] = &[
    "ACCRINT",
    "ACCRINTM",
    "AMORDEGRC",
    "AMORLINC",
    "COUPDAYBS",
    "COUPDAYS",
    "COUPDAYSNC",
    "COUPNCD",
    "COUPNUM",
    "COUPPCD",
    "DISC",
    "DOLLARDE",
    "DOLLARFR",
    "DURATION",
    "INTRATE",
    "ISPMT",
    "MDURATION",
    "ODDFPRICE",
    "ODDFYIELD",
    "ODDLPRICE",
    "ODDLYIELD",
    "PRICE",
    "PRICEDISC",
    "PRICEMAT",
    "RECEIVED",
    "TBILLEQ",
    "TBILLPRICE",
    "TBILLYIELD",
    "YIELD",
    "YIELDDISC",
    "YIELDMAT",
    "ABS",
    "AND",
    "AVERAGE",
    "AVERAGEIF",
    "AVERAGEIFS",
    "CEILING",
    "CHOOSE",
    "COLUMN",
    "COLUMNS",
    "CONCAT",
    "COUNT",
    "COUNTA",
    "COUNTBLANK",
    "COUNTIF",
    "COUNTIFS",
    "DATE",
    "DATEDIF",
    "DATEVALUE",
    "DAY",
    "DAYS",
    "DAYS360",
    "EDATE",
    "EOMONTH",
    "EXACT",
    "EXP",
    "FILTER",
    "FIND",
    "FLOOR",
    "HIJRI.DATE",
    "HIJRI.DAY",
    "HIJRI.DAYS.IN.MONTH",
    "HIJRI.MONTH",
    "HIJRI.MONTH.NAME",
    "HIJRI.TEXT",
    "HIJRI.YEAR",
    "HOUR",
    "IF",
    "IFERROR",
    "IFNA",
    "IFS",
    "INDEX",
    "INT",
    "ISNUMBER",
    "ISOWEEKNUM",
    "LEFT",
    "LEN",
    "LN",
    "LOG",
    "LOG10",
    "LOWER",
    "MATCH",
    "MAX",
    "MAXIFS",
    "MEDIAN",
    "MID",
    "MIN",
    "MINIFS",
    "MINUTE",
    "MOD",
    "MONTH",
    "NETWORKDAYS",
    "NETWORKDAYS.INTL",
    "NOT",
    "OR",
    "POWER",
    "PRODUCT",
    "RANDARRAY",
    "REPT",
    "RIGHT",
    "ROUND",
    "ROUNDDOWN",
    "ROUNDUP",
    "ROW",
    "ROWS",
    "SEARCH",
    "SECOND",
    "SEQUENCE",
    "SIGN",
    "SORT",
    "SORTBY",
    "SQRT",
    "SUBSTITUTE",
    "SUBTOTAL",
    "SUM",
    "SUMIF",
    "SUMIFS",
    "SUMPRODUCT",
    "SWITCH",
    "TEXT",
    "TEXTJOIN",
    "TIME",
    "TIMEVALUE",
    "TRANSPOSE",
    "TRIM",
    "TRUNC",
    "UNIQUE",
    "UPPER",
    "VALUE",
    "VLOOKUP",
    "WEEKDAY",
    "WEEKNUM",
    "WORKDAY",
    "WORKDAY.INTL",
    "XLOOKUP",
    "ADDRESS",
    "AREAS",
    "CELL",
    "ERROR.TYPE",
    "FORMULATEXT",
    "HLOOKUP",
    "HYPERLINK",
    "INDIRECT",
    "ISERR",
    "ISEVEN",
    "ISFORMULA",
    "ISODD",
    "ISREF",
    "LOOKUP",
    "N",
    "OFFSET",
    "SHEET",
    "TYPE",
    "XMATCH",
    "XOR",
    "AVEDEV",
    "AVERAGEA",
    "CORREL",
    "COVAR",
    "COVARIANCE.P",
    "COVARIANCE.S",
    "DEVSQ",
    "FORECAST",
    "FORECAST.LINEAR",
    "GEOMEAN",
    "HARMEAN",
    "INTERCEPT",
    "LARGE",
    "MAXA",
    "MINA",
    "MODE",
    "MODE.SNGL",
    "PEARSON",
    "PERCENTILE",
    "PERCENTILE.EXC",
    "PERCENTILE.INC",
    "PERCENTRANK",
    "PERCENTRANK.EXC",
    "PERCENTRANK.INC",
    "QUARTILE",
    "QUARTILE.EXC",
    "QUARTILE.INC",
    "RANK",
    "RANK.AVG",
    "RANK.EQ",
    "RSQ",
    "SLOPE",
    "SMALL",
    "STDEV",
    "STDEV.P",
    "STDEV.S",
    "STDEVA",
    "STDEVP",
    "STDEVPA",
    "TRIMMEAN",
    "VAR",
    "VAR.P",
    "VAR.S",
    "VARA",
    "VARP",
    "VARPA",
    "FREQUENCY",
    "MODE.MULT",
    "TREND",
    "ARRAYTOTEXT",
    "CHAR",
    "CLEAN",
    "CODE",
    "FIXED",
    "NUMBERVALUE",
    "PROPER",
    "REGEXEXTRACT",
    "REGEXREPLACE",
    "REGEXTEST",
    "REPLACE",
    "T",
    "TEXTAFTER",
    "TEXTBEFORE",
    "TEXTSPLIT",
    "UNICHAR",
    "UNICODE",
    "VALUETOTEXT",
    "YEAR",
    "YEARFRAC",
];

const NUMBERS: &[&str] = &[
    "0",
    "-1",
    "1.5",
    "4294967296",
    "-2147483648",
    "1E12",
    "1E300",
    "-1E300",
    "A1:B2",
];

fn book(date_1904: bool) -> Workbook {
    let mut sheet = Sheet::new("S");
    for (row, col, n) in [(0, 0, 1e300), (0, 1, -1e300), (1, 0, 9.3e18), (1, 1, 0.5)] {
        let value = CellValue::Number(n);
        sheet.set_cell(
            row,
            col,
            Cell {
                value,
                ..Cell::default()
            },
        );
    }
    let mut book = Workbook::new("Extremes", SourceFormat::Xlsx);
    book.sheets.push(sheet);
    book.date_1904 = date_1904;
    book
}

fn limits() -> EvalLimits {
    EvalLimits {
        max_steps: 5_000,
        max_duration: Duration::from_secs(120),
        max_range_elements: 1_000,
        ..EvalLimits::default()
    }
}

fn check(book: &Workbook, formula: &str) {
    if let CellValue::Number(n) = evaluate_formula_str(book, 0, 9, 9, formula, &limits()) {
        assert!(!n.is_infinite(), "{formula} is {n}");
    }
}

#[test]
fn every_function_takes_every_number() {
    let book = book(false);
    for name in FUNCTIONS {
        for a in NUMBERS {
            check(&book, &format!("{name}({a})"));
            for b in NUMBERS {
                check(&book, &format!("{name}({a},{b})"));
                for c in NUMBERS {
                    check(&book, &format!("{name}({a},{b},{c})"));
                }
            }
        }
    }
}

#[test]
fn every_format_takes_every_number() {
    for book in [book(false), book(true)] {
        for format in [
            "yyyy-mm-dd",
            "[h]:mm:ss.000",
            "h:mm AM/PM",
            "dddd d mmmm yyyy",
            "[~hijri]yyyy/mm/dd",
            "[$-6000401]dd/mm/yyyy",
            "0.00E+00",
            "##0.0E+0",
            "# ?/?",
            "# ???/???",
            "?/999999999",
            "#,##0.00,,",
            "0%",
            "0.000000000000000000000000000000",
            "General",
        ] {
            for n in NUMBERS
                .iter()
                .chain(&["2958465.99999999", "2958466", "1E-300", "60.5"])
            {
                check(&book, &format!("LEN(TEXT({n},\"{format}\"))"));
            }
        }
    }
}

#[test]
fn a_format_can_have_any_length() {
    let zeros = "0".repeat(70_000);
    let book = book(false);
    for code in [format!("0E+{zeros}"), format!("0.{zeros}"), zeros] {
        let value = CellValue::Number(1234.5);
        let shown = jadawel_core::numfmt::format_value(&value, Some(&code), book.date_1904);
        assert!(shown.text.contains('1'), "{}", shown.text.len());
    }
}

// https://support.microsoft.com/office/date-function-e36c0c8c-4104-49da-ab83-82328b832349
#[test]
fn dates_stay_between_the_first_and_the_last_day() {
    let num = CellValue::Error(CellError::Num);
    let n = CellValue::Number;
    for (date_1904, formula, expected) in [
        (false, "DATE(2026,1,1E12)", num.clone()),
        (false, "DATE(2026,1,-1E300)", num.clone()),
        (false, "DATE(2026,1E300,1)", num.clone()),
        (false, "DATE(2026,-2147483648,1)", num.clone()),
        (false, "DATE(1E300,1,1)", num.clone()),
        (false, "DATE(-1,1,1)", num.clone()),
        (false, "DATE(9999,12,31)", n(2_958_465.0)),
        (false, "DATE(9999,12,32)", num.clone()),
        (false, "DATE(9999,13,1)", num.clone()),
        (false, "DATE(10000,1,1)", num.clone()),
        (false, "DATE(1900,1,0)", n(0.0)),
        (false, "DATE(1900,1,-5)", num.clone()),
        (false, "DATE(1900,1,1)", n(1.0)),
        (false, "DATE(1900,2,28)", n(59.0)),
        (false, "DATE(1900,2,29)", n(60.0)),
        (false, "DATE(1900,1,60)", n(60.0)),
        (false, "DATE(1900,3,0)", n(60.0)),
        (false, "DATE(1900,3,1)", n(61.0)),
        (false, "DATE(108,1,2)", n(39_449.0)),
        (false, "DATE(2008,1,2)", n(39_449.0)),
        (false, "DATE(2008,14,2)", n(39_846.0)),
        (false, "DATE(2008,-3,2)", n(39_327.0)),
        (false, "DATE(2008,1,35)", n(39_482.0)),
        (false, "DATE(2008,1,-15)", n(39_432.0)),
        (true, "DATE(1904,1,1)", n(0.0)),
        (true, "DATE(1903,12,31)", num.clone()),
        (true, "DATE(9999,12,31)", n(2_957_003.0)),
        (true, "DATE(9999,12,32)", num),
    ] {
        let value = evaluate_formula_str(&book(date_1904), 0, 9, 9, formula, &limits());
        assert_eq!(value, expected, "{formula} (from 1904: {date_1904})");
    }
}

#[test]
fn letters_that_are_longer_in_lower_case_can_be_searched() {
    let n = CellValue::Number;
    let missing = CellValue::Error(CellError::Value);
    for (formula, expected) in [
        ("SEARCH(\"b\",\"İİab\")", n(4.0)),
        ("SEARCH(\"é\",\"İÉ\")", n(2.0)),
        ("SEARCH(\"B\",\"abcb\",3)", n(4.0)),
        ("SEARCH(\"م\",\"السلام\")", n(6.0)),
        ("FIND(\"b\",\"İab\")", n(3.0)),
        ("FIND(\"\",\"ab\",2)", n(2.0)),
        // Behind the last letter it is not described, and a cell shows #UNKNOWN!.
        ("FIND(\"\",\"ab\",3)", missing.clone()),
        ("FIND(\"\",\"ab\",1E300)", missing.clone()),
        ("SEARCH(\"a\",\"ab\",4294967297)", missing),
        ("MID(\"abc\",2,1E300)", CellValue::Text("bc".into())),
        ("MID(\"abc\",1E300,1)", CellValue::Text("".into())),
    ] {
        let value = evaluate_formula_str(&book(false), 0, 9, 9, formula, &limits());
        assert_eq!(value, expected, "{formula}");
    }
}

#[test]
fn a_result_too_large_for_a_number_is_an_error() {
    for formula in [
        "EXP(1000)",
        "SUM(A1,1.7E308,1.7E308)",
        "MOD(1E300,1E-300)",
        "ROUNDUP(5,-1E300)",
        "SUMPRODUCT({1E300,1},{1E300,1})",
        "RANDARRAY(1,1,-1.7E308,1.7E308)",
    ] {
        let value = evaluate_formula_str(&book(false), 0, 9, 9, formula, &limits());
        assert_eq!(value, CellValue::Error(CellError::Num), "{formula}");
    }
}

/// Rust reads these words as numbers. In a sheet they are text.
#[test]
fn words_for_no_number_are_text() {
    for word in ["NaN", "inf", "-Infinity"] {
        let mut book = book(false);
        let text = Cell {
            value: CellValue::text(word),
            ..Cell::default()
        };
        book.sheets[0].set_cell(0, 0, text);
        let error = CellValue::Error(CellError::Value);
        for (formula, expected) in [
            ("MAX(ABS(A1),5)", error.clone()),
            ("IF(ABS(A1)>0.05,\"Check\",\"OK\")", error.clone()),
            ("A1*2", error),
            ("IFERROR(ABS(A1),0)", CellValue::Number(0.)),
            ("COUNTIFS(A1:A1,\">0\")", CellValue::Number(0.)),
        ] {
            let found = evaluate_formula_str(&book, 0, 9, 9, formula, &limits());
            assert_eq!(found, expected, "{word}: {formula}");
        }
    }
}
