// SPDX-License-Identifier: MPL-2.0
//! Ctrl+S on a workbook with content the editor does not show: what a save would lose is
//! named before it is lost, once, and no other kind of file is ever written over.
#[path = "support/platform.rs"]
mod test_platform;

use jadawel_slint::{open_editor_file, EditAction as A, JadawelEditor};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, SharedString};
use std::path::{Path, PathBuf};

#[path = "../../jadawel-core/tests/package/mod.rs"]
mod package;
use package::{Package, ARABIC, SALES};

/// Both use the first cell, so they are lost with it.
const RULE: &str = r#"<conditionalFormatting sqref="A2:A3"><cfRule type="expression" priority="1"><formula>$A$1&gt;1</formula></cfRule></conditionalFormatting>"#;
const LIMIT: &str = r#"<dataValidations count="1"><dataValidation type="whole" operator="lessThan" allowBlank="1" sqref="B2:B3"><formula1>$A$1</formula1></dataValidation></dataValidations>"#;

/// A rule on the first sheet, and a limit for input on the second one.
fn book() -> Vec<u8> {
    Package::new()
        .after(SALES, "</sheetData>", RULE)
        .after(ARABIC, "</sheetData>", LIMIT)
        .bytes()
}

fn open(dir: &Path, name: &str, bytes: &[u8]) -> (JadawelEditor, PathBuf) {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    let ui = JadawelEditor::new().unwrap();
    ui.set_ui_rtl(false);
    open_editor_file(&ui, path.clone()).unwrap();
    ui.show().unwrap();
    ui.invoke_focus_grid();
    (ui, path)
}

fn press(ui: &JadawelEditor, text: impl Into<SharedString>) {
    let text = text.into();
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

fn ctrl_s(ui: &JadawelEditor) {
    let control = SharedString::from(Key::Control);
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: control.clone(),
    });
    press(ui, "s");
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: control });
}

fn act(ui: &JadawelEditor, action: A, value: i32) {
    assert!(ui.invoke_action(action, value), "{}", ui.get_message());
}

fn has(path: &Path, sheet: &str, xml: &str) -> bool {
    Package::read(&std::fs::read(path).unwrap())
        .text(sheet)
        .contains(xml)
}

fn saved_silently(ui: &JadawelEditor) {
    ctrl_s(ui);
    assert_eq!(ui.get_save_warning(), "");
    assert_eq!(ui.get_message(), "");
    assert!(!ui.get_dirty());
}

/// Delete the first row, and with it the cell that the rules use.
fn delete_row(ui: &JadawelEditor) {
    act(ui, A::DeleteRow, 0);
    assert!(ui.get_dirty());
}

#[test]
fn the_save_starts_from_the_opened_file() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let (ui, path) = open(dir.path(), "book.xlsx", &book());
    act(&ui, A::Bold, 0);
    saved_silently(&ui);
    assert!(has(&path, SALES, RULE) && has(&path, ARABIC, LIMIT));
    // The second save too, although the file is another one by now.
    act(&ui, A::Italic, 0);
    saved_silently(&ui);
    assert!(has(&path, SALES, RULE) && has(&path, ARABIC, LIMIT));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn a_copy_keeps_classic_notes_without_a_warning() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let notes = r#"<comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><authors><author>Team</author></authors><commentList><comment ref="A1" authorId="0"><text><t>x</t></text></comment></commentList></comments>"#;
    let noted = Package::new()
        .after(SALES, "</sheetData>", RULE)
        .part("xl/comments1.xml", "comments", notes)
        .link(SALES, "rId30", "comments", "../comments1.xml")
        .bytes();
    for rtl in [false, true] {
        let (ui, path) = open(dir.path(), "notes.xlsx", &noted);
        ui.set_ui_rtl(rtl);
        ui.invoke_run_command(90);
        assert_eq!(ui.get_message(), "");
        assert!(ui.get_can_undo());
        saved_silently(&ui);
        for part in ["xl/comments1.xml", "xl/comments2.xml"] {
            assert!(has(&path, part, notes), "{part}");
        }
    }
}

#[test]
fn a_copy_warns_about_threaded_comments_in_both_languages() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let threaded = Package::new()
        .part(
            "xl/threadedComments/threadedComment1.xml",
            "application/vnd.ms-excel.threadedcomments+xml",
            r#"<ThreadedComments xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments"><threadedComment ref="A1" personId="{00000000-0000-0000-0000-000000000001}" id="{00000000-0000-0000-0000-000000000002}"><text>x</text></threadedComment></ThreadedComments>"#,
        )
        .link(
            SALES,
            "rId30",
            "http://schemas.microsoft.com/office/2017/10/relationships/threadedComment",
            "../threadedComments/threadedComment1.xml",
        )
        .bytes();
    for (rtl, name) in [(false, "Notes and comments"), (true, "الملاحظات والتعليقات")]
    {
        let (ui, _) = open(dir.path(), "threaded.xlsx", &threaded);
        ui.set_ui_rtl(rtl);
        ui.invoke_run_command(90);
        let text = ui.get_message();
        assert!(text.ends_with(name), "{text}");
        assert!(ui.get_can_undo());
    }
    // The rule alone goes along.
    let (ui, _) = open(dir.path(), "book.xlsx", &book());
    ui.invoke_run_command(90);
    assert_eq!(ui.get_message(), "");
}

#[test]
fn a_loss_is_named_with_its_sheet_before_it_happens() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let before = book();
    for (rtl, name) in [(false, "conditional formatting"), (true, "التنسيق الشرطي")] {
        let (ui, path) = open(dir.path(), "book.xlsx", &before);
        ui.set_ui_rtl(rtl);
        delete_row(&ui);
        ctrl_s(&ui);
        let text = ui.get_save_warning();
        assert!(text.contains(name) && text.contains("Sales"), "{text}");
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(!ui.get_copy_only());
        press(&ui, Key::Escape);
        assert!(ui.get_dirty() && ui.get_save_warning().is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // Undo leaves nothing to ask about.
        act(&ui, A::Undo, 0);
        saved_silently(&ui);
        assert!(has(&path, SALES, RULE));
    }
}

#[test]
fn only_a_new_loss_is_asked_about_again() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let (ui, path) = open(dir.path(), "book.xlsx", &book());
    delete_row(&ui);
    ctrl_s(&ui);
    assert!(ui.get_save_warning().contains("conditional formatting"));
    // "Replace anyway" is the second button.
    press(&ui, Key::Tab);
    press(&ui, Key::Return);
    assert!(ui.get_save_warning().is_empty() && !ui.get_dirty());
    assert!(!has(&path, SALES, "conditionalFormatting") && has(&path, ARABIC, LIMIT));

    // The same list again: no question.
    act(&ui, A::Bold, 0);
    saved_silently(&ui);
    delete_row(&ui);
    saved_silently(&ui);

    // Another sheet loses something of its own.
    act(&ui, A::SelectSheet, 1);
    delete_row(&ui);
    ctrl_s(&ui);
    let text = ui.get_save_warning();
    assert!(text.to_lowercase().contains("data validation"), "{text}");
    ui.invoke_quick_save(true);
    assert!(ui.get_save_warning().is_empty() && !ui.get_dirty());
    assert!(!has(&path, ARABIC, "dataValidation"));

    // Undo and a save bring it back to the file. Losing it again is new.
    act(&ui, A::Undo, 0);
    saved_silently(&ui);
    assert!(has(&path, ARABIC, LIMIT));
    act(&ui, A::Redo, 0);
    ctrl_s(&ui);
    let text = ui.get_save_warning();
    assert!(text.to_lowercase().contains("data validation"), "{text}");
    assert!(ui.get_dirty() && has(&path, ARABIC, LIMIT));
}

#[test]
fn binary_excel_and_disguised_ods_files_are_never_written_over() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    for (extension, rtl) in [
        ("ods", true),
        ("ODS", false),
        ("xls", true),
        ("XLSB", false),
    ] {
        let before = match extension {
            "xls" => include_bytes!("../../jadawel-core/tests/fixtures/data.xls").to_vec(),
            "XLSB" => include_bytes!("../../jadawel-core/tests/fixtures/data.xlsb").to_vec(),
            _ => book(),
        };
        let (ui, path) = open(dir.path(), &format!("{rtl}.{extension}"), &before);
        ui.set_ui_rtl(rtl);
        act(&ui, A::Bold, 0);
        ctrl_s(&ui);
        let text = ui.get_save_warning();
        assert!(
            text.contains(&format!(".{}", extension.to_ascii_lowercase())),
            "{text}"
        );
        if !extension.eq_ignore_ascii_case("ods") {
            assert!(text.contains(".xlsx"));
        } else {
            assert!(text.contains("Excel"));
        }
        assert_eq!(text.lines().count(), 1);
        assert!(ui.get_copy_only(), "{extension}: only a copy is offered");
        // Not even a direct call replaces it.
        ui.invoke_quick_save(true);
        ui.invoke_save_current(true);
        assert!(ui.get_dirty());
        assert_eq!(std::fs::read(&path).unwrap(), before, "{extension}");
        // The copy is a workbook of its own, and Ctrl+S goes there from now on.
        press(&ui, Key::Return);
        assert_eq!(ui.get_dialog(), "save");
        let copy = dir.path().join(format!("copy of {extension} {rtl}.xlsx"));
        ui.set_parameter(copy.to_string_lossy().as_ref().into());
        act(&ui, A::Save, 0);
        ui.set_dialog("".into());
        ui.invoke_focus_grid();
        assert!(!ui.get_dirty());
        act(&ui, A::Italic, 0);
        saved_silently(&ui);
        if extension.eq_ignore_ascii_case("ods") {
            assert!(has(&copy, SALES, RULE));
        }
        assert_eq!(std::fs::read(&path).unwrap(), before, "{extension}");
    }
}

#[test]
fn a_file_with_macros_and_a_template_stay_what_they_are() {
    test_platform::init_platform(false);
    const VBA: &str = "xl/vbaProject.bin";
    const TYPES: &str = "[Content_Types].xml";
    let dir = tempfile::tempdir().unwrap();
    let office = "application/vnd.openxmlformats-officedocument.spreadsheetml";
    for (extension, rtl, kind) in [
        ("xlsm", false, "application/vnd.ms-excel.sheet.macroEnabled"),
        (
            "XLTM",
            true,
            "application/vnd.ms-excel.template.macroEnabled",
        ),
        ("xltx", false, &*format!("{office}.template")),
    ] {
        let mut package = Package::read(&book()).replace(
            TYPES,
            &format!("{office}.sheet.main+xml"),
            &format!("{kind}.main+xml"),
        );
        let macros = extension != "xltx";
        if macros {
            package = package
                .part(VBA, "application/vnd.ms-office.vbaProject", *b"macros")
                .link(
                    "xl/workbook.xml",
                    "rId20",
                    "http://schemas.microsoft.com/office/2006/relationships/vbaProject",
                    "vbaProject.bin",
                );
        }
        let (ui, path) = open(dir.path(), &format!("book.{extension}"), &package.bytes());
        ui.set_ui_rtl(rtl);
        let is_whole = || {
            let saved = Package::read(&std::fs::read(&path).unwrap());
            assert!(saved.text(TYPES).contains(kind), "{extension}");
            assert_eq!(saved.parts.get(VBA), package.parts.get(VBA));
            assert!(has(&path, SALES, RULE));
        };
        act(&ui, A::Bold, 0);
        saved_silently(&ui);
        is_whole();

        // Macros may look for the old name. That is said once.
        ui.set_parameter("Renamed".into());
        act(&ui, A::Rename, 0);
        if macros {
            ctrl_s(&ui);
            let text = ui.get_save_warning();
            let word = if rtl {
                "وحدات الماكرو"
            } else {
                "macros"
            };
            assert!(text.contains(word) && text.contains("Sales"), "{text}");
            assert_eq!(text.lines().count(), 1, "{text}");
            assert!(!ui.get_copy_only() && ui.get_dirty());
            ui.invoke_quick_save(true);
            assert!(ui.get_save_warning().is_empty() && !ui.get_dirty());
        } else {
            saved_silently(&ui);
        }
        is_whole();
        act(&ui, A::Italic, 0);
        saved_silently(&ui);
    }
}

/// As many parts as a file may have. The workbook links to them, so a save keeps them all.
fn fullest_book() -> Vec<u8> {
    let mut package = Package::new();
    // Drawings may use as many again as the rest of the file.
    let most = jadawel_core::SecurityLimits::default().max_zip_entries * 2;
    let mut links = String::new();
    for number in 0..most - package.parts.len() {
        let name = format!("extra/part{number}.xml");
        links += &format!(
            r#"<Relationship Id="extra{number}" Type="https://example.com/extra" Target="{name}"/>"#
        );
        let part = (format!("xl/{name}"), b"<extra/>".to_vec());
        package.parts.insert(part.0, part.1);
    }
    let links_path = "xl/_rels/workbook.xml.rels";
    let package = package.before(links_path, "</Relationships>", &links);
    assert_eq!(package.parts.len(), most);
    package.bytes()
}

/// Close the window, with something in it that is not saved.
fn close(ui: &JadawelEditor) {
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    assert_eq!(ui.get_dialog(), "discard");
    assert!(ui.window().is_visible());
}

#[test]
fn save_before_closing_names_the_losses_first() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let before = book();
    let (ui, path) = open(dir.path(), "book.xlsx", &before);
    delete_row(&ui);
    close(&ui);
    press(&ui, Key::Return);
    assert!(ui.get_save_warning().contains("Sales"));
    assert!(ui.window().is_visible() && ui.get_dialog().is_empty());

    // Cancel goes back to the workbook. A later save closes nothing.
    press(&ui, Key::Escape);
    assert!(ui.window().is_visible() && ui.get_dirty() && !ui.get_closing());
    assert!(ui.get_dialog().is_empty() && ui.get_save_warning().is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    ctrl_s(&ui);
    press(&ui, Key::Tab);
    press(&ui, Key::Return);
    assert!(ui.window().is_visible() && !ui.get_dirty());

    // Replace anyway saves, and then the window closes.
    let (ui, path) = open(dir.path(), "again.xlsx", &before);
    delete_row(&ui);
    close(&ui);
    press(&ui, Key::Return);
    press(&ui, Key::Tab);
    press(&ui, Key::Return);
    assert!(!ui.window().is_visible() && !ui.get_dirty());
    assert_ne!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn excel_disguised_as_ods_closes_after_its_copy_is_saved() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let before = book();
    let (ui, path) = open(dir.path(), "book.ods", &before);
    act(&ui, A::Bold, 0);
    close(&ui);
    press(&ui, Key::Return);
    assert!(ui.get_copy_only() && !ui.get_save_warning().is_empty());
    // The dialog for the copy. Escape there goes back to the workbook.
    press(&ui, Key::Return);
    assert_eq!(ui.get_dialog(), "save");
    press(&ui, Key::Escape);
    assert!(ui.get_dialog().is_empty() && !ui.get_closing());
    assert!(ui.window().is_visible() && ui.get_dirty());

    close(&ui);
    press(&ui, Key::Return);
    press(&ui, Key::Return);
    let copy = dir.path().join("copy.xlsx");
    ui.set_parameter(copy.to_string_lossy().as_ref().into());
    ui.invoke_confirm();
    assert!(!ui.window().is_visible(), "{}", ui.get_message());
    assert!(has(&copy, SALES, RULE));
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn a_file_that_would_be_too_large_to_open_again_is_not_saved() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let before = fullest_book();
    for (rtl, words) in [(false, "too large"), (true, "كبير جدًا")] {
        let (ui, path) = open(dir.path(), "book.xlsx", &before);
        ui.set_ui_rtl(rtl);
        // The file opens, but with one more sheet it would not.
        act(&ui, A::AddSheet, 0);
        ui.set_message("".into());
        // The second time it is no different.
        for _ in 0..2 {
            ctrl_s(&ui);
            let text = ui.get_message();
            assert!(text.contains(words), "{text}");
            assert_eq!(ui.get_save_warning(), "", "there is nothing to choose");
            assert!(ui.get_dirty());
            assert!(std::fs::read(&path).unwrap() == before, "the file changed");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
            ui.set_message("".into());
        }
        // The window does not close either, and shows why.
        close(&ui);
        press(&ui, Key::Return);
        assert!(ui.window().is_visible() && ui.get_dirty() && !ui.get_closing());
        assert!(ui.get_dialog().is_empty() && ui.get_message().contains(words));
        assert!(std::fs::read(&path).unwrap() == before, "the file changed");
        ui.set_message("".into());
        // Without the sheet it can be saved.
        act(&ui, A::Undo, 0);
        saved_silently(&ui);
        assert!(std::fs::read(&path).unwrap() == before);
    }
}

#[test]
fn save_as_ods_describes_losses_in_both_languages() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    // An open document has the usual limits, but not a kind that it does not know.
    let odd = LIMIT.replace("whole", "colour");
    let odd = Package::new()
        .after(SALES, "</sheetData>", RULE)
        .after(ARABIC, "</sheetData>", &odd)
        .bytes();
    for (arabic, bytes, formatting, validation, is_lost) in [
        (
            false,
            book(),
            "conditional formatting",
            "data validation",
            false,
        ),
        (true, book(), "التنسيق الشرطي", "التحقق من البيانات", false),
        (
            false,
            odd.clone(),
            "conditional formatting",
            "data validation",
            true,
        ),
        (true, odd, "التنسيق الشرطي", "التحقق من البيانات", true),
    ] {
        let (ui, _) = open(dir.path(), "source.xlsx", &bytes);
        ui.set_ui_rtl(arabic);
        ui.invoke_save_to(
            dir.path()
                .join("copy.ods")
                .to_string_lossy()
                .as_ref()
                .into(),
            false,
        );
        assert_eq!(ui.get_dialog(), "save");
        let warning = ui.get_omissions();
        assert!(
            warning.contains("ODS") && warning.contains(formatting),
            "{warning}"
        );
        assert_eq!(warning.contains(validation), is_lost, "{warning}");
        press(&ui, Key::Escape);
    }
}

#[test]
fn ctrl_s_writes_an_open_ods_twice() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let blank = jadawel_core::EditSession::new_blank(true);
    let bytes = jadawel_core::write_ods(blank.workbook()).unwrap();
    let (ui, path) = open(dir.path(), "data.ODS", &bytes);
    assert!(ui.get_can_replace() && ui.get_save_path().ends_with(".ods"));
    for value in ["first", "ثانٍ"] {
        ui.set_draft(value.into());
        act(&ui, A::Commit, 0);
        saved_silently(&ui);
        let saved = jadawel_core::parse_file(&path, &Default::default()).unwrap();
        assert_eq!(saved.source_format, jadawel_core::SourceFormat::Ods);
        assert!(saved.sheets[0].right_to_left);
        assert_eq!(
            saved.sheets[0]
                .get_cell(0, 0)
                .unwrap()
                .value
                .to_plain_string(),
            value
        );
    }
}

#[test]
fn password_on_an_ods_requires_an_excel_copy() {
    test_platform::init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let blank = jadawel_core::EditSession::new_blank(true);
    let bytes = jadawel_core::write_ods(blank.workbook()).unwrap();
    let (ui, path) = open(dir.path(), "original.ods", &bytes);
    ui.invoke_protect("example".into());
    assert!(ui.get_save_path().ends_with(".xlsx"));
    assert!(!ui.get_can_replace());
    let copy = dir.path().join("copy.ods");
    ui.set_parameter(copy.to_str().unwrap().into());
    assert!(!ui.invoke_action(A::Save, 0));
    assert!(!copy.exists());
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}
