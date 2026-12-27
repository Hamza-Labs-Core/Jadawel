// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    calculation::{Calculation, Mode},
    parse_bytes, write_ods, write_xlsx, CellValue, EditSession, SecurityLimits,
};

fn value(s: &EditSession, sheet: usize, col: u32) -> CellValue {
    s.workbook().sheets[sheet]
        .get_cell(0, col)
        .unwrap()
        .value
        .clone()
}
#[test]
fn manual_keeps_other_sheets_cached_until_workbook_calculation() {
    let mut s = EditSession::new_blank(false);
    s.add_sheet("Other", false).unwrap();
    s.set_cell_input(0, 0, 0, "2").unwrap();
    s.set_cell_input(0, 0, 1, "=A1*3").unwrap();
    s.set_cell_input(1, 0, 0, "4").unwrap();
    s.set_cell_input(1, 0, 1, "=A1*2").unwrap();
    s.set_calculation(Calculation {
        mode: Mode::Manual,
        ..Default::default()
    })
    .unwrap();
    s.set_cell_input(0, 0, 0, "3").unwrap();
    s.set_cell_input(1, 0, 0, "5").unwrap();
    assert_eq!(value(&s, 0, 1), CellValue::Number(6.));
    s.calculate_sheet(0).unwrap();
    assert_eq!(value(&s, 0, 1), CellValue::Number(9.));
    assert_eq!(value(&s, 1, 1), CellValue::Number(8.));
    assert!(s.workbook().needs_calculation);
    s.recalculate_with_date(None).unwrap();
    assert_eq!(value(&s, 1, 1), CellValue::Number(10.));
    assert!(!s.workbook().needs_calculation);
    s.set_calculation(Calculation {
        mode: Mode::AutoNoTable,
        ..Default::default()
    })
    .unwrap();
    s.set_cell_input(1, 0, 0, "6").unwrap();
    assert_eq!(value(&s, 1, 1), CellValue::Number(12.));
}

#[test]
fn cycles_follow_edges_and_exclude_readers() {
    let mut s = EditSession::new_blank(false);
    for (col, input) in ["=C1", "=A1", "=B1", "=B1+1"].iter().enumerate() {
        s.set_cell_input(0, 0, col as u32, input).unwrap();
    }
    assert_eq!(
        s.workbook().circular_path,
        [(0, 0, 0), (0, 0, 2), (0, 0, 1), (0, 0, 0)]
    );
    assert_eq!(s.recalc_report().circular_cells, 3);
    s.set_cell_input(0, 0, 0, "4").unwrap();
    assert!(s.workbook().circular_path.is_empty());
    assert_eq!(value(&s, 0, 3), CellValue::Number(5.));
}

#[test]
fn convergence_and_limit_use_last_round_and_refresh_readers() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "=(A1+2)/2").unwrap();
    s.set_cell_input(0, 0, 1, "=A1*4").unwrap();
    s.set_calculation(Calculation {
        iterate: true,
        delta: 0.25,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(value(&s, 0, 0), CellValue::Number(1.75));
    assert_eq!(value(&s, 0, 1), CellValue::Number(7.));
    assert!(s.workbook().circular_path.is_empty());
    s.set_calculation(Calculation {
        iterate: true,
        count: 3,
        delta: 0.,
        ..Default::default()
    })
    .unwrap();
    s.set_cell_input(0, 0, 0, "=A1+1").unwrap();
    assert_eq!(value(&s, 0, 0), CellValue::Number(3.));
}

#[test]
fn precision_applies_to_constants_and_intermediate_results() {
    let mut s = EditSession::new_blank(false);
    for (i, a) in ["1.235", "=A1/3", "=B1*100"].iter().enumerate() {
        s.set_cell_input(0, 0, i as u32, a).unwrap();
    }
    let mut wb = s.workbook().clone();
    let mut style = wb.style(0).clone();
    style.num_fmt_code = Some("0.00".into());
    let id = wb.add_style(style);
    for col in 0..2 {
        wb.sheets[0].get_cell_mut(0, col).unwrap().style_id = id;
    }
    let mut s = EditSession::from_workbook(wb);
    s.set_calculation(Calculation {
        full_precision: false,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(value(&s, 0, 0), CellValue::Number(1.24));
    assert_eq!(value(&s, 0, 1), CellValue::Number(0.41));
    assert_eq!(value(&s, 0, 2), CellValue::Number(41.));
}

#[test]
fn settings_survive_fresh_and_preserved_files() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "1").unwrap();
    for mode in [Mode::Manual, Mode::AutoNoTable, Mode::Automatic] {
        let c = Calculation {
            mode,
            iterate: true,
            count: 27,
            delta: 0.00004,
            full_precision: false,
        };
        s.set_calculation(c).unwrap();
        let bytes = write_xlsx(s.workbook()).unwrap();
        s = EditSession::open(&bytes, Some("book.xlsx"), &SecurityLimits::default()).unwrap();
        assert_eq!(s.workbook().calculation, c);
    }
    let bytes = write_ods(s.workbook()).unwrap();
    let wb = parse_bytes(&bytes, Some("book.ods"), &SecurityLimits::default()).unwrap();
    assert_eq!(wb.calculation, s.workbook().calculation);
}

#[test]
fn coupled_loop_converges_before_its_reader() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "=(B1+1)/2").unwrap();
    s.set_cell_input(0, 0, 1, "=(A1+1)/2").unwrap();
    s.set_cell_input(0, 0, 2, "=A1+B1").unwrap();
    s.set_calculation(Calculation {
        iterate: true,
        delta: 1e-8,
        ..Default::default()
    })
    .unwrap();
    let CellValue::Number(total) = value(&s, 0, 2) else {
        panic!("expected a numeric result")
    };
    assert!((total - 2.).abs() < 1e-7);
    assert_eq!(s.recalc_report().circular_cells, 0);
    assert!(s.undo());
    assert_eq!(s.workbook().calculation, Calculation::default());
    assert_eq!(s.recalc_report().circular_cells, 2);
}

#[test]
fn manual_xlsx_keeps_cached_values_and_explicit_flags() {
    use std::io::{Cursor, Read};
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "1").unwrap();
    s.set_cell_input(0, 0, 1, "=A1+1").unwrap();
    s.set_calculation(Calculation {
        mode: Mode::Manual,
        iterate: true,
        full_precision: false,
        ..Default::default()
    })
    .unwrap();
    s.set_cell_input(0, 0, 0, "7").unwrap();
    let bytes = write_xlsx(s.workbook()).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    let mut xml = String::new();
    zip.by_name("xl/workbook.xml")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let calc = doc
        .descendants()
        .find(|n| n.has_tag_name("calcPr"))
        .unwrap();
    for (key, expected) in [
        ("calcMode", "manual"),
        ("iterate", "1"),
        ("iterateCount", "100"),
        ("iterateDelta", "0.001"),
        ("fullPrecision", "0"),
    ] {
        assert_eq!(calc.attribute(key), Some(expected));
    }
    let mut reopened =
        EditSession::open(&bytes, Some("book.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(value(&reopened, 0, 1), CellValue::Number(2.));
    reopened.recalculate_with_date(None).unwrap();
    assert_eq!(value(&reopened, 0, 1), CellValue::Number(8.));
}

#[test]
fn chains_keep_their_order_and_nesting_limits() {
    use jadawel_core::formula::{evaluate_formula_str, parse_formula, EvalLimits};
    let s = EditSession::new_blank(false);
    let limits = EvalLimits {
        max_depth: 2,
        ..EvalLimits::default()
    };
    let eval = |text: &str| evaluate_formula_str(s.workbook(), 0, 0, 0, text, &limits);
    assert_eq!(
        eval(&format!("10{}", "-2+1".repeat(100))),
        CellValue::Number(-90.)
    );
    assert_eq!(
        eval(&format!("8{}", "/2*2".repeat(100))),
        CellValue::Number(8.)
    );
    assert_eq!(
        eval(&format!("TRUE{}", "=TRUE".repeat(100))),
        CellValue::Bool(true)
    );
    assert_eq!(eval("2^3^2"), CellValue::Number(64.));
    for start in ["(", "ABS("] {
        let deep = format!("{}1{}", start.repeat(65), ")".repeat(65));
        assert!(parse_formula(&deep, 64).is_err());
    }
    assert!(parse_formula(&format!("1{}", "%".repeat(4096)), 64).is_err());
}

#[test]
fn long_chains_survive_edit_shift_and_two_file_round_trips() {
    use jadawel_core::parser::xlsx::shift_formula_refs;
    for terms in [100, 1500, 4096] {
        let mut s = EditSession::new_blank(false);
        s.set_cell_input(0, 0, 0, "1").unwrap();
        s.set_cell_input(0, 0, 1, "2").unwrap();
        let formulas = ["+", "*", "&"].map(|op| {
            let term = if terms == 4096 { "1" } else { "A1" };
            let formula = format!("{}B1", format!("{term}{op}").repeat(terms - 1));
            if terms == 4096 {
                assert_eq!(formula.len(), 8192);
            }
            assert_eq!(
                shift_formula_refs(&formula, 1, 0),
                formula.replace("A1", "A2").replace("B1", "B2")
            );
            formula
        });
        for (i, formula) in formulas.iter().enumerate() {
            s.set_cell_input(0, 0, i as u32 + 2, &format!("={formula}"))
                .unwrap();
        }
        for name in ["book.xlsx", "book.ods"] {
            let mut current = EditSession::from_workbook(s.workbook().clone());
            for n in [3, 4] {
                let bytes = if name.ends_with(".ods") {
                    write_ods(current.workbook())
                } else {
                    write_xlsx(current.workbook())
                }
                .unwrap();
                current =
                    EditSession::open(&bytes, Some(name), &SecurityLimits::default()).unwrap();
                for (i, formula) in formulas.iter().enumerate() {
                    assert_eq!(
                        current.workbook().sheets[0]
                            .get_cell(0, i as u32 + 2)
                            .unwrap()
                            .formula
                            .as_deref(),
                        Some(formula.as_str())
                    );
                }
                current.set_cell_input(0, 0, 1, &n.to_string()).unwrap();
                assert_eq!(
                    value(&current, 0, 2),
                    CellValue::Number((terms - 1 + n) as f64)
                );
                assert_eq!(value(&current, 0, 3), CellValue::Number(n as f64));
                assert_eq!(
                    value(&current, 0, 4),
                    CellValue::Text(format!("{}{n}", "1".repeat(terms - 1)).into())
                );
            }
        }
    }
}
