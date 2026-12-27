// SPDX-License-Identifier: MPL-2.0
//! Workbook evaluation is offline, including when a formula contains a URL.
mod cells;
use cells::*;
use jadawel_core::formula::{functions::function, recalculate_workbook, EvalLimits};
use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::{parse_bytes, write_ods, write_xlsx, SecurityLimits};

#[test]
fn utf8_and_reserved_characters() {
    let s = session(&[
        ("A1", "س /?&=%#~._-"),
        ("B1", "=ENCODEURL(A1)"),
        ("B2", "=ENCODEURL(1/0)"),
    ]);
    assert_eq!(shown(&s, "B1"), "%D8%B3%20%2F%3F%26%3D%25%23~._-");
    assert_eq!(shown(&s, "B2"), "#DIV/0!");
}

#[test]
fn xml_paths_spill_in_document_order() {
    let s = session(&[
        ("A1", "<r><x id='a'>س &amp; ص</x><x id='b'>two</x></r>"),
        ("B1", r#"=FILTERXML(A1,"//x")"#),
        ("C1", r#"=FILTERXML(A1,"/r/x[2]/@id")"#),
        ("D1", r#"=FILTERXML(A1,"//x[@id='b']/text()")"#),
        ("E1", r#"=FILTERXML(A1,"//missing")"#),
        ("F1", r#"=FILTERXML("<r>","//r")"#),
        ("G1", r#"=FILTERXML("<!DOCTYPE r><r/>","//r")"#),
    ]);
    for (at, expected) in [
        ("B1", "س & ص"),
        ("B2", "two"),
        ("C1", "b"),
        ("D1", "two"),
        ("E1", "#VALUE!"),
        ("F1", "#VALUE!"),
        ("G1", "#VALUE!"),
    ] {
        assert_eq!(shown(&s, at), expected, "{at}");
    }
}

#[test]
fn saved_results_and_calls_survive_recalculation_and_both_formats() {
    let mut book = Workbook::new("Offline", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Offline");
    let names = [
        "CUBEKPIMEMBER",
        "CUBEMEMBER",
        "CUBEMEMBERPROPERTY",
        "CUBERANKEDMEMBER",
        "CUBESET",
        "CUBESETCOUNT",
        "CUBEVALUE",
        "WEBSERVICE",
        "STOCKHISTORY",
        "RTD",
        "CALL",
        "TRANSLATE",
        "IMAGE",
    ];
    for (row, name) in names.iter().enumerate() {
        let help = function(name).unwrap();
        assert!(help.note(true).contains('ا'));
        assert!(help
            .note(false)
            .contains(if *name == "IMAGE" { "browser" } else { "Excel" }));
        sheet.set_cell(
            row as u32,
            0,
            Cell {
                formula: Some(help.example.into()),
                value: if row % 2 == 0 {
                    CellValue::Text("محفوظ".into())
                } else {
                    CellValue::Number(123.5)
                },
                ..Cell::default()
            },
        );
    }
    book.sheets.push(sheet);
    let original = book.clone();
    let report = recalculate_workbook(&mut book, &EvalLimits::default()).unwrap();
    assert_eq!(report.unsupported_cells, names.len());
    for (file, bytes) in [
        ("a.xlsx", write_xlsx(&book).unwrap()),
        ("a.ods", write_ods(&book).unwrap()),
    ] {
        let mut loaded = parse_bytes(&bytes, Some(file), &SecurityLimits::default()).unwrap();
        recalculate_workbook(&mut loaded, &EvalLimits::default()).unwrap();
        for row in 0..names.len() as u32 {
            let before = original.sheets[0].get_cell(row, 0).unwrap();
            let after = loaded.sheets[0].get_cell(row, 0).unwrap();
            assert_eq!(after.value, before.value, "{file} row {row}");
            assert_eq!(
                jadawel_core::formula::shown_formula(after.formula.as_deref().unwrap()),
                before.formula.as_deref().unwrap(),
                "{file} row {row}"
            );
        }
    }
}

#[test]
fn local_results_and_spill_survive_excel_save() {
    let s = session(&[
        ("A1", r#"=ENCODEURL("a b")"#),
        ("B1", r#"=FILTERXML("<r><i>one</i><i>two</i></r>","//i")"#),
    ]);
    let bytes = saved(&s);
    let mut book = parse_bytes(&bytes, Some("web.xlsx"), &SecurityLimits::default()).unwrap();
    for pass in 0..2 {
        if pass == 1 {
            recalculate_workbook(&mut book, &EvalLimits::default()).unwrap();
        }
        let sheet = &book.sheets[0];
        for (row, col, expected) in [(0, 0, "a%20b"), (0, 1, "one"), (1, 1, "two")] {
            let cell = sheet.get_cell(row, col).unwrap();
            assert_eq!(cell.value.to_plain_string(), expected);
            if row == 0 {
                let formula = cell.formula.as_deref().unwrap();
                let original = s.workbook().sheets[0].get_cell(row, col).unwrap();
                assert_eq!(
                    jadawel_core::formula::shown_formula(formula),
                    jadawel_core::formula::shown_formula(original.formula.as_deref().unwrap())
                );
            }
        }
    }
}

#[test]
fn both_guides_explain_consent_and_saved_data() {
    for guide in [
        include_str!("../../../docs/guide/en/03-enter-and-edit.md"),
        include_str!("../../../docs/guide/ar/03-enter-and-edit.md"),
    ] {
        for term in [
            "ENCODEURL",
            "FILTERXML",
            "IMAGE",
            "F7",
            "Esc",
            "CUBE",
            "WEBSERVICE",
            "STOCKHISTORY",
            "RTD",
            "CALL",
            "TRANSLATE",
        ] {
            assert!(guide.contains(term), "{term}");
        }
    }
}
