// SPDX-License-Identifier: MPL-2.0
//! Every function that is offered while typing is really worked out.
use jadawel_core::formula::functions::{functions, EXAMPLE_SHEET};
use jadawel_core::model::{CellError, CellValue};
use jadawel_core::typing::Region;
use jadawel_core::EditSession;

mod cells;
use cells::*;

#[test]
fn every_example_has_a_result() {
    let mut s = session(&[("F1", "=1+1")]);
    for (row, texts) in (1..).zip(EXAMPLE_SHEET) {
        for (col, text) in ["A", "B", "C", "D"].into_iter().zip(texts) {
            put(&mut s, &format!("{col}{row}"), text);
        }
    }
    let mut failed = Vec::new();
    for function in functions() {
        let mut s = EditSession::from_workbook(s.workbook().clone());
        // `FIXED` writes its text with the signs of the region.
        s.set_region(Region {
            has_decimal_comma: Some(false),
            thousands: Some(','),
            ..Region::default()
        });
        put(&mut s, "H1", &format!("={}", function.example));
        let value = value(&s, "H1");
        let is_wanted = match &value {
            CellValue::Error(error) => *error == CellError::Na && function.name == "NA",
            CellValue::Empty => false,
            _ => true,
        };
        let is_about_it = function.example.starts_with(&format!("{}(", function.name));
        if !is_wanted || !is_about_it {
            failed.push(format!("{}: {value:?}", function.example));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn true_and_false_can_have_brackets() {
    let s = session(&[
        ("A1", "=TRUE()"),
        ("A2", "=false( )"),
        ("A3", "=IF(TRUE(),1,2)"),
        ("A4", "=AND(TRUE(),NOT(FALSE()))"),
        ("A5", "=TRUE()+1"),
        ("A6", "=TRUE(1)"),
    ]);
    assert_eq!(value(&s, "A1"), CellValue::Bool(true));
    assert_eq!(value(&s, "A2"), CellValue::Bool(false));
    assert_eq!(value(&s, "A3"), CellValue::Number(1.));
    assert_eq!(value(&s, "A4"), CellValue::Bool(true));
    assert_eq!(value(&s, "A5"), CellValue::Number(2.));
    assert!(matches!(value(&s, "A6"), CellValue::Error(_)));
}
