// SPDX-License-Identifier: MPL-2.0
//! Unsaved work is there again after the app or the computer stopped, once, and only until
//! it is saved or discarded.
use jadawel_slint::{
    keep_unsaved_work_in, open_editor_file, EditAction as A, JadawelEditor, PrintState,
    RecoveredAnswer,
};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const BOOK: &[u8] = include_bytes!("fixtures/unsaved-format-1.xlsx");
const NOTE: &str = include_str!("fixtures/unsaved-format-1.txt");

fn wait(ms: u64) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
}

/// A window that keeps its copies in `folder`.
fn window(folder: &Path, file: Option<&Path>) -> JadawelEditor {
    thread_local!(static READY: Cell<bool> = const { Cell::new(false) });
    if !READY.replace(true) {
        i_slint_backend_testing::init_no_event_loop();
    }
    keep_unsaved_work_in(Some(folder.to_owned()));
    let ui = JadawelEditor::new().unwrap();
    ui.set_ui_rtl(false);
    match file {
        Some(file) => open_editor_file(&ui, file.to_owned()).unwrap(),
        None => {
            let session = jadawel_core::EditSession::new_blank(false);
            jadawel_slint::bind_editor(&ui, session, None).unwrap();
        }
    }
    ui.window().set_size(LogicalSize::new(1200., 760.));
    ui.show().unwrap();
    ui.invoke_focus_grid();
    wait(1);
    ui
}

fn type_in_cell(ui: &JadawelEditor, text: &str) {
    ui.set_draft(text.into());
    assert!(ui.invoke_action(A::Commit, 0), "{}", ui.get_message());
    assert!(ui.get_dirty());
}

fn press(ui: &JadawelEditor, key: Key) {
    let text = SharedString::from(key);
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    wait(1);
}

/// A folder for copies. The Kit takes only one with this name.
struct Folder(tempfile::TempDir);

impl Folder {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("recovery")).unwrap();
        Self(dir)
    }
    fn path(&self) -> PathBuf {
        self.0.path().join("recovery")
    }
}

/// The copies in a folder.
fn copies(folder: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let files = files.map(|file| file.path());
    files
        .filter(|path| path.extension().is_some_and(|e| e == "xlsx"))
        .collect()
}

/// Let the window look at its work until it has a copy. Another thread writes it.
fn until_copied(folder: &Path) {
    let end = Instant::now() + Duration::from_secs(60);
    while copies(folder).is_empty() {
        assert!(Instant::now() < end, "no copy was written");
        wait(2_000);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What is on the disk when the app is gone all of a sudden: its files, held by nobody.
fn after_crash(folder: &Path) -> Folder {
    let left = Folder::new();
    for file in std::fs::read_dir(folder).unwrap().flatten() {
        if file.path().extension().is_some_and(|e| e != "lock") {
            std::fs::copy(file.path(), left.path().join(file.file_name())).unwrap();
        }
    }
    left
}

/// A file with a workbook, a window on it with a change, and the folder of a crash.
fn crashed(typed: &str) -> (tempfile::TempDir, PathBuf, Folder) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("plan.xlsx");
    std::fs::write(&file, BOOK).unwrap();
    let folder = Folder::new();
    let ui = window(&folder.path(), Some(&file));
    type_in_cell(&ui, "not saved");
    if !typed.is_empty() {
        assert!(ui.invoke_navigate(2, 1, false));
        ui.set_draft(typed.into());
    }
    assert!(ui.invoke_keep_now(60_000));
    assert_eq!(copies(&folder.path()).len(), 1);
    let left = after_crash(&folder.path());
    ui.invoke_discard();
    (dir, file, left)
}

/// Put a copy with this note there, as another version left it.
fn leave(folder: &Path, note: &str) -> PathBuf {
    std::fs::write(folder.join("1a-1-0.txt"), note).unwrap();
    let copy = folder.join("1a-1-0.xlsx");
    std::fs::write(&copy, BOOK).unwrap();
    copy
}

/// A copy that can be read, and a newer one that cannot. The newer one is offered first.
fn leave_two(folder: &Path) {
    let good = leave(folder, NOTE);
    std::fs::write(folder.join("1a-1-1.txt"), NOTE).unwrap();
    std::fs::write(folder.join("1a-1-1.xlsx"), b"not a document").unwrap();
    let good = std::fs::File::options().write(true).open(good).unwrap();
    let earlier = std::time::SystemTime::now() - Duration::from_secs(3600);
    good.set_modified(earlier).unwrap();
}

#[test]
fn a_copy_is_made_after_a_pause_and_goes_with_a_save_or_a_discard() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("plan.xlsx");
    std::fs::write(&file, BOOK).unwrap();
    let folder = Folder::new();
    let ui = window(&folder.path(), Some(&file));
    wait(20_000);
    assert!(copies(&folder.path()).is_empty(), "nothing has changed");

    type_in_cell(&ui, "one");
    until_copied(&folder.path());
    ui.invoke_quick_save(false);
    assert_eq!(
        (ui.get_save_warning().as_str(), ui.get_dirty()),
        ("", false)
    );
    assert!(copies(&folder.path()).is_empty(), "it is saved");

    type_in_cell(&ui, "two");
    assert!(ui.invoke_keep_now(60_000));
    assert_eq!(copies(&folder.path()).len(), 1);
    assert!(ui.invoke_action(A::Undo, 0));
    assert!(!ui.get_dirty() && copies(&folder.path()).is_empty());

    // What is typed and not entered yet counts too.
    ui.set_draft("three".into());
    assert!(ui.invoke_keep_now(60_000));
    assert_eq!(copies(&folder.path()).len(), 1);
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    assert!(ui.window().is_visible(), "it asks first");
    assert_eq!(copies(&folder.path()).len(), 1);
    ui.invoke_discard();
    assert!(!ui.window().is_visible() && copies(&folder.path()).is_empty());
}

/// The print window rests on the work, and the computer may shut down behind it.
#[test]
fn the_end_of_the_session_does_not_wait_for_the_print_window() {
    let folder = Folder::new();
    let ui = window(&folder.path(), None);
    type_in_cell(&ui, "typed");
    ui.global::<PrintState>().set_open(true);
    wait(1);
    assert!(ui.invoke_keep_now(60_000));
    assert_eq!(copies(&folder.path()).len(), 1);
    assert!(ui.global::<PrintState>().get_open());
    ui.invoke_discard();
    assert!(copies(&folder.path()).is_empty());
}

#[test]
fn restored_work_is_unsaved_work_of_its_file() {
    let (_dir, file, left) = crashed("");
    let ui = window(&left.path(), None);
    assert!(ui.get_offer_open());
    assert_eq!(ui.get_offer_name(), "plan.xlsx");
    assert_eq!(ui.get_offer_note(), "");
    press(&ui, Key::Return);
    assert!(!ui.get_offer_open() && ui.get_grid_has_focus());
    assert!(ui.get_dirty() && ui.get_can_replace());
    assert_eq!(ui.get_workbook_title(), "plan.xlsx");
    assert_eq!(ui.get_draft(), "not saved");
    assert_eq!(Path::new(ui.get_workbook_path().as_str()), file);
    assert_eq!(std::fs::read(&file).unwrap(), BOOK);
    assert_eq!(copies(&left.path()).len(), 1, "until it is saved");

    ui.invoke_quick_save(false);
    assert_eq!(
        (ui.get_save_warning().as_str(), ui.get_dirty()),
        ("", false)
    );
    assert_ne!(std::fs::read(&file).unwrap(), BOOK);
    assert!(copies(&left.path()).is_empty());
    let again = window(&left.path(), Some(&file));
    assert!(!again.get_offer_open() && again.get_draft() == "not saved");
}

/// Office opens a downloaded file in Protected View. The work is still from the internet
/// when it comes back, whatever became of the file.
#[cfg(windows)]
#[test]
fn restored_work_keeps_the_download_mark() {
    const MARK: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("plan.xlsx");
    std::fs::write(&file, BOOK).unwrap();
    let stream = dir.path().join("plan.xlsx:Zone.Identifier");
    std::fs::write(&stream, MARK).unwrap();
    let folder = Folder::new();
    let ui = window(&folder.path(), Some(&file));
    type_in_cell(&ui, "not saved");
    assert!(ui.invoke_keep_now(60_000));
    let left = after_crash(&folder.path());
    ui.invoke_discard();
    std::fs::remove_file(&stream).unwrap();

    let ui = window(&left.path(), None);
    press(&ui, Key::Return);
    ui.invoke_quick_save(false);
    assert!(!ui.get_dirty(), "{}", ui.get_save_warning());
    assert_ne!(std::fs::read(&file).unwrap(), BOOK);
    assert_eq!(std::fs::read(&stream).unwrap(), MARK);
}

#[test]
fn a_file_that_changed_since_is_not_replaced_without_a_question() {
    let (_dir, file, left) = crashed("");
    std::fs::write(&file, b"another version").unwrap();
    let ui = window(&left.path(), None);
    press(&ui, Key::Return);
    ui.invoke_quick_save(false);
    let question = ui.get_save_warning();
    assert!(question.contains("changed on disk"), "{question}");
    assert_eq!(std::fs::read(&file).unwrap(), b"another version");
    assert!(ui.get_dirty() && copies(&left.path()).len() == 1);
}

#[test]
fn an_unfinished_formula_comes_back_as_it_was_typed() {
    let (_dir, _file, left) = crashed("=SUM(A1:B1");
    let ui = window(&left.path(), None);
    press(&ui, Key::Return);
    assert_eq!(
        (ui.get_draft(), ui.get_address()),
        ("=SUM(A1:B1".into(), "B3".into())
    );
    assert!(ui.get_pending_edit() && ui.get_original().is_empty());
    ui.set_draft("=SUM(A1:B1)".into());
    assert!(ui.invoke_action(A::Commit, 0), "{}", ui.get_message());
    assert_eq!(ui.get_display_value(), "42");
}

#[test]
fn later_keeps_the_copy_and_delete_removes_it() {
    let (_dir, file, left) = crashed("");
    let other = file.with_file_name("other.xlsx");
    std::fs::write(&other, BOOK).unwrap();
    let ui = window(&left.path(), Some(&other));
    assert!(!ui.get_offer_open(), "it belongs to another file");
    drop(ui);
    let ui = window(&left.path(), Some(&file));
    assert!(ui.get_offer_open());
    press(&ui, Key::Escape);
    assert!(!ui.get_offer_open() && ui.get_grid_has_focus() && !ui.get_dirty());
    assert_eq!(copies(&left.path()).len(), 1);
    wait(10_000);
    assert!(!ui.get_offer_open(), "it asks once");

    let ui = window(&left.path(), None);
    assert!(ui.get_offer_open());
    for key in [Key::Tab, Key::Tab, Key::Return] {
        press(&ui, key);
    }
    assert!(!ui.get_offer_open() && !ui.get_dirty());
    assert!(copies(&left.path()).is_empty());
}

#[test]
fn after_a_copy_that_cannot_be_read_the_next_one_is_offered() {
    let folder = Folder::new();
    leave_two(&folder.path());
    let ui = window(&folder.path(), None);
    let first = ui.get_offer_when();
    press(&ui, Key::Return);
    let text = ui.get_message();
    assert!(text.contains("could not be restored"), "{text}");
    assert!(ui.get_offer_open() && !ui.get_dirty());
    assert_ne!(ui.get_offer_when(), first);
    press(&ui, Key::Return);
    assert!(!ui.get_offer_open() && ui.get_dirty());
    assert_eq!(copies(&folder.path()).len(), 2, "both are still there");
}

#[test]
fn after_later_the_next_copy_is_offered() {
    let folder = Folder::new();
    leave_two(&folder.path());
    let ui = window(&folder.path(), None);
    let first = ui.get_offer_when();
    press(&ui, Key::Escape);
    assert!(ui.get_offer_open() && !ui.get_dirty());
    assert_ne!(ui.get_offer_when(), first);
    press(&ui, Key::Escape);
    assert!(!ui.get_offer_open());
    wait(10_000);
    assert!(!ui.get_offer_open(), "it asks once for each");
    assert_eq!(copies(&folder.path()).len(), 2);
}

#[test]
fn only_one_window_offers_a_copy() {
    let (_dir, _file, left) = crashed("");
    let first = window(&left.path(), None);
    let second = window(&left.path(), None);
    assert!(first.get_offer_open() && !second.get_offer_open());
}

/// The first format. Every later version has to read it.
#[test]
fn copies_of_the_first_format_are_read() {
    let folder = Folder::new();
    leave(&folder.path(), NOTE);
    let ui = window(&folder.path(), None);
    assert!(ui.get_offer_open() && ui.get_offer_name().is_empty());
    let note = ui.get_offer_note();
    assert!(note.contains("digital signature"), "{note}");
    // The language changes while it is on offer.
    ui.set_ui_rtl(true);
    wait(1);
    let arabic = ui.get_offer_note();
    assert!(!arabic.contains("signature") && !arabic.is_empty());
    ui.set_ui_rtl(false);
    wait(1);
    assert_eq!(ui.get_offer_note(), note);
    press(&ui, Key::Return);
    assert!(ui.get_dirty() && !ui.get_can_replace());
    assert_eq!(
        (ui.get_address(), ui.get_original()),
        ("B1".into(), "42".into())
    );
    assert_eq!(ui.get_draft(), "=SUM(B1;");
    for (arabic, words) in [(false, "digital signature"), (true, "توقيع")] {
        let lost = ui.invoke_file_omissions("new.xlsx".into(), arabic);
        assert!(lost.contains("XLSX") && lost.contains(words), "{lost}");
    }
    ui.invoke_answer_offer(RecoveredAnswer::Restore);
    assert_eq!(ui.get_draft(), "=SUM(B1;", "there is no other one");
}

#[test]
fn a_copy_from_a_newer_version_stays_as_it_is() {
    let folder = Folder::new();
    let note = NOTE.replace("format 1", "format 99");
    let copy = leave(&folder.path(), &note);
    let ui = window(&folder.path(), None);
    assert!(!ui.get_offer_open());
    wait(2_000);
    let text = ui.get_message();
    assert!(text.contains("newer version of Jadawel"), "{text}");
    ui.invoke_discard();
    assert_eq!(std::fs::read(&copy).unwrap(), BOOK);
    let kept = std::fs::read_to_string(copy.with_extension("txt")).unwrap();
    assert_eq!(kept, note);
}

#[test]
fn a_folder_that_cannot_be_written_is_told_once() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    let ui = window(&file.join("recovery"), None);
    wait(2_000);
    let text = ui.get_message();
    assert!(text.starts_with("No recovery copy can be kept"), "{text}");
    ui.set_message("".into());
    type_in_cell(&ui, "typed");
    wait(20_000);
    assert_eq!(ui.get_message(), "");
}
