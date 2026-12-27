// SPDX-License-Identifier: MPL-2.0
//! New workbooks, exports and Ctrl+S on a USB stick, through the window.
#[path = "support/platform.rs"]
mod test_platform;

use jadawel_core::{parse_file, EditSession, SecurityLimits};
use jadawel_slint::{bind_editor, EditAction as A, JadawelEditor};
use slint::ComponentHandle;
use std::fs;
use std::path::{Path, PathBuf};

/// CI runs this again with STICK_DIR on real exFAT and FAT32 drives.
fn folder() -> PathBuf {
    let stick = std::env::var_os("STICK_DIR").map(PathBuf::from);
    let place = stick
        .clone()
        .unwrap_or_else(|| env!("CARGO_TARGET_TMPDIR").into());
    let folder = place.join(format!("usb-stick-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    if stick.is_some() {
        let one = folder.join("one");
        fs::write(&one, "one").unwrap();
        let link = fs::hard_link(&one, folder.join("two"));
        assert!(link.is_err(), "a drive with hard links proves nothing");
        fs::remove_file(one).unwrap();
    }
    folder
}

/// What is in the folder, without the files where macOS keeps its marks.
fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with("._"))
        .collect();
    names.sort();
    names
}

#[test]
fn a_workbook_is_saved_and_exported() {
    test_platform::init_platform(false);
    let folder = folder();
    let ui = JadawelEditor::new().unwrap();
    let mut session = EditSession::new_blank(false);
    session.set_cell_input(0, 0, 0, "=2+3").unwrap();
    bind_editor(&ui, session, None).unwrap();
    ui.show().unwrap();
    ui.invoke_focus_grid();
    let file = folder.join("book.xlsx");
    let write = |file: &Path, export: bool| {
        let name: slint::SharedString = file.to_str().unwrap().into();
        ui.invoke_open_dialog(if export { "export" } else { "save" }.into(), name.clone());
        ui.set_parameter(name);
        let action = if export { A::Export } else { A::Save };
        assert!(ui.invoke_action(action, 0), "{}", ui.get_message());
    };
    write(&file, false);
    assert!(!ui.get_dirty(), "{}", ui.get_message());
    for name in ["copy.csv", "copy.tsv", "copy.xlsx"] {
        write(&folder.join(name), true);
    }
    let all = ["book.xlsx", "copy.csv", "copy.tsv", "copy.xlsx"];
    assert_eq!(names(&folder), all);
    assert!(fs::read_to_string(folder.join("copy.csv"))
        .unwrap()
        .contains('5'));
    // Ctrl+S goes on in the new file.
    let first = fs::read(&file).unwrap();
    assert!(ui.invoke_action(A::AddSheet, 0));
    ui.invoke_quick_save(false);
    assert!(
        !ui.get_dirty(),
        "{}{}",
        ui.get_message(),
        ui.get_save_warning()
    );
    assert_ne!(fs::read(&file).unwrap(), first);
    let book = parse_file(&file, &SecurityLimits::default()).unwrap();
    assert_eq!(book.sheets.len(), 2);
    assert_eq!(names(&folder), all);
    // "Save as PDF" in the print window ends in this: a new file, then over it.
    let pdf = folder.join("book.pdf");
    for bytes in [&b"%PDF-1.7 one"[..], b"%PDF-1.7 two, longer"] {
        maktab_kit::print::session::save(&pdf, bytes).unwrap();
        assert_eq!(fs::read(&pdf).unwrap(), bytes);
    }
    fs::remove_file(pdf).unwrap();
    // Nothing else is left behind.
    assert_eq!(names(&folder), all);
    fs::remove_dir_all(folder).unwrap();
}
