// SPDX-License-Identifier: MPL-2.0
mod cells;
use cells::*;
use jadawel_core::formula::{evaluate_formula_str, recalculate_workbook, EvalLimits};
use jadawel_core::model::{CellError, CellValue};
use jadawel_core::{parse_bytes, SecurityLimits};
use std::io::{Cursor, Read};

fn check(cases: &[(&str, f64, f64)]) {
    let s = session(&[]);
    for &(formula, expected, tolerance) in cases {
        let result = evaluate_formula_str(s.workbook(), 0, 50, 50, formula, &EvalLimits::default());
        assert!(
            matches!(result, CellValue::Number(n) if (n-expected).abs() < tolerance),
            "{formula}: {result:?}, expected {expected}"
        );
    }
}

#[test]
fn loans_leases_and_savings() {
    check(&[
        ("PMT(0.08/12,10,10000)", -1037.03, 0.005),
        ("PMT(0.08/12,10,10000,,1)", -1030.16, 0.005),
        ("PMT(0,10,1000,-50)", -95., 1e-10),
        ("PV(0.1,10000,-100)", 1000., 1e-9),
        ("IPMT(0.1,10000,10000,1000)", -100. / 11., 1e-9),
        (
            "IPMT(0.01,24,48,5000,-100,1)+PPMT(0.01,24,48,5000,-100,1)-PMT(0.01,48,5000,-100,1)",
            0.,
            1e-9,
        ),
        ("IPMT(0.1,1,3,1000,,1)", 0., 1e-10),
        ("IPMT(0.1,2,3,1000,,1)", -63.44410876, 1e-8),
        ("PPMT(0.1,1,3,1000)", -302.1148036254, 1e-9),
        ("CUMIPMT(0.09/12,360,125000,13,24,0)", -11135.23, 0.005),
        ("CUMPRINC(0.09/12,360,125000,13,24,0)", -934.1071234, 1e-6),
        ("CUMPRINC(0.01,48,5000,1,48,1)", -5000., 1e-8),
        ("PV(0.01,48,PMT(0.01,48,5000,-100,1),-100,1)", 5000., 1e-8),
        ("FV(0.01,48,PMT(0.01,48,5000,-100,1),5000,1)", -100., 1e-8),
        ("NPER(0.01,PMT(0.01,48,5000,-100,1),5000,-100,1)", 48., 1e-9),
        ("RATE(360,PMT(0.005,360,200000),200000)", 0.005, 1e-10),
        ("RATE(10,-100,1000)", 0., 1e-10),
        ("RATE(2,0,-100,81,0,-0.2)", -0.1, 1e-10),
        ("NOMINAL(EFFECT(0.06,12.8),12)", 0.06, 1e-12),
        ("PDURATION(RRI(10,100,180),100,180)", 10., 1e-10),
        ("FVSCHEDULE(100,{0.1,0.2,-0.1})", 118.8, 1e-10),
    ]);
}

#[test]
fn periodic_and_dated_returns() {
    let s = session(&[
        ("A1", "110"),
        ("A2", "TRUE"),
        ("A3", "skip"),
        ("A5", "121"),
        ("B1", "=NPV(0.1,A1:A5)"),
    ]);
    assert!(matches!(value(&s,"B1"),CellValue::Number(n) if (n-200.).abs()<1e-9));
    check(&[
        ("IRR({-100,230,-132},0.05)", 0.1, 1e-9),
        ("IRR({-100,230,-132},0.3)", 0.2, 1e-9),
        (
            "MIRR({-120000,39000,30000,21000,37000,46000},0.1,0.12)",
            0.12609413,
            1e-8,
        ),
        (
            "XNPV(0.09,{-10000,2750,4250,3250,2750},{39448,39508,39751,39859,39904})",
            2086.65,
            0.005,
        ),
        (
            "XIRR({-10000,2750,4250,3250,2750},{39448,39508,39751,39859,39904})",
            0.373362535,
            5e-9,
        ),
        ("XNPV(0.1,{-200,121,110},{1.9,731,366})", 0., 1e-10),
    ]);
}

#[test]
fn depreciation_schedules() {
    check(&[
        ("SLN(30000,7500,10)", 2250., 1e-10),
        ("SYD(30000,7500,10,10)", 409.09, 0.005),
        ("DB(1000000,100000,6,1,7)", 186083.33, 0.005),
        ("DB(1000000,100000,6,7,7)", 15845.10, 0.005),
        ("DDB(2400,300,10,10)", 22.1225472, 1e-8),
        ("VDB(2400,300,120,6,18)", 396.31, 0.005),
        ("VDB(2400,300,10,0,0.875,1.5)", 315., 1e-9),
        ("VDB(1000,0,5,3,5)", 216., 1e-9),
        ("VDB(1000,0,5,3,5,2,TRUE)", 138.24, 1e-9),
    ]);
}

#[test]
fn invalid_terms_and_unsolvable_cash_flows() {
    use CellError::{Div0, Num, Value};
    let s = session(&[]);
    for (formula, error) in [
        ("PMT(0,0,10)", Div0),
        ("PMT(1,2)", Value),
        ("PV(\"bad\",1,2)", Value),
        ("IPMT(0.1,0,2,3)", Num),
        ("PPMT(0.1,3,2,3)", Num),
        ("CUMIPMT(0,10,100,1,2,0)", Num),
        ("CUMPRINC(0.1,10,100,2,1,0)", Num),
        ("CUMIPMT(0.1,10,100,1,11,0)", Num),
        ("CUMPRINC(0.1,10,100,1,2,2)", Num),
        ("RATE(2,1,1)", Num),
        ("IRR({1,2})", Num),
        ("IRR({-1,1,-1})", Num),
        ("MIRR({1,2},0.1,0.1)", Div0),
        ("NPV(-1,10)", Div0),
        ("XIRR({-1,2},{5,4})", Num),
        ("XNPV(0.1,{-1,2},{1,2,3})", Num),
        ("XIRR({-1,2},{1,\"bad\"})", Value),
        ("XIRR({-1,2},{1,1})", Num),
        ("EFFECT(0,12)", Num),
        ("NOMINAL(0.05,0)", Num),
        ("RRI(0,1,2)", Num),
        ("PDURATION(0,1,2)", Num),
        ("FVSCHEDULE(1,{\"a\",2})", Value),
        ("SLN(1,0,0)", Div0),
        ("SYD(1,0,2,3)", Num),
        ("DB(10,1,2,1,13)", Num),
        ("DDB(10,1,2,1,0)", Num),
        ("VDB(10,1,2,2,1)", Num),
    ] {
        assert_eq!(
            evaluate_formula_str(s.workbook(), 0, 50, 50, formula, &EvalLimits::default()),
            CellValue::Error(error),
            "{formula}"
        );
    }
}

#[test]
fn excel_prefixes_and_cached_results() {
    let s = session(&[
        ("A1", "=RRI(2,100,121)"),
        ("A2", "=PDURATION(0.1,100,121)"),
        ("A3", "=PMT(0,2,100)"),
    ]);
    let bytes = saved(&s);
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    let mut xml = String::new();
    zip.by_name("xl/worksheets/sheet1.xml")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    assert!(
        xml.contains("_xlfn.RRI(")
            && xml.contains("_xlfn.PDURATION(")
            && !xml.contains("_xlfn.PMT(")
    );
    let mut book = parse_bytes(&bytes, None, &SecurityLimits::default()).unwrap();
    for recalc in [false, true] {
        if recalc {
            assert_eq!(
                recalculate_workbook(&mut book, &EvalLimits::default())
                    .unwrap()
                    .unsupported_cells,
                0
            );
        }
        for (row, expected) in (0..).zip([0.1, 2., -50.]) {
            let cell = book.sheets[0].get_cell(row, 0).unwrap();
            assert!(!cell.formula.as_ref().unwrap().contains("_xlfn."));
            assert!(matches!(&cell.value,CellValue::Number(n) if (n-expected).abs()<1e-9));
        }
    }
}
