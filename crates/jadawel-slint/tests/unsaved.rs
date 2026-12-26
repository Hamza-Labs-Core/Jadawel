// SPDX-License-Identifier: MPL-2.0
//! The question about unsaved changes as the user meets it: with a pointer that is too
//! fast, long names, and another language while it is open.
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use i_slint_core::input::{InternalKeyEvent, KeyEventType};
use jadawel_core::{EditSession, SecurityLimits};
use jadawel_slint::{
    open_editor_file, CellFormat, EditAction as A, EntryForm, FilterForm, JadawelEditor,
    PrintState, RuleForm, TableForm,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, SharedString};
use std::cell::Cell;
use std::path::PathBuf;
use std::time::Duration;

fn wait(ms: u64) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
}

/// A window on a file of this name.
fn opened(name: &str) -> (tempfile::TempDir, PathBuf, JadawelEditor) {
    thread_local!(static READY: Cell<bool> = const { Cell::new(false) });
    if !READY.replace(true) {
        i_slint_backend_testing::init_no_event_loop();
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(name);
    std::fs::write(&file, "a,1\n").unwrap();
    let ui = JadawelEditor::new().unwrap();
    open_editor_file(&ui, file.clone()).unwrap();
    ui.set_ui_rtl(false);
    ui.window().set_size(LogicalSize::new(1200., 760.));
    ui.show().unwrap();
    ui.invoke_focus_grid();
    (dir, file, ui)
}

/// A window on a list with a title, with nothing to save.
fn list() -> (tempfile::TempDir, PathBuf, JadawelEditor) {
    let (dir, file, before) = opened("before.csv");
    before.hide().unwrap();
    std::fs::write(&file, "Name,Count\na,1\nb,2\nc,3\n").unwrap();
    let ui = JadawelEditor::new().unwrap();
    open_editor_file(&ui, file.clone()).unwrap();
    ui.set_ui_rtl(false);
    ui.window().set_size(LogicalSize::new(1200., 760.));
    ui.show().unwrap();
    ui.invoke_focus_grid();
    wait(1);
    assert!(!ui.get_dirty());
    (dir, file, ui)
}

/// The same, with a change that is not saved.
fn changed(name: &str) -> (tempfile::TempDir, PathBuf, JadawelEditor) {
    let (dir, file, ui) = opened(name);
    ui.set_draft("typed".into());
    assert!(ui.invoke_action(A::Commit, 0) && ui.get_dirty());
    (dir, file, ui)
}

fn close(ui: &JadawelEditor) {
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    wait(1);
    assert!(ui.get_unsaved_open() && ui.window().is_visible());
}

fn press(ui: &JadawelEditor, key: Key) {
    let text = SharedString::from(key);
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    wait(1);
}

/// The middle of an answer.
fn answer(ui: &JadawelEditor, label: &str) -> LogicalPosition {
    let button = ElementHandle::find_by_accessible_label(ui, label)
        .find(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .unwrap_or_else(|| panic!("no answer {label:?}"));
    let (at, size) = (button.absolute_position(), button.size());
    LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.)
}

fn click(ui: &JadawelEditor, position: LogicalPosition) {
    let button = PointerEventButton::Left;
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    wait(1);
}

/// The box with this title, if it shows.
fn question(ui: &JadawelEditor, title: &str) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(ui, title)
        .find(|e| e.accessible_role() == Some(AccessibleRole::Groupbox))
}

#[test]
fn a_double_click_on_close_answers_nothing() {
    let (_dir, file, ui) = changed("plan.csv");
    let beside = LogicalPosition::new(4., 740.);
    for place in ["Save", "Keep editing", "Discard changes", ""] {
        close(&ui);
        // The second click lands on whatever came up under the pointer.
        let place = if place.is_empty() {
            beside
        } else {
            answer(&ui, place)
        };
        click(&ui, place);
        assert!(ui.get_unsaved_open() && ui.window().is_visible());
        press(&ui, Key::Escape);
        assert!(!ui.get_unsaved_open() && ui.get_dirty());
        assert!(ui.get_grid_has_focus());
    }
    close(&ui);
    wait(600);
    click(&ui, answer(&ui, "Discard changes"));
    assert!(!ui.window().is_visible());
    assert_eq!(std::fs::read(&file).unwrap(), b"a,1\n");
}

/// Cmd+Q on macOS ends in `ask-to-quit`, from the app menu.
#[test]
fn quitting_asks_like_the_close_button() {
    let (_dir, file, ui) = changed("plan.csv");
    ui.invoke_ask_to_quit();
    wait(1);
    assert!(ui.get_unsaved_open() && ui.window().is_visible());
    press(&ui, Key::Escape);
    assert!(ui.window().is_visible() && ui.get_dirty());
    ui.invoke_ask_to_quit();
    wait(1);
    for key in [Key::Tab, Key::Tab, Key::Return] {
        press(&ui, key);
    }
    assert!(!ui.window().is_visible());
    assert_eq!(std::fs::read(&file).unwrap(), b"a,1\n");
}

#[test]
fn long_names_and_names_from_right_to_left_fit() {
    let long = "a very long name of a workbook ".repeat(3);
    for name in [
        format!("{long}2026.csv"),
        format!("{}.csv", "خطة المبيعات والفروع ".repeat(4).trim()),
        "خطة 2026 (final).csv".into(),
    ] {
        let (_dir, _, ui) = changed(&name);
        let short = maktab_kit::names::short(&name);
        assert!(short.ends_with(".csv"));
        for size in [LogicalSize::new(1200., 760.), LogicalSize::new(860., 540.)] {
            ui.window().set_size(size);
            close(&ui);
            let title = format!("Save changes to “\u{2068}{short}\u{2069}” before closing?");
            let shown = question(&ui, &title).unwrap_or_else(|| panic!("no question {title:?}"));
            let (at, own) = (shown.absolute_position(), shown.size());
            assert!(at.x >= 0. && at.x + own.width <= size.width);
            for label in ["Save", "Keep editing", "Discard changes"] {
                let middle = answer(&ui, label);
                assert!(middle.x > 0. && middle.x < size.width);
            }
            press(&ui, Key::Escape);
            assert!(ui.get_dirty() && !ui.get_unsaved_open());
        }
    }
}

#[test]
fn the_language_can_change_while_the_question_is_open() {
    let (_dir, file, ui) = changed("plan.csv");
    close(&ui);
    ui.set_ui_rtl(true);
    wait(1);
    assert!(question(
        &ui,
        "أتريد حفظ التغييرات في «\u{2068}plan.csv\u{2069}» قبل الإغلاق؟"
    )
    .is_some());
    let across = ["حفظ", "متابعة التحرير", "تجاهل التغييرات"].map(|label| answer(&ui, label).x);
    assert!(across[1] > across[2], "{across:?}");
    // The keyboard is still in the question.
    press(&ui, Key::Tab);
    press(&ui, Key::Return);
    assert!(!ui.get_unsaved_open() && ui.get_dirty());
    assert!(ui.window().is_visible() && ui.get_grid_has_focus());
    assert_eq!(std::fs::read(&file).unwrap(), b"a,1\n");
}

#[test]
fn an_unfinished_formula_is_not_asked_about_twice() {
    let (_dir, file, ui) = changed("plan.csv");
    let weak = ui.as_weak();
    ui.on_update_answer(move |_| weak.unwrap().invoke_ask_update(false));
    ui.set_draft("=SUM(A1+)".into());
    for updating in [true, false] {
        ui.set_message("".into());
        if updating {
            ui.invoke_ask_update(true);
        } else {
            close(&ui);
        }
        press(&ui, Key::Return);
        assert!(!ui.get_unsaved_open() && ui.get_dialog().is_empty());
        assert!(!ui.get_message().is_empty(), "it says why");
        assert_eq!(ui.get_draft(), "=SUM(A1+)");
        assert!(ui.window().is_visible() && ui.get_dirty());
        assert!(!ui.get_closing() && !ui.get_update_asking());
        assert_eq!(std::fs::read(&file).unwrap(), b"a,1\n");
    }
}

/// Asked to close once more, the window does not take that for an answer.
#[test]
fn closing_again_answers_nothing() {
    let (_dir, file, ui) = changed("plan.csv");
    for _ in 0..3 {
        close(&ui);
        wait(1500);
        assert!(ui.get_unsaved_open() && ui.get_dirty() && !ui.get_closing());
    }
    press(&ui, Key::Escape);
    assert!(!ui.get_unsaved_open() && ui.get_dirty() && ui.window().is_visible());
    assert_eq!(std::fs::read(&file).unwrap(), b"a,1\n");

    // The same for the question about a print job.
    let state = ui.global::<PrintState>();
    let stops = std::rc::Rc::new(Cell::new(0));
    let seen = stops.clone();
    state.on_stop(move || seen.set(seen.get() + 1));
    state.set_open(true);
    state.set_printing(true);
    for _ in 0..3 {
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        wait(1500);
        assert!(state.get_asking() && state.get_printing() && state.get_open());
        assert!(ui.window().is_visible() && !ui.get_unsaved_open());
    }
    assert_eq!(stops.get(), 0);
}

fn write(ui: &JadawelEditor, text: &str) {
    for letter in text.chars() {
        let text = SharedString::from(letter);
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
        wait(1);
    }
}

/// Bring a dialog or a form up, and change it if wanted.
fn bring(ui: &JadawelEditor, what: &str, changes: bool) {
    match what {
        "rename" => ui.invoke_open_dialog("rename".into(), ui.get_sheet_name()),
        "size" => ui.invoke_open_size(true),
        "number-format" => ui.invoke_open_number_format(),
        "colour" => ui.invoke_open_colours("fill".into()),
        "table" => ui.invoke_open_table(),
        "filter" => ui.invoke_run_command(34),
        "rule" => ui.invoke_run_command(80),
        _ => ui.invoke_run_command(113),
    }
    wait(1);
    let (rule, entry) = (ui.global::<RuleForm>(), ui.global::<EntryForm>());
    match what {
        "rule" => assert!(rule.invoke_run("new".into(), 0, "".into())),
        "validation" => assert!(entry.invoke_run("new".into(), 0, "".into())),
        _ => assert_eq!(ui.get_dialog(), what, "{}", ui.get_message()),
    }
    if !changes {
        return;
    }
    match what {
        "rename" => ui.set_parameter("Sales".into()),
        "size" => write(ui, "31"),
        "number-format" => write(ui, "0.000"),
        "colour" => press(ui, Key::DownArrow),
        "table" => ui.global::<TableForm>().set_total(true),
        "filter" => ui.global::<FilterForm>().invoke_toggle(0),
        "rule" => {
            assert!(rule.invoke_run("field".into(), 0, "2".into()));
            assert!(rule.invoke_run("field".into(), 1, "3".into()));
        }
        _ => assert!(entry.invoke_run("one".into(), 0, "yes, no".into())),
    }
}

const FORMS: [&str; 8] = [
    "rename",
    "size",
    "number-format",
    "colour",
    "table",
    "filter",
    "rule",
    "validation",
];

#[test]
fn a_dialog_that_was_changed_is_asked_about() {
    for what in FORMS {
        let (_dir, _, ui) = list();
        bring(&ui, what, true);
        assert!(!ui.get_dirty(), "{what}");
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        wait(1);
        let rule = ui.global::<RuleForm>().get_message();
        assert!(ui.get_unsaved_open(), "{what}: {}{rule}", ui.get_message());
        assert!(ui.get_dirty() && ui.window().is_visible(), "{what}");
        assert!(says_applied(&ui), "{what}");
        press(&ui, Key::Escape);
        assert!(ui.get_dialog().is_empty() && ui.window().is_visible());
        assert!(!ui.global::<RuleForm>().get_editing());
        assert!(!ui.global::<EntryForm>().get_editing());
        if what == "rename" {
            assert_eq!(ui.get_sheet_name(), "Sales");
        }
    }
}

#[test]
fn a_dialog_that_is_only_open_is_not_asked_about() {
    for what in FORMS {
        let (_dir, file, ui) = list();
        let before = std::fs::read(&file).unwrap();
        bring(&ui, what, false);
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        wait(1);
        assert!(!ui.get_unsaved_open(), "{what}");
        assert!(!ui.window().is_visible(), "{what}: {}", ui.get_message());
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }
}

/// What cannot be used stays with the window, for an update too.
#[test]
fn a_dialog_that_cannot_be_used_keeps_the_window_and_says_why() {
    let (_dir, _, ui) = list();
    bring(&ui, "size", false);
    write(&ui, "9999");
    for _ in 0..2 {
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        wait(1);
        assert!(ui.window().is_visible() && !ui.get_unsaved_open());
        assert!(ui.get_dialog() == "size" && !ui.get_message().is_empty());
        assert!(!ui.invoke_settle_open());
    }
    press(&ui, Key::Escape);
    assert!(ui.get_dialog().is_empty() && !ui.get_dirty());

    bring(&ui, "rule", false);
    let form = ui.global::<RuleForm>();
    assert!(form.invoke_run("cells".into(), 0, "no cells".into()));
    for _ in 0..2 {
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        wait(1);
        assert!(ui.window().is_visible() && !ui.get_unsaved_open());
        assert!(form.get_editing() && !form.get_message().is_empty());
        assert!(!ui.invoke_settle_open());
    }
    form.invoke_run("cancel".into(), 0, "".into());
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    wait(1);
    assert!(!ui.window().is_visible());
}

/// What the end of the session hears; src/recent.rs has the window that asks where to save.
/// tests/session_end of the app has the messages of the
/// system for some of these.
#[cfg(feature = "winit")]
mod end {
    use super::*;
    use jadawel_slint::leaving::{is_closing, unsaved};
    use maktab_kit::session::Unsaved;

    const CHANGES: Unsaved = Unsaved::of(true, false);
    const RUNS: Unsaved = Unsaved::of(false, true);

    /// Whether something is unsaved, and whether the window is on its way to close. The copy
    /// comes first, as there.
    fn heard(ui: &JadawelEditor) -> (Unsaved, bool) {
        ui.invoke_keep_now(3_000);
        (unsaved(ui), is_closing(ui))
    }

    #[test]
    fn it_hears_what_is_unsaved() {
        let (_dir, _, ui) = list();
        assert_eq!(heard(&ui), (Unsaved::NOTHING, false));
        // A dialog that is only looked at has nothing, and one with a value that cannot be
        // used has something.
        bring(&ui, "size", false);
        assert_eq!(heard(&ui), (Unsaved::NOTHING, false));
        write(&ui, "9999");
        assert_eq!(heard(&ui), (CHANGES, false));
        assert!(!ui.get_dirty() && ui.get_dialog() == "size");
        press(&ui, Key::Escape);
        assert_eq!(heard(&ui), (Unsaved::NOTHING, false));
        // A job on its way to the printer.
        ui.global::<PrintState>().set_open(true);
        ui.global::<PrintState>().set_printing(true);
        assert_eq!(heard(&ui), (RUNS, true));
        ui.global::<PrintState>().set_printing(false);
        ui.global::<PrintState>().set_open(false);
        // What the copy brought into the workbook is news in the question after it.
        bring(&ui, "rename", true);
        assert_eq!(heard(&ui), (CHANGES, false));
        close(&ui);
        assert!(ui.get_brought_in());
        assert_eq!(heard(&ui), (CHANGES, true));
        press(&ui, Key::Escape);
        assert_eq!(heard(&ui), (CHANGES, false));
        close(&ui);
        assert!(!ui.get_brought_in());
        press(&ui, Key::Escape);
        // The question is over once the window agreed to an update.
        ui.set_update_installing(true);
        assert_eq!(heard(&ui), (Unsaved::NOTHING, false));
        ui.set_update_installing(false);
    }

    /// The copy for a shutdown tries a value that cannot be used, and the request to close
    /// comes after it. The value and the reason stay, however often that happens.
    #[test]
    fn a_refused_value_stays_after_the_copy_for_a_shutdown() {
        for what in ["size", "rule"] {
            let (_dir, _, ui) = list();
            bring(&ui, what, false);
            let form = ui.global::<RuleForm>();
            if what == "size" {
                write(&ui, "9999");
            } else {
                assert!(form.invoke_run("cells".into(), 0, "no cells".into()));
            }
            for _ in 0..3 {
                assert_eq!(heard(&ui), (CHANGES, false), "{what}");
                ui.window().dispatch_event(WindowEvent::CloseRequested);
                wait(1);
                assert!(ui.window().is_visible() && !ui.get_unsaved_open(), "{what}");
                if what == "size" {
                    assert!(ui.get_dialog() == "size" && !ui.get_message().is_empty());
                } else {
                    assert!(form.get_editing() && !form.get_message().is_empty());
                }
            }
            if what == "size" {
                press(&ui, Key::Escape);
            } else {
                form.invoke_run("cancel".into(), 0, "".into());
            }
            assert_eq!(heard(&ui), (Unsaved::NOTHING, false), "{what}");
        }
    }

    /// What the copy for a shutdown brought in was saved. The next question is about something
    /// else.
    #[test]
    fn what_was_brought_in_and_saved_is_no_news() {
        let (_dir, _, ui) = list();
        bring(&ui, "size", true);
        assert_eq!(heard(&ui), (CHANGES, false));
        let file = ui.get_workbook_path();
        let book = PathBuf::from(file.as_str()).with_extension("xlsx");
        ui.set_parameter(book.to_string_lossy().as_ref().into());
        assert!(ui.invoke_action(A::Save, 0), "{}", ui.get_message());
        assert!(!ui.get_dirty());
        ui.set_draft("typed".into());
        assert!(ui.invoke_action(A::Commit, 0) && ui.get_dirty());
        close(&ui);
        assert!(!ui.get_brought_in() && !says_applied(&ui));
    }
}

const APPLIED: [&str; 2] = [
    "This includes what you entered or chose but had not applied yet.",
    "يشمل ذلك ما أدخلته أو اخترته ولم تطبّقه بعد.",
];

fn says_applied(ui: &JadawelEditor) -> bool {
    let words = APPLIED[usize::from(ui.get_ui_rtl())];
    ElementHandle::find_by_accessible_label(ui, words)
        .any(|e| e.size().width > 0. && e.size().height > 0.)
}

/// Click a field of the format pane, which selects all of it, and type.
fn type_in_pane(ui: &JadawelEditor, field: &str, text: &str) {
    if field == "Font name" {
        let label = format!("Font: {}", ui.get_font_name());
        click(ui, answer(ui, &label));
        wait(600);
    }
    let found = ElementHandle::find_by_accessible_label(ui, field)
        .find(|e| e.accessible_role() == Some(AccessibleRole::TextInput) && e.size().width > 0.)
        .unwrap_or_else(|| panic!("no field {field:?}"));
    let (at, size) = (found.absolute_position(), found.size());
    click(
        ui,
        LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.),
    );
    write(ui, text);
}

/// A font and a size count without their Enter, also when another program is in front.
#[test]
fn what_is_typed_in_the_format_pane_is_asked_about() {
    for (field, text) in [("Font size", "17"), ("Font name", "Courier New")] {
        for away in [false, true] {
            let (_dir, _, ui) = list();
            type_in_pane(&ui, field, text);
            assert!(!ui.get_dirty(), "{field}");
            if away {
                ui.window()
                    .dispatch_event(WindowEvent::WindowActiveChanged(false));
                wait(1);
            }
            close(&ui);
            assert!(ui.get_dirty() && says_applied(&ui), "{field}, {away}");
            // Asked again, it still says so.
            close(&ui);
            assert!(says_applied(&ui));
            let has = match field {
                "Font size" => ui.global::<CellFormat>().get_size(),
                _ => ui.get_font_name(),
            };
            assert_eq!(has, text);
            ui.window()
                .dispatch_event(WindowEvent::WindowActiveChanged(true));
            wait(1);
            press(&ui, Key::Escape);
            close(&ui);
            assert!(!says_applied(&ui), "it is no news any more");
        }
    }
}

#[test]
fn a_size_that_cannot_be_used_keeps_the_window_and_one_that_was_left_does_not() {
    let (_dir, _, ui) = list();
    type_in_pane(&ui, "Font size", "9999");
    for _ in 0..2 {
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        wait(1);
        assert!(ui.window().is_visible() && !ui.get_unsaved_open());
        assert!(!ui.get_message().is_empty() && !ui.get_dirty());
    }
    // The keyboard goes to the sheet, and the field shows the size of the cell again.
    ui.invoke_focus_grid();
    wait(1);
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    wait(1);
    assert!(!ui.window().is_visible());
}

/// A column has one filter. Nobody can say which of two is meant.
#[test]
fn a_filter_with_two_changed_parts_keeps_the_window() {
    for rtl in [false, true] {
        let (_dir, _, ui) = list();
        ui.set_ui_rtl(rtl);
        bring(&ui, "filter", true);
        let form = ui.global::<FilterForm>();
        form.set_value_one("b".into());
        assert_eq!(form.invoke_changed_part(), -2);
        for _ in 0..2 {
            ui.window().dispatch_event(WindowEvent::CloseRequested);
            wait(1);
            assert!(ui.window().is_visible() && !ui.get_unsaved_open());
            assert_eq!(ui.get_dialog(), "filter");
            assert!(!ui.get_message().is_empty() && !ui.get_dirty());
        }
        // One of them is put back, so the other one counts.
        form.set_value_one("".into());
        close(&ui);
        assert!(ui.get_dirty() && says_applied(&ui));
    }
}

/// A word as an input method shows it before it is finished.
fn compose(ui: &JadawelEditor, word: &str) {
    let event = InternalKeyEvent {
        event_type: KeyEventType::UpdateComposition,
        preedit_text: word.into(),
        ..Default::default()
    };
    ui.window().dispatch_event(WindowEvent::internal(event));
    wait(1);
}

/// The cell of a saved file is open for typing, and nothing is typed yet.
fn typing(formula: bool) -> (tempfile::TempDir, PathBuf, JadawelEditor) {
    let (dir, file, ui) = opened("plan.csv");
    wait(1);
    if formula {
        ui.invoke_focus_formula();
    } else {
        press(&ui, Key::F2);
    }
    wait(1);
    assert_eq!(ui.get_formula_has_focus(), formula);
    assert_eq!(ui.get_entry_has_focus(), !formula);
    assert!(!ui.get_dirty() && !ui.get_pending_edit());
    (dir, file, ui)
}

#[test]
fn a_word_that_is_still_composed_is_asked_about() {
    for formula in [false, true] {
        let (_dir, file, ui) = typing(formula);
        let before = ui.get_draft();
        compose(&ui, "\u{6f22}");
        assert_eq!(ui.get_draft(), before);
        assert!(!ui.get_dirty() && !ui.get_pending_edit());
        close(&ui);
        assert!(ui.get_pending_edit() && ui.get_draft().contains('\u{6f22}'));
        let draft = ui.get_draft();
        press(&ui, Key::Escape);
        assert!(ui.window().is_visible() && !ui.get_unsaved_open());
        assert_eq!(ui.get_draft(), draft, "it comes once");
        close(&ui);
        press(&ui, Key::Return);
        // Only Excel files are written over, so Save asks for a place first.
        assert_eq!(ui.get_dialog(), "save", "{}", ui.get_message());
        assert!(ui.window().is_visible());
        let copy = file.with_file_name("copy.xlsx");
        ui.set_parameter(copy.to_string_lossy().as_ref().into());
        ui.invoke_confirm();
        assert!(!ui.window().is_visible(), "{}", ui.get_message());
        let bytes = std::fs::read(&copy).unwrap();
        let saved = EditSession::open(&bytes, None, &SecurityLimits::default()).unwrap();
        let cell = saved.workbook().sheets[0].get_cell(0, 0).unwrap();
        let text = cell.value.to_plain_string();
        assert_eq!(text.matches('\u{6f22}').count(), 1, "{text}");
        assert_eq!(std::fs::read(&file).unwrap(), b"a,1\n");
    }
}

#[test]
fn a_cell_that_is_only_open_is_not_asked_about() {
    for formula in [false, true] {
        let (_dir, file, ui) = typing(formula);
        // The input method was called off.
        compose(&ui, "\u{6f22}");
        compose(&ui, "");
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        wait(1);
        assert!(!ui.get_unsaved_open() && !ui.window().is_visible());
        assert_eq!(std::fs::read(&file).unwrap(), b"a,1\n");
    }
}
