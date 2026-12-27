// SPDX-License-Identifier: MPL-2.0
//! UI integration tests for the in-app update banner, bilingual "Check for updates"
//! command palette entry, and the question about unsaved changes in `JadawelEditor`.

#[path = "support/palette.rs"]
mod palette;
#[path = "support/platform.rs"]
mod test_platform;

use std::cell::Cell;
use std::rc::Rc;

use i_slint_backend_testing::ElementHandle;
use jadawel_core::EditSession;
use jadawel_slint::{
    bind_editor, Accents, EditAction, JadawelEditor, KitText, Tokens, UpdatePhase,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};

fn tap(window: &slint::Window, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

fn click_label(component: &impl ComponentHandle, label: &str) {
    let element = ElementHandle::find_by_accessible_label(component, label)
        .find(|e| e.size().width > 0.)
        .unwrap_or_else(|| panic!("no visible element labelled {label:?}"));
    let (at, size) = (element.absolute_position(), element.size());
    tap(
        component.window(),
        at.x + size.width / 2.,
        at.y + size.height / 2.,
    );
}

fn press_key(window: &slint::Window, text: impl Into<SharedString>) {
    let text = text.into();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

fn type_text(window: &slint::Window, text: &str) {
    for c in text.chars() {
        press_key(window, c.to_string());
    }
}

fn has_debug_info() -> bool {
    if !jadawel_slint::ui_has_debug_info() {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must build the tests with SLINT_EMIT_DEBUG_INFO=1"
        );
        return false;
    }
    true
}

#[test]
fn editor_palette_and_update_banner_wire_check_install_and_dismiss() {
    if !has_debug_info() {
        return;
    }
    test_platform::init_platform(false);
    let ui = JadawelEditor::new().unwrap();
    bind_editor(&ui, EditSession::new_blank(false), None).unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.show().unwrap();
    ui.invoke_focus_grid();

    // Jadawel keeps its green #10b981 accent and hides the banner while idle.
    assert_eq!(
        ui.global::<Tokens>().get_accent(),
        ui.global::<Accents>().get_jadawel()
    );
    assert_eq!(ui.get_update_phase(), UpdatePhase::Idle);
    assert_eq!(ui.get_update_banner_height(), 0.0);
    let baseline_grid_y = ui.get_grid_y();
    let baseline_grid_h = ui.get_grid_height();

    let checks = Rc::new(Cell::new(0usize));
    let installs = Rc::new(Cell::new(0usize));
    let dismisses = Rc::new(Cell::new(0usize));

    let c = checks.clone();
    ui.on_check_updates(move || c.set(c.get() + 1));
    let i = installs.clone();
    ui.on_install_update(move || i.set(i.get() + 1));
    let d = dismisses.clone();
    ui.on_dismiss_update(move || d.set(d.get() + 1));

    // Command palette runs "Check for updates" in both English (LTR) and Arabic (RTL).
    for (rtl, dark) in [(false, false), (true, true)] {
        ui.set_ui_rtl(rtl);
        ui.set_dark_theme(dark);
        let t = ui.global::<KitText>();
        let before = checks.get();
        click_label(&ui, palette::command_label(&ui));
        type_text(ui.window(), &t.get_check_for_updates());
        press_key(ui.window(), Key::Return);
        assert_eq!(
            checks.get(),
            before + 1,
            "palette check-for-updates command should fire (rtl={rtl}, dark={dark})"
        );
    }

    // Banner slides cleanly below TitleBar, shifting grid down by 42px in LTR & RTL, light & dark.
    for (rtl, dark) in [(false, false), (true, true)] {
        ui.set_ui_rtl(rtl);
        ui.set_dark_theme(dark);
        ui.set_update_phase(UpdatePhase::Available);
        ui.set_update_version("0.2.0".into());
        ui.set_update_message(if rtl {
            "الإصدار 0.2.0 من «جداول» متاح الآن.".into()
        } else {
            "Jadawel 0.2.0 is available.".into()
        });
        // A queued language notification must not clear this editor-owned banner
        // while the shared controller is idle.
        ui.invoke_ui_rtl_changed(rtl);
        assert_eq!(ui.get_update_phase(), UpdatePhase::Available);
        assert_eq!(ui.get_update_banner_height(), 42.0);
        assert_eq!(ui.get_grid_y(), baseline_grid_y + 42.0);
        assert_eq!(ui.get_grid_height(), baseline_grid_h - 42.0);

        let t = ui.global::<KitText>();
        let before_install = installs.get();
        click_label(&ui, &t.get_update_now());
        assert_eq!(installs.get(), before_install + 1);

        let before_dismiss = dismisses.get();
        click_label(&ui, &t.get_update_dismiss());
        assert_eq!(dismisses.get(), before_dismiss + 1);
    }

    // Error state exposes retry button wired to check-updates.
    ui.set_ui_rtl(false);
    ui.set_update_phase(UpdatePhase::Failed);
    ui.set_update_message("Update failed. Could not reach the update server.".into());
    let t = ui.global::<KitText>();
    let before = checks.get();
    click_label(&ui, &t.get_update_retry());
    assert_eq!(checks.get(), before + 1);

    // Blocked state routes banner Retry to install-update (distinct from palette check-updates).
    ui.set_update_phase(UpdatePhase::Blocked);
    ui.set_update_message("Finish saving before updating.".into());
    let before_installs = installs.get();
    let before_checks = checks.get();
    click_label(&ui, &t.get_update_retry());
    assert_eq!(installs.get(), before_installs + 1);
    assert_eq!(checks.get(), before_checks);

    // Returning to idle restores exact grid layout.
    ui.set_update_phase(UpdatePhase::Idle);
    assert_eq!(ui.get_update_banner_height(), 0.0);
    assert_eq!(ui.get_grid_y(), baseline_grid_y);
    assert_eq!(ui.get_grid_height(), baseline_grid_h);
}

#[test]
fn editor_update_installing_freezes_mutations_and_unfreezes_cleanly() {
    test_platform::init_platform(false);
    let ui = JadawelEditor::new().unwrap();
    bind_editor(&ui, EditSession::new_blank(false), None).unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.show().unwrap();
    ui.invoke_focus_grid();

    // Freeze workbook edits while installation handoff is in progress.
    ui.set_update_installing(true);
    assert!(!ui.get_dirty());
    assert!(!ui.get_bold());
    assert_eq!(ui.get_sheets().row_count(), 1);

    // Typing, F2 inline edit, formula focus, direct actions, navigation, and pick are all blocked.
    press_key(ui.window(), "9");
    press_key(ui.window(), Key::F2);
    assert!(!ui.get_inline_edit());
    ui.invoke_focus_formula();
    assert!(!ui.get_formula_has_focus());
    assert!(!ui.invoke_action(EditAction::Bold, 0));
    assert!(!ui.invoke_action(EditAction::AddSheet, 0));
    assert!(!ui.invoke_action(EditAction::InsertRow, 0));
    assert!(!ui.invoke_navigate(0, 1, false));
    assert!(!ui.invoke_pick(120., 60., false));
    assert!(!ui.get_dirty());
    assert!(!ui.get_bold());
    assert_eq!(ui.get_sheets().row_count(), 1);
    assert_eq!(ui.get_address(), "A1");

    // Unfreezing restores normal editing cleanly.
    ui.set_update_installing(false);
    assert!(ui.invoke_action(EditAction::Bold, 0));
    assert!(ui.get_bold());
    assert!(ui.get_dirty());
}

/// The question about unsaved changes, driven as the updater drives it.
#[test]
fn the_question_before_an_update_saves_through_the_save_dialog() {
    test_platform::init_platform(false);
    let ui = JadawelEditor::new().unwrap();
    bind_editor(&ui, EditSession::new_blank(false), None).unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.show().unwrap();
    ui.invoke_focus_grid();
    let answers = Rc::new(std::cell::RefCell::new(Vec::new()));
    let told = answers.clone();
    ui.on_update_answer(move |agreed| told.borrow_mut().push(agreed));
    assert!(ui.invoke_action(EditAction::Bold, 0));

    // What is open closes first, as its Cancel does.
    ui.invoke_open_dialog("rename".into(), "Other".into());
    ui.invoke_close_dialogs();
    assert!(ui.get_dialog().is_empty());
    assert!(answers.borrow().is_empty());

    ui.invoke_ask_update(true);
    assert!(ui.get_update_asking());
    assert_eq!(ui.get_dialog(), "update");
    // Nothing else opens over the question.
    ui.invoke_open_dialog("rename".into(), "Other".into());
    ui.invoke_open_about();
    assert_eq!(ui.get_dialog(), "update");

    // Return is Save, and leads to the usual dialog. Escape there comes back.
    press_key(ui.window(), Key::Return);
    assert_eq!(ui.get_dialog(), "save");
    assert_eq!(ui.get_parameter(), ui.get_save_path());
    press_key(ui.window(), Key::Escape);
    assert_eq!(ui.get_dialog(), "update");
    assert!(answers.borrow().is_empty());
    // Escape in the question calls the update off.
    press_key(ui.window(), Key::Escape);
    assert_eq!(answers.take(), [false]);
    ui.invoke_ask_update(false);
    assert!(ui.get_dialog().is_empty() && !ui.get_unsaved_open());

    // Tab goes from Save to Cancel update, then to Discard changes.
    ui.invoke_ask_update(true);
    press_key(ui.window(), Key::Tab);
    press_key(ui.window(), Key::Tab);
    press_key(ui.window(), Key::Return);
    assert_eq!(answers.take(), [true]);
    ui.invoke_ask_update(false);
    ui.invoke_ask_update(true);
    for _ in 0..3 {
        press_key(ui.window(), Key::Tab);
    }
    press_key(ui.window(), Key::Return);
    assert_eq!(ui.get_dialog(), "save", "Tab came back to Save");

    // A save that fails answers nothing, and says why.
    ui.set_parameter("".into());
    press_key(ui.window(), Key::Return);
    assert_eq!(ui.get_dialog(), "save");
    assert!(!ui.get_message().is_empty());
    assert!(answers.borrow().is_empty());

    // The update went on, or was called off elsewhere.
    ui.invoke_ask_update(false);
    assert!(!ui.get_update_asking() && ui.get_dialog().is_empty());
    assert!(answers.borrow().is_empty());
    assert!(ui.get_dirty());
}

/// Escape and Return on the banner call off an update that waits for windows.
#[test]
fn an_update_that_waits_can_be_called_off_from_the_banner() {
    test_platform::init_platform(false);
    let ui = JadawelEditor::new().unwrap();
    bind_editor(&ui, EditSession::new_blank(false), None).unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.show().unwrap();
    let calls = Rc::new(Cell::new(0));
    let told = calls.clone();
    ui.on_dismiss_update(move || told.set(told.get() + 1));
    // The updater would put its own state, which is idle, back on the banner.
    ui.on_ui_rtl_changed(|_| {});
    ui.set_update_phase(UpdatePhase::Waiting);
    ui.set_update_busy(true);
    ui.set_update_installing(true);
    ui.set_update_cancellable(true);
    ui.invoke_focus_grid();
    press_key(ui.window(), Key::F6);
    press_key(ui.window(), Key::Escape);
    assert_eq!(calls.get(), 1);
    if has_debug_info() {
        for (rtl, label) in [(false, "Cancel the update"), (true, "إلغاء التحديث")] {
            ui.set_ui_rtl(rtl);
            click_label(&ui, label);
        }
        assert_eq!(calls.get(), 3);
    }
}
