// SPDX-License-Identifier: MPL-2.0
//! Every function that is offered while typing is really worked out.
use jadawel_core::formula::functions::{functions, EXAMPLE_SHEET};
use jadawel_core::model::{CellError, CellValue};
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
