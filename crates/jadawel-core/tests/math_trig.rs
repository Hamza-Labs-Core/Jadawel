// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    model::{CellError, CellValue},
    EditSession,
};
mod cells;
use cells::*;

#[test]
fn math_to_twelve_significant_digits() {
    for (expr, want) in [
        ("SIN(1)", 0.8414709848078965_f64),
        ("COS(1)", 0.5403023058681398),
        ("TAN(1)", 1.5574077246549023),
        ("ATAN2(-1,1)", std::f64::consts::FRAC_PI_4 * 3.),
        ("ACOT(-1)", std::f64::consts::FRAC_PI_4 * 3.),
        ("ACOTH(2)", 0.5493061443340548),
        ("COTH(1)", 1.3130352854993313),
        ("CSC(1)", 1.1883951057781212),
        ("CSCH(1)", 0.8509181282393216),
        ("SECH(1)", 0.6480542736638854),
        ("SEC(1)", 1.8508157176809255),
        ("ASINH(2)", 1.4436354751788103),
        ("ACOSH(2)", 1.3169578969248166),
        ("ATANH(0.5)", 0.5493061443340548),
        ("MROUND(-7,-2)", -8.),
        ("QUOTIENT(-17,5)", -3.),
        ("ODD(-2)", -3.),
        ("EVEN(-2.01)", -4.),
        ("ISO.CEILING(-7,-2)", -6.),
        ("FACT(10)", 3628800.),
        ("GCD(48,18,30)", 6.),
        ("LCM(9,12,15)", 180.),
        ("DECIMAL(BASE(65535,16,6),16)", 65535.),
        ("SUMSQ({1,2,3})", 14.),
        ("DEGREES(ASIN(0.5))", 30.),
        ("DEGREES(ACOS(0.5))", 60.),
        ("DEGREES(ATAN(1))", 45.),
        ("SIN(RADIANS(30))", 0.5),
        ("TANH(1)", 0.7615941559557649),
        ("SINH(1)", 1.1752011936438014),
        ("COSH(1)", 1.5430806348152437),
        ("FLOOR.MATH(-5,2,1)", -4.),
        ("CEILING.MATH(-5,2,1)", -6.),
        ("FACTDOUBLE(9)", 945.),
        ("COMBIN(52,5)", 2598960.),
        ("COMBINA(4,3)", 20.),
        ("MULTINOMIAL(2,3,4)", 1260.),
        ("SERIESSUM(2,1,2,{1,2,3})", 114.),
        ("SUMX2MY2({3,4},{1,2})", 20.),
        ("SUMX2PY2({3,4},{1,2})", 30.),
        ("SUMXMY2({3,4},{1,2})", 8.),
        ("MDETERM({0,2;3,4})", -6.),
        ("SQRTPI(2)", 2.5066282746310002),
        ("AGGREGATE(14,6,{1,2,3}/{1,0,1},2)", 1.),
    ] {
        let s = session(&[("A1", &format!("={expr}"))]);
        let CellValue::Number(got) = value(&s, "A1") else {
            panic!("{expr}: {:?}", value(&s, "A1"))
        };
        assert!((got - want).abs() <= want.abs() * 5e-12, "{expr}: {got}");
    }
}

#[test]
fn forms_and_errors() {
    for (form, roman) in ["CDXCIX", "LDVLIV", "XDIX", "VDIV", "ID"]
        .iter()
        .enumerate()
    {
        let s = session(&[
            ("A1", &format!("=ROMAN(499,{form})")),
            ("B1", "=ARABIC(A1)"),
        ]);
        assert_eq!(shown(&s, "A1"), *roman);
        assert_eq!(shown(&s, "B1"), "499");
    }
    for (expr, error) in [
        ("MINVERSE({1,2;2,4})", CellError::Num),
        ("MINVERSE({1,2,3;4,5,6;7,8,9})", CellError::Num),
        ("MMULT({1,2},{1,2})", CellError::Value),
        ("ATAN2(0,0)", CellError::Div0),
        ("ACOSH(0)", CellError::Num),
        ("COT(0)", CellError::Div0),
        ("MROUND(-1,2)", CellError::Num),
        ("DECIMAL(\"2\",2)", CellError::Num),
        ("RANDBETWEEN(3,1)", CellError::Num),
    ] {
        assert_eq!(
            value(&session(&[("A1", &format!("={expr}"))]), "A1"),
            CellValue::Error(error),
            "{expr}"
        );
    }
}

#[test]
fn nested_totals_at_either_end_of_long_operator_chains() {
    let mut s = session(&[("A1", "2")]);
    put(
        &mut s,
        "A2",
        &format!("={}SUBTOTAL(9,A1)", "1+".repeat(128)),
    );
    put(
        &mut s,
        "A3",
        &format!("=AGGREGATE(9,0,A1){}", "+1".repeat(128)),
    );
    for (formula, expected) in [
        ("=SUBTOTAL(9,A1:A3)", "2"),
        ("=AGGREGATE(9,0,A1:A3)", "2"),
        ("=AGGREGATE(9,4,A1:A3)", "262"),
    ] {
        put(&mut s, "B1", formula);
        assert_eq!(shown(&s, "B1"), expected, "{formula}");
    }
}

#[test]
fn all_aggregate_options() {
    let mut s = session(&[
        ("A1", "2"),
        ("A2", "3"),
        ("A3", "=SUBTOTAL(9,A1:A2)"),
        ("A4", "=AGGREGATE(9,0,A1:A2)"),
        ("A5", "=1/0"),
    ]);
    s.hide_rows(0, 1..=1).unwrap();
    for (option, want) in [
        "#DIV/0!", "#DIV/0!", "5", "2", "#DIV/0!", "#DIV/0!", "15", "12",
    ]
    .iter()
    .enumerate()
    {
        put(&mut s, "B1", &format!("=AGGREGATE(9,{option},A1:A5)"));
        assert_eq!(shown(&s, "B1"), *want, "{option}");
    }
}

#[test]
fn matrices_survive_excel() {
    let s = session(&[
        ("A1", "=MINVERSE({4,7;2,6})"),
        ("D1", "=MMULT({1,2;3,4},MUNIT(2))"),
        ("G1", "=ARABIC(\"MCMXCIX\")"),
    ]);
    let mut s = EditSession::from_workbook(reopened(s.workbook()));
    s.recalculate_in_place_with_date(None).unwrap();
    for (address, want) in [
        ("A1", "0.6"),
        ("B1", "-0.7"),
        ("A2", "-0.2"),
        ("B2", "0.4"),
        ("D1", "1"),
        ("E2", "4"),
        ("G1", "1999"),
    ] {
        assert_eq!(shown(&s, address), want, "{address}");
    }
}

#[test]
fn volatile_calls_change_together() {
    let mut s = session(&[
        ("A1", "=RAND()"),
        ("B1", "=RANDBETWEEN(1,1000000000000)"),
        ("C1", "=RANDARRAY(2)"),
        ("D1", "=RAND()-RAND()"),
    ]);
    let sample = |s: &EditSession| ["A1", "B1", "C1", "C2"].map(|cell| value(s, cell));
    let first = sample(&s);
    s.recalculate_in_place_with_date(None).unwrap();
    for (a, b) in first.into_iter().zip(sample(&s)) {
        assert_ne!(a, b);
    }
    assert_ne!(value(&s, "D1"), CellValue::Number(0.));
}

#[test]
fn aggregate_statistics_and_filtered_rows() {
    let mut s = session(&[
        ("A1", "Amount"),
        ("A2", "1"),
        ("A3", "2"),
        ("A4", "2"),
        ("A5", "5"),
    ]);
    let expected = [
        2.5_f64,
        4.,
        4.,
        5.,
        1.,
        20.,
        3_f64.sqrt(),
        2.25_f64.sqrt(),
        10.,
        3.,
        2.25,
        2.,
        2.,
        2.,
        2.,
        1.75,
        1.75,
        1.25,
        1.25,
    ];
    for (op, want) in (1..=19).zip(expected) {
        let tail = match op {
            14 | 15 => ",2",
            16 | 18 => ",0.25",
            17 | 19 => ",1",
            _ => "",
        };
        put(&mut s, "C1", &format!("=AGGREGATE({op},0,A2:A5{tail})"));
        let CellValue::Number(got) = value(&s, "C1") else {
            panic!("operation {op}")
        };
        assert!((got - want).abs() < 1e-12, "operation {op}: {got}");
    }
    filter(&mut s, "A1:A5", 0, &["2"]);
    for option in 0..=7 {
        put(&mut s, "C1", &format!("=AGGREGATE(9,{option},A2:A5)"));
        assert_eq!(shown(&s, "C1"), "4");
    }
}

#[test]
fn roman_help_explains_both_directions() {
    for name in ["ROMAN", "ARABIC"] {
        let help = jadawel_core::formula::functions::function(name).unwrap();
        assert!(help.note(false).contains("Roman"));
        for term in ["MCMXCIX", "1999", "١٩٩٩", "لاتينية"] {
            assert!(help.note(true).contains(term));
        }
    }
}

#[test]
fn reopened_math_formulas_use_the_typed_names() {
    for name in [
        "ACOT",
        "ACOTH",
        "AGGREGATE",
        "ARABIC",
        "BASE",
        "CEILING.MATH",
        "CEILING.PRECISE",
        "COMBINA",
        "COT",
        "COTH",
        "CSC",
        "CSCH",
        "DECIMAL",
        "FLOOR.MATH",
        "FLOOR.PRECISE",
        "MUNIT",
        "RANDARRAY",
        "SEC",
        "SECH",
    ] {
        let example = jadawel_core::formula::functions::function(name)
            .unwrap()
            .example;
        let s = session(&[("H1", &format!("={example}"))]);
        let wb = reopened(s.workbook());
        assert_eq!(
            wb.sheets[0].get_cell(0, 7).unwrap().formula.as_deref(),
            Some(example),
            "{name}"
        );
    }
}
