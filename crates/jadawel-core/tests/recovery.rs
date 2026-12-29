// SPDX-License-Identifier: MPL-2.0
//! A copy of unsaved work is written also when a save would refuse, and names what it lacks.
mod package;

use jadawel_core::losses::LossKind;
use jadawel_core::model::{Cell, CellValue};
use jadawel_core::recovery::{loss_name, loss_named, open, write};
use jadawel_core::{write_excel, AcceptedLosses, EditSession, ExcelKind, Workbook};
use package::{Package, SALES};

const RULE: &str = r#"<conditionalFormatting sqref="A2:A3"><cfRule type="expression" priority="1"><formula>$A$1&gt;1</formula></cfRule></conditionalFormatting>"#;
const LIMIT: &str = r#"<dataValidations count="1"><dataValidation type="whole" operator="lessThan" allowBlank="1" sqref="B2:B3"><formula1>$A$1</formula1></dataValidation></dataValidations>"#;

fn read(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("book.xlsx"), &Default::default()).unwrap()
}

fn session(package: &Package) -> EditSession {
    read(&package.bytes())
}

fn book() -> Package {
    let content = format!("{RULE}{LIMIT}");
    Package::new().after(SALES, "</sheetData>", &content)
}

fn value(book: &Workbook, row: u32) -> Option<CellValue> {
    book.sheets[0]
        .get_cell(row, 0)
        .map(|cell| cell.value.clone())
}

#[test]
fn a_copy_keeps_what_the_editor_does_not_show() {
    let opened = book().bytes();
    let mut session = read(&opened);
    let untouched = write(
        session.workbook().clone(),
        ExcelKind::Xlsx,
        &Default::default(),
    );
    assert_eq!(untouched.unwrap().bytes, opened, "byte for byte");

    session.set_cell_input(0, 4, 0, "لم يُحفظ").unwrap();
    let copy = write(
        session.workbook().clone(),
        ExcelKind::Xlsx,
        &Default::default(),
    )
    .unwrap();
    assert_eq!(copy.lost, []);
    let sheet = Package::read(&copy.bytes);
    assert!(sheet.text(SALES).contains(RULE) && sheet.text(SALES).contains(LIMIT));
    let again = open(&copy.bytes, "plan.xlsx").unwrap();
    assert_eq!(value(&again, 4), Some(CellValue::Text("لم يُحفظ".into())));
    assert_eq!(again.title, "plan.xlsx");
}

#[test]
fn a_workbook_that_a_save_refuses_is_copied_all_the_same() {
    let mut book = session(&book()).workbook().clone();
    // More text than one part of a saved file may have.
    let text = |row: u32| CellValue::Text(format!("{row}{}", "x".repeat(32_000)).into());
    for row in 20..1_120 {
        let cell = Cell {
            value: text(row),
            ..Default::default()
        };
        book.sheets[0].set_cell(row, 0, cell);
    }
    assert!(write_excel(&book, ExcelKind::Xlsx).is_err());
    let copy = write(book.clone(), ExcelKind::Xlsx, &Default::default()).unwrap();
    assert!(
        copy.lost.contains(&LossKind::DataValidation),
        "{:?}",
        copy.lost
    );
    let again = open(&copy.bytes, "book.xlsx").unwrap();
    assert!(!again.sheets[0].truncated && again.truncation_warnings.is_empty());
    for row in (0..10).chain(20..1_120) {
        assert_eq!(value(&again, row), value(&book, row), "row {row}");
    }
}

#[test]
fn a_loss_that_was_accepted_is_not_named_again() {
    let mut session = session(&book());
    // The rules use the first row.
    session.delete_rows(0, 0, 1).unwrap();
    let book = session.workbook().clone();
    let copy = write(book.clone(), ExcelKind::Xlsx, &Default::default()).unwrap();
    assert!(!copy.lost.is_empty());
    let accepted = AcceptedLosses::of(&book, ExcelKind::Xlsx);
    let copy = write(book, ExcelKind::Xlsx, &accepted).unwrap();
    assert_eq!(copy.lost, []);
}

#[test]
fn losses_keep_their_names() {
    for &kind in LossKind::ALL {
        assert_eq!(loss_named(&loss_name(kind)), kind);
    }
    // These are in notes that older versions wrote.
    assert_eq!(loss_named("Macros"), LossKind::Macros);
    assert_eq!(loss_named("Signature"), LossKind::Signature);
    assert_eq!(loss_named("SomethingNew"), LossKind::Other);
}

#[test]
fn a_large_recovery_snapshot_shares_the_current_revision_and_survives_edits() {
    let mut book = jadawel_core::EditSession::new_blank(false)
        .workbook()
        .clone();
    for row in 0..100_000 {
        book.sheets[0].set_cell(
            row,
            0,
            jadawel_core::model::Cell {
                value: jadawel_core::model::CellValue::Number(row as f64),
                ..Default::default()
            },
        );
    }
    let mut s = jadawel_core::EditSession::from_workbook(book);
    let start = std::time::Instant::now();
    let baseline = s.workbook().clone();
    let clone_time = start.elapsed();
    std::hint::black_box(&baseline);
    let start = std::time::Instant::now();
    let snapshot = s.snapshot();
    eprintln!(
        "100k cell clone {clone_time:?}, snapshot {:?}",
        start.elapsed()
    );
    assert!(std::ptr::eq(s.workbook(), snapshot.as_ref()));
    s.set_cell_input(0, 1, 0, "42").unwrap();
    assert_eq!(
        snapshot.sheets[0]
            .get_cell(1, 0)
            .unwrap()
            .value
            .to_plain_string(),
        "1"
    );
}
