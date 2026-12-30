// SPDX-License-Identifier: MPL-2.0
//! A workbook with more than 500,000 cells, from the file to the window and back.
#[path = "support/platform.rs"]
mod test_platform;

use std::fmt::Write as _;
use std::path::PathBuf;

use jadawel_core::model::CellValue;
use jadawel_core::{parse_file, SecurityLimits};
use jadawel_slint::reopen::Opening;
use jadawel_slint::{open_editor_file, EditAction as A, JadawelEditor};
use slint::ComponentHandle;

const ROWS: u32 = 100_001;

fn folder(name: &str) -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("large-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

#[test]
fn a_large_workbook_opens_and_is_edited_and_saved() {
    test_platform::init_platform(false);
    let folder = folder("editor");
    let mut text = String::new();
    for row in 0..ROWS {
        let next = |more: u32| row + more;
        writeln!(
            text,
            "{},{},{},{},{}",
            row,
            next(1),
            next(2),
            next(3),
            next(4)
        )
        .unwrap();
    }
    let csv = folder.join("large.csv");
    std::fs::write(&csv, text).unwrap();
    let opening = Opening {
        file: Some(csv.clone()),
        ..Opening::default()
    };
    let book = opening.load().unwrap().unwrap();
    assert_eq!(book.sheets[0].cells.len(), ROWS as usize * 5);
    drop(book);

    let ui = JadawelEditor::new().unwrap();
    open_editor_file(&ui, csv).unwrap();
    ui.show().unwrap();
    assert!(!ui.get_read_only(), "{}", ui.get_message());
    // More cells than an attachment may have in one range.
    ui.set_draft(format!("=SUM(B1:E{ROWS})").into());
    assert!(ui.invoke_action(A::Commit, 0), "{}", ui.get_message());
    assert!(ui.get_can_undo());

    let number = |sheet: &jadawel_core::Sheet, row: u32, col: u32| {
        let cell = sheet.get_cell(row, col).unwrap();
        match cell.value {
            CellValue::Number(number) => number,
            _ => panic!("({row}, {col}) is {:?}", cell.value),
        }
    };
    let rows = f64::from(ROWS);
    for name in ["large.xlsx", "large.ods"] {
        let file = folder.join(name);
        let name: slint::SharedString = file.to_str().unwrap().into();
        ui.invoke_open_dialog("save".into(), name.clone());
        ui.set_parameter(name);
        assert!(ui.invoke_action(A::Save, 0), "{}", ui.get_message());
        assert!(!ui.get_dirty(), "{}", ui.get_message());
        let saved = parse_file(&file, &SecurityLimits::desktop()).unwrap();
        let sheet = &saved.sheets[0];
        assert_eq!(sheet.cells.len(), ROWS as usize * 5);
        assert_eq!(number(sheet, 0, 0), 2. * rows * (rows - 1.) + 10. * rows);
        for row in [1, 2, ROWS / 2, ROWS - 1] {
            for col in 0..5 {
                assert_eq!(number(sheet, row, col), f64::from(row + col));
            }
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}
