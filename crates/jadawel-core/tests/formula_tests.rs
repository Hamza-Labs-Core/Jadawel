use chrono::NaiveDate;
use jadawel_core::formula::{
    evaluate_formula_str, evaluate_formula_str_at, recalculate_workbook, recalculate_workbook_at,
    EvalLimits,
};
use jadawel_core::model::{Cell, CellError, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::EditSession;

#[test]
fn injected_clock_drives_dates_and_fractional_time_in_both_epochs() {
    let noon = NaiveDate::from_ymd_opt(2024, 1, 1)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap();
    let limits = EvalLimits::default();
    let mut session = EditSession::new_blank(false);
    session.set_eval_time(Some(noon));
    session.set_cell_input(0, 0, 0, "=NOW()").unwrap();
    let mut wb = session.workbook().clone();
    assert_eq!(
        wb.sheets[0].get_cell(0, 0).unwrap().value,
        CellValue::Number(45292.5)
    );

    for (date_1904, day) in [(false, 45292.0), (true, 43830.0)] {
        wb.date_1904 = date_1904;
        for (formula, serial) in [
            ("TODAY()", day),
            ("HIJRI.TODAY()", day),
            ("NOW()", day + 0.5),
        ] {
            assert_eq!(
                evaluate_formula_str_at(&wb, 0, 0, 1, formula, &limits, Some(noon)),
                CellValue::Number(serial)
            );
            assert_eq!(
                evaluate_formula_str_at(&wb, 0, 0, 1, formula, &limits, None),
                CellValue::Error(CellError::Na)
            );
            #[cfg(target_arch = "wasm32")]
            assert_eq!(
                evaluate_formula_str(&wb, 0, 0, 1, formula, &limits),
                CellValue::Error(CellError::Na)
            );
        }
        recalculate_workbook_at(&mut wb, &limits, Some(noon)).unwrap();
        let report = recalculate_workbook_at(&mut wb, &limits, None).unwrap();
        assert_eq!(report.unsupported_cells, 1);
        assert_eq!(
            wb.sheets[0].get_cell(0, 0).unwrap().value,
            CellValue::Number(day + 0.5)
        );
    }

    // Uncached TODAY() without a clock must still flag incompleteness and prevent
    // dependent IFERROR / range formulas from overwriting their cached results.
    let mut wb = Workbook::new("Clock", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Clock");
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Empty,
            formula: Some("TODAY()".into()),
            ..Cell::default()
        },
    );
    sheet.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(45292.0),
            formula: Some("IFERROR(A1,0)".into()),
            ..Cell::default()
        },
    );
    sheet.set_cell(
        0,
        2,
        Cell {
            value: CellValue::Number(90584.0),
            formula: Some("SUM(A1:B1)".into()),
            ..Cell::default()
        },
    );
    wb.sheets.push(sheet);
    let report = recalculate_workbook_at(&mut wb, &limits, None).unwrap();
    assert!(report.incomplete());
    assert!(report.unsupported_cells >= 2);
    assert_eq!(
        wb.sheets[0].get_cell(0, 0).unwrap().value,
        CellValue::Error(CellError::Na)
    );
    assert_eq!(
        wb.sheets[0].get_cell(0, 1).unwrap().value,
        CellValue::Number(45292.0)
    );
    assert_eq!(
        wb.sheets[0].get_cell(0, 2).unwrap().value,
        CellValue::Number(90584.0)
    );
}

#[test]
fn formula_engine_functions_dependencies_and_hijri() {
    let mut wb = Workbook::new("CalcTest", SourceFormat::Xlsx);
    let mut s = Sheet::new("Data");

    // A1..A4 = 10, 20, 30, 40
    for r in 0..4 {
        s.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Number(((r + 1) * 10) as f64),
                ..Default::default()
            },
        );
    }
    // B1 = SUM(A1:A4) -> 100
    s.set_cell(
        0,
        1,
        Cell {
            formula: Some("SUM(A1:A4)".into()),
            ..Default::default()
        },
    );
    // B2 = AVERAGE(A1:A4) -> 25
    s.set_cell(
        1,
        1,
        Cell {
            formula: Some("AVERAGE(A1:A4)".into()),
            ..Default::default()
        },
    );
    // B3 = IF(B1>50, B1*1.15, 0) -> 115
    s.set_cell(
        2,
        1,
        Cell {
            formula: Some("IF(B1>50, B1*1.15, 0)".into()),
            ..Default::default()
        },
    );
    // B4 = SUMIF(A1:A4, ">20") -> 70
    s.set_cell(
        3,
        1,
        Cell {
            formula: Some("SUMIF(A1:A4, \">20\")".into()),
            ..Default::default()
        },
    );

    // Hijri formula chain:
    // C1 = HIJRI.DATE(1447, 9, 1) -> Excel serial for 2026-02-18 (46071)
    s.set_cell(
        0,
        2,
        Cell {
            formula: Some("HIJRI.DATE(1447, 9, 1)".into()),
            ..Default::default()
        },
    );
    // C2 = HIJRI.YEAR(C1) -> 1447
    s.set_cell(
        1,
        2,
        Cell {
            formula: Some("HIJRI.YEAR(C1)".into()),
            ..Default::default()
        },
    );
    // C3 = HIJRI.MONTH.NAME(C1, "ar") -> "رمضان"
    s.set_cell(
        2,
        2,
        Cell {
            formula: Some("HIJRI.MONTH.NAME(C1, \"ar\")".into()),
            ..Default::default()
        },
    );
    // C4 = HIJRI.TEXT(C1, "ar") -> "1 رمضان 1447 هـ"
    s.set_cell(
        3,
        2,
        Cell {
            formula: Some("HIJRI.TEXT(C1, \"ar\")".into()),
            ..Default::default()
        },
    );
    // C5 = YEAR(C1) -> 2026
    s.set_cell(
        4,
        2,
        Cell {
            formula: Some("YEAR(C1)".into()),
            ..Default::default()
        },
    );

    // Lookup table: D1:E2
    s.set_cell(
        0,
        3,
        Cell {
            value: CellValue::Text("SAR".into()),
            ..Default::default()
        },
    );
    s.set_cell(
        0,
        4,
        Cell {
            value: CellValue::Number(3.75),
            ..Default::default()
        },
    );
    s.set_cell(
        1,
        3,
        Cell {
            value: CellValue::Text("EUR".into()),
            ..Default::default()
        },
    );
    s.set_cell(
        1,
        4,
        Cell {
            value: CellValue::Number(0.92),
            ..Default::default()
        },
    );
    s.set_cell(
        2,
        3,
        Cell {
            formula: Some("VLOOKUP(\"SAR\", D1:E2, 2, FALSE)".into()),
            ..Default::default()
        },
    );
    s.set_cell(
        3,
        3,
        Cell {
            formula: Some("XLOOKUP(\"EUR\", D1:D2, E1:E2)".into()),
            ..Default::default()
        },
    );

    wb.sheets.push(s);
    let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
    assert_eq!(report.circular_cells, 0);

    let sh = &wb.sheets[0];
    assert_eq!(sh.get_cell(0, 1).unwrap().value, CellValue::Number(100.0));
    assert_eq!(sh.get_cell(1, 1).unwrap().value, CellValue::Number(25.0));
    assert!((sh.get_cell(2, 1).unwrap().value.as_f64().unwrap() - 115.0).abs() < 1e-9);
    assert_eq!(sh.get_cell(3, 1).unwrap().value, CellValue::Number(70.0));

    assert_eq!(sh.get_cell(0, 2).unwrap().value, CellValue::Number(46071.0));
    assert_eq!(sh.get_cell(1, 2).unwrap().value, CellValue::Number(1447.0));
    assert_eq!(
        sh.get_cell(2, 2).unwrap().value,
        CellValue::Text("رمضان".into())
    );
    assert_eq!(
        sh.get_cell(3, 2).unwrap().value,
        CellValue::Text("1 رمضان 1447 هـ".into())
    );
    assert_eq!(sh.get_cell(4, 2).unwrap().value, CellValue::Number(2026.0));

    assert_eq!(sh.get_cell(2, 3).unwrap().value, CellValue::Number(3.75));
    assert_eq!(sh.get_cell(3, 3).unwrap().value, CellValue::Number(0.92));
}

#[test]
fn circular_references_and_external_refs_and_recursion_limits() {
    let mut wb = Workbook::new("Safety", SourceFormat::Xlsx);
    let mut s = Sheet::new("Sheet1");
    // A1 -> B1 -> A1 cycle
    s.set_cell(
        0,
        0,
        Cell {
            formula: Some("B1+1".into()),
            ..Default::default()
        },
    );
    s.set_cell(
        0,
        1,
        Cell {
            formula: Some("A1+1".into()),
            ..Default::default()
        },
    );
    // Another workbook is never read, so nobody knows the result.
    s.set_cell(
        1,
        0,
        Cell {
            formula: Some("'[secret.xlsx]Sheet1'!A1 + 5".into()),
            ..Default::default()
        },
    );
    wb.sheets.push(s);

    let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
    assert_eq!(report.circular_cells, 2);
    assert_eq!(
        wb.sheets[0].get_cell(0, 0).unwrap().value,
        CellValue::Error(CellError::Circular)
    );
    assert_eq!(
        wb.sheets[0].get_cell(0, 1).unwrap().value,
        CellValue::Error(CellError::Circular)
    );
    assert_eq!(
        wb.sheets[0].get_cell(1, 0).unwrap().value,
        CellValue::Error(CellError::Unknown)
    );

    // Deeply nested formula hits recursion depth guard safely without stack overflow
    let deep = format!("{}1{}", "(".repeat(200), ")".repeat(200));
    let val = evaluate_formula_str(&wb, 0, 5, 5, &deep, &EvalLimits::default());
    assert!(matches!(val, CellValue::Error(_)));
}
