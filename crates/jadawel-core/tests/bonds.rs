// SPDX-License-Identifier: MPL-2.0
use jadawel_core::formula::{evaluate_formula_str, recalculate_workbook, EvalLimits};
use jadawel_core::model::{Cell, CellError, CellValue, Workbook};
use jadawel_core::{parse_bytes, write_ods, write_xlsx, EditSession, SecurityLimits};

fn value(book: &Workbook, formula: &str) -> CellValue {
    evaluate_formula_str(book, 0, 50, 50, formula, &EvalLimits::default())
}
fn close(v: &CellValue, expected: f64, tolerance: f64, formula: &str) {
    assert!(
        matches!(v, CellValue::Number(x) if (x - expected).abs() < tolerance),
        "{formula}: {v:?} expected {expected}"
    );
}

#[test]
fn microsoft_examples_survive_save_and_recalculation() {
    // Microsoft Support examples, with tolerances at the published precision.
    #[rustfmt::skip]
    let cases = [
        ("ACCRINT(39508,39691,39569,0.1,1000,2,0)", 16.666667, 1e-6),
        ("ACCRINT(DATE(2008,3,5),39691,39569,0.1,,2,0,FALSE)", 15.555556, 1e-6),
        ("PRICE(DATE(2008,2,15),DATE(2017,11,15),0.0575,0.065,100,2)", 94.63, 0.005),
        ("YIELD(DATE(2008,2,15),DATE(2016,11,15),0.0575,95.04287,100,2)", 0.065, 1e-7),
        ("DURATION(DATE(2018,7,1),DATE(2048,1,1),0.08,0.09,2,1)", 10.9191453, 1e-7),
        ("ODDFPRICE(DATE(2008,11,11),DATE(2021,3,1),DATE(2008,10,15),DATE(2009,3,1),0.0785,0.0625,100,2,1)", 113.60, 0.005),
        ("ODDFYIELD(DATE(2008,11,11),DATE(2021,3,1),DATE(2008,10,15),DATE(2009,3,1),0.0575,84.5,100,2)", 0.0772, 0.00005),
        ("ODDLPRICE(DATE(2008,2,7),DATE(2008,6,15),DATE(2007,10,15),0.0375,0.0405,100,2)", 99.88, 0.005),
        ("ODDLYIELD(DATE(2008,4,20),DATE(2008,6,15),DATE(2007,12,24),0.0375,99.875,100,2)", 0.04519, 0.00001),
        ("PRICEMAT(DATE(2008,2,15),DATE(2008,4,13),DATE(2007,11,11),0.061,0.061)", 99.98, 0.005),
        ("TBILLPRICE(DATE(2008,3,31),DATE(2008,6,1),0.09)", 98.45, 1e-9),
        ("TBILLEQ(DATE(2008,3,31),DATE(2008,6,1),0.0914)", 0.0942, 0.00005),
        ("TBILLYIELD(DATE(2008,3,31),DATE(2008,6,1),98.45)", 0.0914, 0.00005),
        ("AMORDEGRC(2400,39679,39813,300,1,0.15,1)", 776., 1e-9),
        ("AMORLINC(2400,39679,39813,300,1,0.15,1)", 360., 1e-9),
    ];
    let mut wb = EditSession::new_blank(true).workbook().clone();
    for (row, (f, _, _)) in (0..).zip(cases) {
        wb.sheets[0].set_cell(
            row,
            0,
            Cell {
                formula: Some(f.into()),
                ..Cell::default()
            },
        );
    }
    let limits = EvalLimits::default();
    assert_eq!(
        recalculate_workbook(&mut wb, &limits)
            .unwrap()
            .unsupported_cells,
        0
    );
    for bytes in [write_xlsx(&wb).unwrap(), write_ods(&wb).unwrap()] {
        let mut loaded = parse_bytes(&bytes, None, &SecurityLimits::default()).unwrap();
        for recalc in [false, true] {
            if recalc {
                assert_eq!(
                    recalculate_workbook(&mut loaded, &limits)
                        .unwrap()
                        .unsupported_cells,
                    0
                );
            }
            for (row, (f, n, t)) in (0..).zip(cases) {
                let cell = loaded.sheets[0].get_cell(row, 0).unwrap();
                assert!(cell.formula.is_some(), "{f}");
                close(&cell.value, n, t, f);
            }
        }
    }
}

#[test]
fn month_end_and_inverse_prices() {
    let mut wb = EditSession::new_blank(false).workbook().clone();
    for epoch in [false, true] {
        wb.date_1904 = epoch;
        for (b, days) in [180., 184., 180., 182.5, 180.].into_iter().enumerate() {
            let dates = "DATE(2024,3,1),DATE(2025,8,31)";
            for (name, n) in [
                ("COUPDAYS", days),
                ("COUPNUM", 3.),
                ("COUPPCD", if epoch { 43889. } else { 45351. }),
            ] {
                let f = format!("{name}({dates},2,{b})");
                close(&value(&wb, &f), n, 1e-9, &f);
            }
            for freq in [1, 2, 4] {
                let f = format!(
                    "YIELD({dates},0.04,PRICE({dates},0.04,0.052,100,{freq},{b}),100,{freq},{b})"
                );
                close(&value(&wb, &f), 0.052, 1e-10, &f);
            }
        }
    }
}
#[test]
fn invalid_terms() {
    use CellError::*;
    let wb = EditSession::new_blank(false).workbook().clone();
    for (f, e) in [
        ("COUPNUM(40000,40000,2)", Num),
        ("COUPNUM(40000,41000,3)", Num),
        ("DISC(40000,41000,95,100,5)", Num),
        ("TBILLEQ(40000,40400,0.1)", Num),
        ("DOLLARDE(1,0.5)", Div0),
        ("DOLLARFR(1,-1)", Num),
        ("PRICE(1,2)", Value),
        ("YIELD(40000,41000,0.04,0,100,2)", Num),
        ("ACCRINTM(40000,41000,1/0)", Div0),
        ("RECEIVED(40000,40360,100,1,2)", Num),
    ] {
        assert_eq!(value(&wb, f), CellValue::Error(e), "{f}");
    }
}

#[test]
fn every_financial_function_has_localized_help_and_a_file_example() {
    use jadawel_core::formula::functions::{choices, functions, Kind};
    let guides = [
        include_str!("../../../docs/guide/en/03-enter-and-edit.md"),
        include_str!("../../../docs/guide/ar/03-enter-and-edit.md"),
    ];
    let mut book = EditSession::new_blank(false).workbook().clone();
    let entries: Vec<_> = functions()
        .iter()
        .filter(|f| f.kind == Kind::Financial)
        .collect();
    assert_eq!(entries.len(), 55);
    for (row, f) in (0..).zip(&entries) {
        for guide in guides {
            assert!(guide.contains(f.name), "{}", f.name);
        }
        for (index, arg) in f.arguments(0, false).iter().enumerate() {
            let expected = match arg.name.as_str() {
                "basis" => 5,
                "frequency" => 3,
                "type" | "no_switch" => 2,
                _ => continue,
            };
            let options = choices(f.name, index);
            assert_eq!(options.len(), expected, "{}", f.name);
            assert!(options.iter().all(|o| o.note(true) != o.note(false)));
        }
        book.sheets[0].set_cell(
            row,
            0,
            Cell {
                formula: Some(f.example.into()),
                ..Cell::default()
            },
        );
    }
    let limits = EvalLimits::default();
    assert_eq!(
        recalculate_workbook(&mut book, &limits)
            .unwrap()
            .unsupported_cells,
        0
    );
    for bytes in [write_xlsx(&book).unwrap(), write_ods(&book).unwrap()] {
        let mut loaded = parse_bytes(&bytes, None, &SecurityLimits::default()).unwrap();
        assert_eq!(
            recalculate_workbook(&mut loaded, &limits)
                .unwrap()
                .unsupported_cells,
            0
        );
        for (row, f) in (0..).zip(&entries) {
            let cell = loaded.sheets[0].get_cell(row, 0).unwrap();
            assert_eq!(cell.formula.as_deref(), Some(f.example));
            close(
                &cell.value,
                match book.sheets[0].get_cell(row, 0).unwrap().value {
                    CellValue::Number(n) => n,
                    _ => panic!("{}", f.name),
                },
                1e-8,
                f.name,
            );
        }
    }
}

#[test]
fn accrual_start_and_frequency_truncation() {
    let book = EditSession::new_blank(false).workbook().clone();
    for (f, n) in [
        ("ACCRINT(44927,45292,45474,0.08,1000,2,0,FALSE)", 40.),
        ("ACCRINT(44927,45292,45474,0.08,1000,2)", 120.),
        ("COUPNUM(45292.5,45658.9,2.9,0.9)", 2.),
        ("DOLLARDE(-1.02,16)", -1.125),
        ("PRICE(45474,45658,0.04,0.08,100,1)", 104. / 1.04 - 2.),
        ("AMORLINC(100,45292,45658,10,4,0.2)", 10.),
        ("AMORLINC(100,45292,45658,10,5,0.2)", 0.),
    ] {
        close(&value(&book, f), n, 1e-9, f);
    }
}
