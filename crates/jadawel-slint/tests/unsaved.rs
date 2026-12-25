// SPDX-License-Identifier: MPL-2.0
//! The question about unsaved changes as the user meets it: with a pointer that is too
//! fast, long names, and another language while it is open.
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use i_slint_core::input::{InternalKeyEvent, KeyEventType};
use jadawel_slint::{open_editor_file, EditAction as A, JadawelEditor};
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
        assert!(!ui.window().is_visible());
        let saved = std::fs::read_to_string(&file).unwrap();
        assert_eq!(saved.matches('\u{6f22}').count(), 1, "{saved}");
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
