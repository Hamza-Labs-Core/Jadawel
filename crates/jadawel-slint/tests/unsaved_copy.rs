// SPDX-License-Identifier: MPL-2.0
//! Unsaved work is there again after the app or the computer stopped, once, and only until
//! it is saved or discarded.
#[path = "support/platform.rs"]
mod test_platform;

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jadawel_core::chart_edit::ChartInfo;
use jadawel_core::model::{ChartKind, MergedRange};
use jadawel_core::EditSession;
use jadawel_slint::{
    keep_last_copy, keep_unsaved_work_in, open_editor_file, ChartBox, ChartForm, EditAction as A,
    JadawelEditor, PrintState, RecoveredAnswer,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, SharedString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const BOOK: &[u8] = include_bytes!("fixtures/unsaved-format-1.xlsx");
const NOTE: &str = include_str!("fixtures/unsaved-format-1.txt");

fn wait(ms: u64) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
}

/// A window that keeps its copies in `folder`.
fn window(folder: &Path, file: Option<&Path>) -> JadawelEditor {
    test_platform::init_platform(false);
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
    let start = Instant::now();
    while ui.get_restoring() {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(2));
        wait(40);
    }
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

    // The user takes it away. Neither a save nor another crash brings it back.
    std::fs::remove_file(&stream).unwrap();
    type_in_cell(&ui, "second");
    ui.invoke_quick_save(false);
    assert!(!ui.get_dirty(), "{}", ui.get_save_warning());
    assert!(std::fs::read(&stream).is_err());
    type_in_cell(&ui, "third");
    assert!(ui.invoke_keep_now(60_000));
    let left = after_crash(&left.path());
    ui.invoke_discard();
    let ui = window(&left.path(), None);
    press(&ui, Key::Return);
    assert!(ui.get_dirty());
    ui.invoke_quick_save(false);
    assert!(!ui.get_dirty(), "{}", ui.get_save_warning());
    assert!(std::fs::read(&stream).is_err());
}

/// The work is all there is then, and a save says so before it writes anything.
#[test]
fn work_comes_back_when_its_file_is_gone() {
    for moved in [true, false] {
        let (dir, file, left) = crashed("");
        let other = dir.path().join("moved.xlsx");
        if moved {
            std::fs::rename(&file, &other).unwrap();
        } else {
            std::fs::remove_file(&file).unwrap();
        }
        let ui = window(&left.path(), None);
        assert_eq!(ui.get_offer_name(), "plan.xlsx");
        press(&ui, Key::Return);
        assert_eq!(ui.get_draft(), "not saved");
        ui.invoke_quick_save(false);
        let told = ui.get_save_warning();
        assert!(told.contains("moved or deleted"), "{told}");
        assert!(ui.get_dirty() && !file.exists());
        assert_eq!(copies(&left.path()).len(), 1);
        assert!(!moved || std::fs::read(&other).unwrap() == BOOK);

        let new = dir.path().join("new.xlsx");
        ui.set_parameter(new.to_string_lossy().as_ref().into());
        assert!(ui.invoke_action(A::Save, 0), "{}", ui.get_message());
        assert!(!ui.get_dirty() && new.is_file());
        assert!(copies(&left.path()).is_empty());
    }
}

/// Two files can have the same name.
#[test]
fn the_offer_names_the_folder_of_the_file() {
    let (dir, _file, left) = crashed("");
    let ui = window(&left.path(), None);
    let place = dir.path().to_string_lossy().into_owned();
    let told = ui.get_offer_when();
    assert!(told.contains("Folder: ") && told.contains(&place), "{told}");
    ui.set_ui_rtl(true);
    wait(1);
    let told = ui.get_offer_when();
    assert!(told.contains("المجلد: ") && told.contains(&place), "{told}");
}

/// The first chart of the sheet, as it is in the only copy.
fn chart_in_copy(folder: &Path) -> ChartInfo {
    let all = copies(folder);
    assert_eq!(all.len(), 1);
    let bytes = std::fs::read(&all[0]).unwrap();
    let book = EditSession::open(&bytes, Some("copy.xlsx"), &Default::default()).unwrap();
    book.chart_info(0, 0).unwrap()
}

/// A file with the numbers for a chart in A1 to B3, and the chart if wanted.
fn chart_file(dir: &tempfile::TempDir, has_chart: bool) -> PathBuf {
    let file = dir.path().join("chart.xlsx");
    let mut session = EditSession::new_blank(false);
    for (row, (name, number)) in (0..).zip([("Month", "Tons"), ("Jan", "3"), ("Feb", "5")]) {
        session.set_cell_input(0, row, 0, name).unwrap();
        session.set_cell_input(0, row, 1, number).unwrap();
    }
    let cells = MergedRange::clamped(0, 0, 2, 1);
    if has_chart {
        session.insert_chart(0, cells, ChartKind::Column).unwrap();
    }
    let bytes = jadawel_core::write_xlsx(session.workbook()).unwrap();
    std::fs::write(&file, bytes).unwrap();
    file
}

/// The column where the first chart of a file begins, and how far down.
fn chart_place(file: &Path) -> (u32, (u32, f32)) {
    let bytes = std::fs::read(file).unwrap();
    let book = EditSession::open(&bytes, Some("copy.xlsx"), &Default::default()).unwrap();
    let anchor = &book.workbook().sheets[0].charts[0].anchor;
    (anchor.from_col, (anchor.from_row, anchor.from_offset.1))
}

/// What is typed in the pane of a chart is not in the workbook until the field is left.
#[test]
fn charts_and_what_is_typed_for_them_are_unsaved_work() {
    let dir = tempfile::tempdir().unwrap();
    let file = chart_file(&dir, true);
    let folder = Folder::new();
    let ui = window(&folder.path(), Some(&file));
    ui.invoke_run_command(120);
    let form = ui.global::<ChartForm>();
    assert!(form.get_open() && !ui.get_dirty());
    // As it is already.
    let title = form.get_title();
    assert!(form.invoke_run("type-title".into(), 0, title));
    wait(20_000);
    assert!(copies(&folder.path()).is_empty());

    assert!(form.invoke_run("type-title".into(), 0, "Harvest".into()));
    until_copied(&folder.path());
    assert!(!ui.get_dirty(), "the window goes on as before");
    let kept = chart_in_copy(&folder.path());
    assert_eq!(kept.title.as_deref(), Some("Harvest"));
    let left = after_crash(&folder.path());

    // The end of the session puts it in the chart, as closing the window does.
    assert!(form.invoke_run("apply".into(), 0, "".into()) && ui.get_dirty());
    assert!(form.invoke_run("type-title".into(), 0, "Harvest in tons".into()));
    assert!(ui.invoke_keep_now(60_000));
    let kept = chart_in_copy(&folder.path());
    assert_eq!(kept.title.as_deref(), Some("Harvest in tons"));
    // This one stands for no number. The rest is kept, and the window has to say it.
    assert!(form.invoke_run("type-min".into(), 0, "many".into()));
    let turns = form.get_turns();
    assert!(!ui.invoke_keep_now(60_000));
    assert_eq!(form.get_turns(), turns, "the text stays in its field");
    let kept = chart_in_copy(&folder.path());
    assert_eq!(kept.title.as_deref(), Some("Harvest in tons"));
    // The window is asked to close after the copy, and once more. Both times it says why it stays.
    for _ in 0..2 {
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        assert!(ui.window().is_visible() && !ui.get_unsaved_open());
        assert!(!form.get_message().is_empty());
        assert_eq!(form.get_turns(), turns, "the text stays in its field");
    }
    ui.invoke_discard();

    let ui = window(&left.path(), None);
    press(&ui, Key::Return);
    assert!(ui.get_dirty());
    ui.invoke_run_command(120);
    assert_eq!(ui.global::<ChartForm>().get_title(), "Harvest");
}

/// A text that does not fit is all there is to lose. The window never closes over it, also not
/// after the copy for a shutdown, and closes once the user has taken it out.
#[test]
fn a_chart_text_that_does_not_fit_keeps_the_window_each_time() {
    let dir = tempfile::tempdir().unwrap();
    let file = chart_file(&dir, true);
    let folder = Folder::new();
    let ui = window(&folder.path(), Some(&file));
    ui.invoke_run_command(120);
    let form = ui.global::<ChartForm>();
    assert!(form.get_open() && form.get_min().is_empty());
    assert!(form.invoke_run("type-min".into(), 0, "many".into()));
    let turns = form.get_turns();
    for _ in 0..3 {
        assert!(!ui.invoke_keep_now(60_000) && ui.invoke_has_unsaved());
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        assert!(ui.window().is_visible() && !ui.get_unsaved_open());
        assert!(!form.get_message().is_empty() && !ui.get_dirty());
        assert_eq!(form.get_turns(), turns, "the text stays in its field");
    }
    assert!(form.invoke_run("type-min".into(), 0, "".into()));
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    assert!(!ui.window().is_visible());
}

/// The same with the real field, while the window goes to the back and comes to the front again,
/// as it does for the screen of a shutdown.
#[test]
fn a_chart_text_that_does_not_fit_stays_while_another_window_is_in_front() {
    let dir = tempfile::tempdir().unwrap();
    let file = chart_file(&dir, true);
    let folder = Folder::new();
    let ui = window(&folder.path(), Some(&file));
    // High enough for the whole pane, so that the field is on screen.
    ui.window().set_size(LogicalSize::new(1200., 2000.));
    ui.invoke_run_command(120);
    wait(1);
    let form = ui.global::<ChartForm>();
    let field = || {
        ElementHandle::find_by_accessible_label(&ui, "Smallest value")
            .find(|e| e.accessible_role() == Some(AccessibleRole::TextInput) && e.size().width > 0.)
            .expect("the field for the smallest value")
    };
    let text = || field().accessible_value().unwrap_or_default();
    let write = |letters: &str| {
        for letter in letters.chars() {
            let text = SharedString::from(letter);
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        }
        wait(1);
    };
    let (at, size) = (field().absolute_position(), field().size());
    let position = LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
    let button = PointerEventButton::Left;
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    wait(1);
    write("many");
    assert_eq!(text(), "many");
    let mut typed = "many".to_owned();
    for _ in 0..3 {
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(false));
        wait(1);
        assert_eq!(text(), typed);
        assert!(!ui.invoke_keep_now(60_000) && ui.invoke_has_unsaved());
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        wait(1);
        assert!(ui.window().is_visible() && !ui.get_unsaved_open());
        assert!(!form.get_message().is_empty() && !ui.get_dirty());
        assert_eq!(text(), typed);
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        wait(1);
        // The typing goes on where it was.
        write("x");
        typed.push('x');
        assert_eq!(text(), typed);
    }
    for _ in 0..typed.len() {
        press(&ui, Key::Backspace);
    }
    assert_eq!(text(), "");
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    assert!(!ui.window().is_visible());
}

/// A field of the pane that says again what the chart has is nothing new in the question.
#[test]
fn a_chart_text_that_was_put_back_is_not_mentioned() {
    let dir = tempfile::tempdir().unwrap();
    let file = chart_file(&dir, true);
    let folder = Folder::new();
    for puts_back in [true, false] {
        let ui = window(&folder.path(), Some(&file));
        type_in_cell(&ui, "changed");
        ui.invoke_run_command(120);
        let form = ui.global::<ChartForm>();
        assert!(form.get_open());
        let title = form.get_title();
        assert!(form.invoke_run("type-title".into(), 0, "Harvest".into()));
        if puts_back {
            assert!(form.invoke_run("type-title".into(), 0, title));
        }
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        wait(1);
        assert!(ui.get_unsaved_open());
        assert_eq!(ui.get_brought_in(), !puts_back);
        ui.invoke_discard();
    }
}

/// A chart that is moved with the keys is in its place when the key is let go.
#[test]
fn a_chart_on_its_way_is_in_the_copy() {
    let dir = tempfile::tempdir().unwrap();
    let file = chart_file(&dir, true);
    let (col, start) = chart_place(&file);
    let folder = Folder::new();
    let ui = window(&folder.path(), Some(&file));
    ui.invoke_run_command(119);
    let chart = ui.global::<ChartBox>();
    assert!(chart.get_selected() && chart.invoke_run("down".into()));
    // A crash comes without a warning, so the regular copy has to have it.
    until_copied(&folder.path());
    assert!(!ui.get_dirty(), "the key is still held");
    let once = chart_place(&copies(&folder.path())[0]);
    assert!(once.0 == col && once.1 > start, "{once:?} {start:?}");

    assert!(chart.invoke_run("down".into()));
    assert!(ui.invoke_keep_now(60_000));
    let twice = chart_place(&copies(&folder.path())[0]);
    assert!(twice.0 == col && twice.1 > once.1, "{twice:?} {once:?}");
    ui.invoke_discard();
}

#[test]
fn a_new_chart_is_in_the_copy() {
    let dir = tempfile::tempdir().unwrap();
    let file = chart_file(&dir, false);
    let folder = Folder::new();
    let ui = window(&folder.path(), Some(&file));
    // From A1 to B3: names above and beside the numbers.
    assert!(ui.invoke_navigate(2, 1, true));
    assert!(ui.invoke_action(A::InsertChart, 0), "{}", ui.get_message());
    until_copied(&folder.path());
    assert_eq!(chart_in_copy(&folder.path()).kind, ChartKind::Column);
    ui.invoke_discard();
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

#[test]
fn work_without_a_place_for_a_copy_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    let ui = window(&file.join("recovery"), None);
    assert!(ui.invoke_keep_now(60_000), "nothing would be lost");
    type_in_cell(&ui, "typed");
    assert!(!ui.invoke_keep_now(60_000));
}

#[test]
fn copies_that_fail_again_are_told_again() {
    let folder = Folder::new();
    let ui = window(&folder.path(), None);
    let mut files = std::fs::read_dir(folder.path()).unwrap().flatten();
    // Something is where the note of the copy goes.
    let taken = files.next().unwrap().path().with_extension("txt");
    for text in ["one", "two"] {
        std::fs::create_dir(&taken).unwrap();
        type_in_cell(&ui, text);
        for _ in 0..2 {
            assert!(!ui.invoke_keep_now(60_000));
            wait(2_000);
        }
        let told = ui.get_message();
        assert!(told.starts_with("No recovery copy can be kept"), "{told}");
        ui.set_message("".into());
        wait(2_000);
        assert_eq!(ui.get_message(), "", "once is enough");
        std::fs::remove_dir(&taken).unwrap();
        assert!(ui.invoke_keep_now(60_000));
        wait(2_000);
        std::fs::remove_file(&taken).unwrap();
    }
    ui.invoke_discard();
}

/// A desktop can take the display away, and nobody is asked.
#[test]
fn a_window_that_ends_by_itself_leaves_a_last_copy() {
    let folder = Folder::new();
    let ui = window(&folder.path(), None);
    type_in_cell(&ui, "typed");
    keep_last_copy(&ui);
    assert_eq!(copies(&folder.path()).len(), 1);
    ui.invoke_discard();
    keep_last_copy(&ui);
    assert!(copies(&folder.path()).is_empty(), "it was discarded");
}
