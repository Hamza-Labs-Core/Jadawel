// SPDX-License-Identifier: MPL-2.0
//! Numbers are rounded like Excel rounds them.
//!
//! The rules, and where each one is written down:
//!
//! - A number has 15 significant decimal digits. "It can only do so within 15 digits of
//!   precision": Microsoft, "Floating-point arithmetic may give inaccurate results in Excel".
//! - A half is rounded away from zero: the examples of Microsoft's page for ROUND, such as
//!   `ROUND(2.15, 1)` = 2.2 and `ROUND(-1.475, 2)` = -1.48, both of which are below the half
//!   in binary. A number format shows what ROUND returns for as many decimals.
//! - General has room for 11 characters besides the minus: `test/general.json` of SheetJS
//!   SSF (Apache-2.0), a table of what Excel shows.
//! - Seconds are rounded, minutes and hours are cut off after that: `eval_fmt` in SSF.
//! - A negative number that rounds to zero has no minus of its own, but a section for
//!   negative numbers keeps the signs that are written in it: `write_num_flt` in SSF.

use jadawel_core::formula::{evaluate_formula_str, EvalLimits};
use jadawel_core::model::{CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::numfmt::{format_general_number, format_value};

fn shown(value: f64, code: &str) -> String {
    format_value(&CellValue::Number(value), Some(code), false).text
}

fn check(rows: &[(f64, &str, &str)]) {
    let wrong: Vec<String> = rows
        .iter()
        .filter_map(|&(value, code, expected)| {
            let text = shown(value, code);
            (text != expected).then(|| format!("{value:?} as {code}: {text}, not {expected}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn halves_are_rounded_away_from_zero() {
    check(&[
        (1240.5, "0", "1241"),
        (0.5, "0", "1"),
        (1.5, "0", "2"),
        (2.5, "0", "3"),
        (-0.5, "0", "-1"),
        (-2.5, "0", "-3"),
        (0.49, "0", "0"),
        (2.4999, "0", "2"),
        (0.125, "0.00", "0.13"),
        (-0.125, "0.00", "-0.13"),
        // Below the half in binary.
        (1.005, "0.00", "1.01"),
        (-1.005, "0.00", "-1.01"),
        (2.675, "0.00", "2.68"),
        (1.115, "0.00", "1.12"),
        (2.15, "0.0", "2.2"),
        (2.149, "0.0", "2.1"),
        (1.0049, "0.00", "1.00"),
        (0.285, "0.00", "0.29"),
    ]);
}

#[test]
fn a_carry_goes_through_all_digits() {
    check(&[
        (999.995, "0.00", "1000.00"),
        (999.995, "#,##0.00", "1,000.00"),
        (999_999.5, "#,##0", "1,000,000"),
        (0.995, "0.00", "1.00"),
        (0.995, "0.0#", "1.0"),
        (9.5, "0", "10"),
        (99.95, "0.0", "100.0"),
    ]);
}

#[test]
fn numbers_have_15_digits() {
    check(&[
        (0.1 + 0.2, "0.00000000000000000", "0.30000000000000000"),
        (
            1.0 / 3.0,
            "0.00000000000000000000",
            "0.33333333333333300000",
        ),
        (1e15, "0", "1000000000000000"),
        (1e15, "#,##0.00", "1,000,000,000,000,000.00"),
        (999_999_999_999_999.0, "0", "999999999999999"),
        // 2^53
        (9_007_199_254_740_992.0, "0", "9007199254740990"),
        (1e22, "0", "10000000000000000000000"),
        (123_456_789_012.345, "0.00", "123456789012.35"),
        (99_999_999_999_999.5, "0", "100000000000000"),
    ]);
}

#[test]
fn percent_and_thousands_are_rounded_after_scaling() {
    check(&[
        (0.125, "0%", "13%"),
        (0.005, "0%", "1%"),
        (1.115, "0%", "112%"),
        (0.28505, "0.00%", "28.51%"),
        (0.10005, "0.00%", "10.01%"),
        (0.99995, "0.00%", "100.00%"),
        (2500.0, "0,", "3"),
        (1500.0, "#,##0,", "2"),
        (999_500.0, "#,##0,", "1,000"),
        (1_250_000.0, "0.0,,", "1.3"),
        (1_050_000.0, "0.0,,", "1.1"),
        (12_345_000.0, "0.00,,", "12.35"),
    ]);
}

#[test]
fn currency_and_other_text_around_a_number() {
    check(&[
        (1234.565, "$#,##0.00", "$1,234.57"),
        (-1234.565, "$#,##0.00_);($#,##0.00)", "($1,234.57)"),
        (2.5, "[$ر.س-401] #,##0", "ر.س 3"),
        (2.5, "0\" kg\"", "3 kg"),
    ]);
}

#[test]
fn exponents_are_rounded_the_same_way() {
    check(&[
        (12_350.0, "0.0E+0", "1.2E+4"),
        (12_500.0, "0E+0", "1E+4"),
        (25_000.0, "0E+0", "3E+4"),
        (1.125, "0.00E+00", "1.13E+00"),
        (1.005, "0.00E+00", "1.01E+00"),
        (0.000_010_05, "0.00E+00", "1.01E-05"),
        (9.995, "0.00E+00", "1.00E+01"),
        (999_950.0, "##0.0E+0", "1.0E+6"),
        (12_250.0, "##0.0E+0", "12.3E+3"),
    ]);
}

#[test]
fn fractions_with_a_fixed_denominator() {
    check(&[
        (0.45, "# ?/10", "5/10"),
        (1234.45, "# ?/10", "1234 5/10"),
        (0.0625, "# ?/8", "1/8"),
        (2.999_999_999_999_999_6, "# ?/?", "3"),
        (-0.01, "# ?/?", "0"),
    ]);
}

#[test]
fn zero_has_no_minus_unless_the_format_writes_one() {
    check(&[
        (-0.4, "0", "0"),
        (-0.004, "0.00", "0.00"),
        (-0.004, "#,##0.00", "0.00"),
        (-0.001, "0%", "0%"),
        (-0.0, "0.00", "0.00"),
        (-0.4, "[Red]0", "0"),
        (-0.4, "0;(0)", "(0)"),
        (-0.4, "0;-0", "-0"),
        (-0.006, "0.00", "-0.01"),
    ]);
}

#[test]
fn the_section_is_chosen_before_rounding() {
    check(&[
        (-0.4, "\"plus \"0;\"minus \"0;\"none\"", "minus 0"),
        (0.4, "\"plus \"0;\"minus \"0;\"none\"", "plus 0"),
        (0.0, "\"plus \"0;\"minus \"0;\"none\"", "none"),
        (999.5, "[>=1000]\"big \"0;\"small \"0", "small 1000"),
        (1000.0, "[>=1000]\"big \"0;\"small \"0", "big 1000"),
    ]);
}

/// Only `0`, `#` and `?` stand for digits, and `#` and `?` show no extra zeros. Text comes
/// from quotes, `\` and `@`, and "if the @ character is omitted from the text section, text
/// that you type will not be displayed": Microsoft, "Review guidelines for customizing a
/// number format". `0;-0;;@` hides zeros: Microsoft, "Display or hide zero values".
#[test]
fn a_section_without_digits_shows_none() {
    let text_only = "\"up\";\"down\";\"none\"";
    let accounting = "_(* #,##0.00_);_(* \\(#,##0.00\\);_(* \"-\"??_);_(@_)";
    check(&[
        (5.0, text_only, "up"),
        (-5.0, text_only, "down"),
        (0.0, text_only, "none"),
        (12.5, "\\x\\y", "xy"),
        (-5.0, "\"abc\"", "-abc"),
        (7.0, "[Red]\"abc\"", "abc"),
        (0.0, accounting, "-"),
        (1234.5, accounting, "1,234.50"),
        (-1234.5, accounting, "(1,234.50)"),
        (0.0, "#", ""),
        (0.0, "#,###", ""),
        (400.0, "#,", ""),
        (5.0, "#", "5"),
        (0.0, "#,##0", "0"),
        (5.0, ";;;", ""),
        (-5.0, ";;;", ""),
        (0.0, ";;;", ""),
        (0.0, "0;-0;;@", ""),
        (-5.0, "0;-0;;@", "-5"),
        (-5.0, "0;;", ""),
        // General and text sections show the number.
        (12.5, "General", "12.5"),
        (-12.5, "General;-General", "-12.5"),
        (12.5, "General\" kg\"", "12.5 kg"),
        (-12.5, "General\" kg\"", "-12.5 kg"),
        (12.5, "@", "12.5"),
        (-12.5, "\"No. \"@", "-No. 12.5"),
    ]);
    let text = |code: &str| format_value(&CellValue::text("abc"), Some(code), false).text;
    for (code, expected) in [
        ("General", "abc"),
        ("0.00", "abc"),
        ("@", "abc"),
        ("\"ID-\"@", "ID-abc"),
        ("0;-0;;@", "abc"),
        ("0;-0;0;General", "abc"),
        ("0;-0;0;\"text\"", "text"),
        (accounting, "abc"),
        (";;;", ""),
        (";;", "abc"),
    ] {
        assert_eq!(text(code), expected, "{code}");
    }
}

#[test]
fn general_has_room_for_11_characters() {
    let rows = [
        (0.0, "0"),
        (1240.5, "1240.5"),
        (0.1 + 0.2, "0.3"),
        (1.0 / 3.0, "0.333333333"),
        (2.0 / 3.0, "0.666666667"),
        (100.0 / 3.0, "33.33333333"),
        (1.234567e-14, "1.23457E-14"),
        (1.234567e-9, "1.23457E-09"),
        (1.234567e-5, "1.23457E-05"),
        (1.234567e-4, "0.000123457"),
        (1.234567e-3, "0.001234567"),
        (1e-10, "1E-10"),
        (1e-9, "0.000000001"),
        (1.2e-9, "1.2E-09"),
        (1e-5, "0.00001"),
        (0.000012345, "0.000012345"),
        (0.0000123456, "1.23456E-05"),
        (0.00012345678, "0.000123457"),
        (0.0012345678, "0.001234568"),
        (0.0123456789, "0.012345679"),
        (0.123456789123456, "0.123456789"),
        (1.23456789123456, "1.234567891"),
        (12345.6789123456, "12345.67891"),
        (12345678.9123456, "12345678.91"),
        (123456789.123456, "123456789.1"),
        (1234567891.23456, "1234567891"),
        (12345678912.3456, "12345678912"),
        (12345670000.0, "12345670000"),
        (100000000000.0, "1E+11"),
        (120000000000.0, "1.2E+11"),
        (123456789123.456, "1.23457E+11"),
        (123456789123456.0, "1.23457E+14"),
        (1e15, "1E+15"),
        (1.5e120, "1.5E+120"),
        // Rounding that needs one more digit.
        (99_999_999_999.9, "1E+11"),
        (9.999_999_999_9, "10"),
        (0.000_099_999_999_99, "0.0001"),
        (9.999_996e11, "1E+12"),
        // Halves.
        (1.000_000_000_5, "1.000000001"),
        (1.234565e20, "1.23457E+20"),
    ];
    let mut wrong = Vec::new();
    for (value, expected) in rows {
        let mut all = vec![(value, expected.to_owned())];
        if value != 0.0 {
            all.push((-value, format!("-{expected}")));
        }
        for (value, expected) in all {
            let text = format_general_number(value);
            if text != expected || shown(value, "General") != expected {
                wrong.push(format!("{value:?}: {text}, not {expected}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn seconds_are_rounded_and_minutes_are_not() {
    let at = |h: f64, m: f64, s: f64| (h * 3600.0 + m * 60.0 + s) / 86_400.0;
    check(&[
        (at(1.0, 2.0, 3.5), "h:mm:ss", "1:02:04"),
        (at(1.0, 2.0, 3.4), "h:mm:ss", "1:02:03"),
        (at(1.0, 2.0, 40.0), "h:mm", "1:02"),
        (at(1.0, 59.0, 59.6), "h:mm:ss", "2:00:00"),
        (at(0.0, 2.0, 3.45), "mm:ss.0", "02:03.5"),
        (at(0.0, 2.0, 3.45), "mmss.0", "0203.5"),
        (at(0.0, 2.0, 3.04), "mm:ss.0", "02:03.0"),
        (at(0.0, 2.0, 3.456), "mm:ss.00", "02:03.46"),
        (at(0.0, 2.0, 3.456), "h:mm:ss.000", "0:02:03.456"),
        (at(0.0, 2.0, 59.96), "mm:ss.0", "03:00.0"),
        // The day goes on with the seconds.
        (1.0 + at(23.0, 59.0, 59.9), "[h]:mm:ss", "48:00:00"),
        (1.0 + at(23.0, 59.0, 59.4), "[h]:mm:ss", "47:59:59"),
        (
            46_071.0 + at(23.0, 59.0, 59.9),
            "yyyy-mm-dd hh:mm:ss",
            "2026-02-19 00:00:00",
        ),
        // A date alone is not rounded.
        (46_071.0 + at(23.0, 59.0, 59.9), "yyyy-mm-dd", "2026-02-18"),
    ]);
}

#[test]
fn functions_round_the_same_way() {
    let mut wb = Workbook::new("Rounding", SourceFormat::Xlsx);
    wb.region.has_decimal_comma = Some(false);
    wb.sheets.push(Sheet::new("Sheet1"));
    let evaluate =
        |formula: &str| evaluate_formula_str(&wb, 0, 50, 50, formula, &EvalLimits::default());
    let number = |formula: &str| match evaluate(formula) {
        CellValue::Number(n) => n,
        other => panic!("{formula}: {other:?}"),
    };
    // The numbers are the nearest ones to the decimals, not one step beside them.
    for (formula, expected) in [
        // The examples of Microsoft's pages for ROUND, CEILING and FLOOR.
        ("ROUND(2.15,1)", 2.2),
        ("ROUND(2.149,1)", 2.1),
        ("ROUND(-1.475,2)", -1.48),
        ("ROUND(21.5,-1)", 20.0),
        ("ROUND(626.3,-3)", 1000.0),
        ("ROUND(1.98,-1)", 0.0),
        ("ROUND(-50.55,-2)", -100.0),
        ("CEILING(2.5,1)", 3.0),
        ("CEILING(-2.5,-2)", -4.0),
        ("CEILING(-2.5,2)", -2.0),
        ("CEILING(1.5,0.1)", 1.5),
        ("CEILING(0.234,0.01)", 0.24),
        ("FLOOR(3.7,2)", 2.0),
        ("FLOOR(1.58,0.1)", 1.5),
        ("FLOOR(0.234,0.01)", 0.23),
        // A step that has no exact binary value.
        ("FLOOR(0.3,0.1)", 0.3),
        ("CEILING(0.6,0.2)", 0.6),
        ("ROUND(1.005,2)", 1.01),
        ("ROUND(1.115,2)", 1.12),
        ("ROUND(999.995,2)", 1000.0),
        ("ROUND(0.5,0)", 1.0),
        ("ROUND(1.5,0)", 2.0),
        ("ROUND(2.5,0)", 3.0),
        ("ROUND(1.23456789E-18,20)", 1.23e-18),
        ("ROUND(5E+20,-21)", 1e21),
        ("ROUNDUP(3.2,0)", 4.0),
        ("ROUNDUP(-3.14159,1)", -3.2),
        ("ROUNDUP(31415.92654,-2)", 31500.0),
        ("ROUNDUP(1.1,1)", 1.1),
        ("ROUNDUP(0.001,0)", 1.0),
        ("ROUNDDOWN(-3.14159,1)", -3.1),
        ("ROUNDDOWN(31415.92654,-2)", 31400.0),
        ("ROUNDDOWN(1.15*100,0)", 115.0),
        ("TRUNC(8.9)", 8.0),
        ("TRUNC(-8.9)", -8.0),
        ("INT(-8.9)", -9.0),
    ] {
        assert_eq!(number(formula), expected, "{formula}");
    }
    for formula in ["ROUND(-0.4,0)", "TRUNC(-0.4)", "CEILING(-0.4,1)"] {
        assert!(!number(formula).is_sign_negative(), "{formula}");
    }
    // Numbers that become text keep all their digits.
    for (formula, expected) in [
        ("TEXT(1240.5,\"0\")", "1241"),
        ("TEXT(1.005,\"0.00\")", "1.01"),
        ("TEXT(-0.4,\"0\")", "0"),
        ("TEXT(0.125,\"0%\")", "13%"),
        ("1/3&\"\"", "0.333333333333333"),
        ("0.1+0.2&\"\"", "0.3"),
        ("123456789012&\"\"", "123456789012"),
        ("CONCATENATE(1234567.891234)", "1234567.891234"),
        ("-1234.5&\"\"", "-1234.5"),
        ("1E+20&\"\"", "1E+20"),
    ] {
        assert_eq!(evaluate(formula), CellValue::text(expected), "{formula}");
    }
}

// Excel Range.Text, without fraction alignment padding and with English AM/PM.
#[test]
fn excel_fraction_separators_and_elapsed_minutes() {
    let midnight = 86_399.999_9 / 86_400.;
    check(&[
        (1.5, r"#\ ?/?", "1 1/2"),
        (-1.5, r#"#" "?/?"#, "-1 1/2"),
        (0., r"#\ ?/?", "0"),
        (1.5, r"#\ ??/??", "1 1/2"),
        (1.5, r#"#" "???/???"#, "1 1/2"),
        (1.5, "# ?/8", "1 4/8"),
        (0.5, r"0\ ?/16", "0 8/16"),
        (1.999, r"#\ ?/16", "2"),
        (1.001, r"#\ ?/?", "1"),
        (-1.5, "?/?", "-3/2"),
        (0., "?/?", "0/1"),
        (0.5210648, "h:mm:ss.000", "12:30:19.999"),
        (45_020. / 86_400., "h:mm:ss.000", "12:30:20.000"),
        (0.5210648, "h:mm:ss.00", "12:30:20.00"),
        (0.5210648, "h:mm:ss.0", "12:30:20.0"),
        (0.5210648, "mm:ss.0", "30:20.0"),
        (0.5210648, "mm:ss.00", "30:20.00"),
        (0.5210648, "[mm]:ss.0", "750:20.0"),
        (midnight, "[h]:mm:ss.00", "24:00:00.00"),
        (midnight, "[mm]:ss.0", "1440:00.0"),
        (midnight, "h:mm:ss.000 AM/PM", "12:00:00.000 AM"),
        (0.5210648, "h:mm:ss.000 AM/PM", "12:30:19.999 PM"),
    ]);
}
