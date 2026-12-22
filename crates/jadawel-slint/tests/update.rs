// SPDX-License-Identifier: MPL-2.0
//! UI integration tests for the in-app update banner, bilingual "Check for updates"
//! command palette entry, and dirty/mid-edit install handoff guard across
//! `JadawelEditor` and `JadawelWindow`.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use i_slint_backend_testing::ElementHandle;
use jadawel_core::EditSession;
use jadawel_slint::update::{
    parse_release_public_key, HandoffDecision, ManualCheckAction, UpdateModel, RELEASE_PUB_HEX,
};
use jadawel_slint::{
    bind_editor, demo_workbook, Accents, EditAction, JadawelController, JadawelEditor,
    JadawelWindow, KitText, MemoryClipboard, Tokens, UpdatePhase,
};
use maktab_kit::update::{AuthenticodePolicy, Lang, ReleaseAsset, StagedUpdate, UpdateConfig};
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

fn staged_update_model() -> UpdateModel {
    let key = parse_release_public_key(RELEASE_PUB_HEX).unwrap();
    let mut cfg = UpdateConfig::with_dirs(
        "Jadawel",
        "جداول",
        "0.1.7",
        "https://github.com/Hamza-Labs-Core/Jadawel/releases/latest/download/release.json",
        key,
        PathBuf::from("/tmp/jadawel-install"),
        PathBuf::from("/tmp/jadawel-staging"),
    );
    cfg.authenticode_policy = AuthenticodePolicy::RequireValid;
    let mut model = UpdateModel::new(cfg, true, Lang::En);
    assert_eq!(
        model.request_manual_check(Duration::from_secs(5)),
        ManualCheckAction::StartWorker
    );
    model.finish_check(
        Duration::from_secs(6),
        0,
        Ok(Some(StagedUpdate {
            version: "0.2.0".to_owned(),
            target: "windows-x64".to_owned(),
            path: PathBuf::from("JadawelSetup-0.2.0-windows-x64.exe"),
            asset: ReleaseAsset {
                size: 1024,
                sha256: "0".repeat(64),
                url: None,
                filename: None,
            },
        })),
    );
    model
}

#[test]
fn editor_palette_and_update_banner_wire_check_install_and_dismiss() {
    if !has_debug_info() {
        return;
    }
    i_slint_backend_testing::init_no_event_loop();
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
        click_label(&ui, &t.get_command_field_label());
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
    i_slint_backend_testing::init_no_event_loop();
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

#[test]
fn editor_handoff_guard_blocks_inline_cell_edit_formula_bar_and_dirty_workbook() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = JadawelEditor::new().unwrap();
    bind_editor(&ui, EditSession::new_blank(false), None).unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.show().unwrap();
    ui.invoke_focus_grid();

    let mut model = staged_update_model();

    // Clean workbook with grid focused: not dirty, not mid-edit.
    assert!(!ui.get_dirty());
    assert!(!ui.get_editing_active());

    // 1. Active inline cell edit (F2) blocks handoff even before any workbook commit.
    press_key(ui.window(), Key::F2);
    assert!(ui.get_inline_edit());
    assert!(ui.get_editing_active());
    assert!(!ui.get_dirty());
    assert_eq!(
        model.begin_handoff(ui.get_dirty(), ui.get_editing_active(), false),
        HandoffDecision::BlockedEditing
    );
    assert_eq!(model.banner_view().phase, UpdatePhase::Blocked);

    // Cancel inline edit -> returns to clean state.
    press_key(ui.window(), Key::Escape);
    assert!(!ui.get_inline_edit());
    assert!(!ui.get_editing_active());

    // 2. Active formula-bar edit blocks handoff even before commit.
    ui.invoke_focus_formula();
    ui.set_draft("=1+2".into());
    assert!(ui.get_editing_active());
    assert!(!ui.get_dirty());
    assert_eq!(
        model.begin_handoff(ui.get_dirty(), ui.get_editing_active(), false),
        HandoffDecision::BlockedEditing
    );

    // 3. Committed unsaved edit sets dirty=true -> blocks handoff as BlockedDirty.
    assert!(ui.invoke_action(EditAction::Commit, 0));
    ui.invoke_focus_grid();
    assert!(ui.get_dirty());
    assert!(!ui.get_editing_active());
    assert_eq!(
        model.begin_handoff(ui.get_dirty(), ui.get_editing_active(), false),
        HandoffDecision::BlockedDirty
    );
    assert_eq!(model.banner_view().phase, UpdatePhase::Blocked);

    // 4. Undo back to clean state -> handoff proceeds cleanly.
    assert!(ui.invoke_action(EditAction::Undo, 0));
    assert!(!ui.get_dirty());
    assert!(!ui.get_editing_active());
    assert!(matches!(
        model.begin_handoff(ui.get_dirty(), ui.get_editing_active(), false),
        HandoffDecision::Proceed(_)
    ));
}

#[test]
fn viewer_window_wires_update_banner_in_ltr_and_rtl() {
    if !has_debug_info() {
        return;
    }
    i_slint_backend_testing::init_no_event_loop();
    let ctrl = JadawelController::with_clipboard(demo_workbook(), Arc::new(MemoryClipboard::new()));
    let ui = JadawelWindow::new().unwrap();
    ui.window().set_size(LogicalSize::new(1100., 700.));
    ctrl.bind_window(&ui);
    ui.show().unwrap();

    assert_eq!(
        ui.global::<Tokens>().get_accent(),
        ui.global::<Accents>().get_jadawel()
    );
    assert_eq!(ui.get_update_phase(), UpdatePhase::Idle);
    assert_eq!(ui.get_update_banner_height(), 0.0);

    let checks = Rc::new(Cell::new(0usize));
    let installs = Rc::new(Cell::new(0usize));
    let dismisses = Rc::new(Cell::new(0usize));

    let c = checks.clone();
    ui.on_check_updates(move || c.set(c.get() + 1));
    let i = installs.clone();
    ui.on_install_update(move || i.set(i.get() + 1));
    let d = dismisses.clone();
    ui.on_dismiss_update(move || d.set(d.get() + 1));

    for (rtl, dark) in [(false, false), (true, true)] {
        ui.set_ui_rtl(rtl);
        ui.set_dark_theme(dark);
        ui.set_update_phase(UpdatePhase::Available);
        ui.set_update_version("0.2.0".into());
        ui.set_update_message("Jadawel 0.2.0 is available.".into());
        assert_eq!(ui.get_update_banner_height(), 42.0);

        let t = ui.global::<KitText>();
        let before_i = installs.get();
        click_label(&ui, &t.get_update_now());
        assert_eq!(installs.get(), before_i + 1);

        let before_d = dismisses.get();
        click_label(&ui, &t.get_update_dismiss());
        assert_eq!(dismisses.get(), before_d + 1);
    }

    ui.set_update_phase(UpdatePhase::Failed);
    ui.set_update_message("Update failed.".into());
    let t = ui.global::<KitText>();
    let before_c = checks.get();
    click_label(&ui, &t.get_update_retry());
    assert_eq!(checks.get(), before_c + 1);

    // About dialog exposes a reachable bilingual "Check for updates" button in JadawelWindow.
    for (rtl, label) in [
        (false, "Check for updates"),
        (true, "التحقق من وجود تحديثات"),
    ] {
        ui.set_ui_rtl(rtl);
        ui.invoke_open_about();
        assert!(ui.get_show_about());
        let before = checks.get();
        click_label(&ui, label);
        assert_eq!(
            checks.get(),
            before + 1,
            "About dialog manual check should trigger check-updates (rtl={rtl})"
        );
        assert!(
            !ui.get_show_about(),
            "clicking Check for updates should close the About dialog"
        );
    }
}
