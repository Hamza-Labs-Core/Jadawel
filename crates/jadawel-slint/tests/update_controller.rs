// SPDX-License-Identifier: MPL-2.0
//! End-to-end integration tests driving the REAL production update controller
//! (`jadawel_slint::update::attach_editor_with_backend`) through a real Slint
//! event loop with an injectable `UpdateBackend`.
//!
//! Exercises:
//! 1. Delayed handoff freezing ALL workbook/cell/formula-bar/toolbar/palette/a11y
//!    mutations and rejecting palette "Check for updates" while installing
//! 2. Handoff failure cleanly unfreezing editing and preserving user session
//! 3. Dirty workbook -> save -> palette "Check for updates" restoring `Available`
//!    (never auto-installing/exiting) until explicit "Update now"
//! 4. UI-thread revalidation right before exit aborting exit if mutated
//! 5. Cooperative cancellation on dismiss and on shutdown
//! 6. Keyboard access to `UpdateBanner` (Shift+F6 / Ctrl+Shift+U) without stealing
//!    spreadsheet Tab navigation, plus Escape/dismiss restoring grid focus

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use i_slint_backend_testing::ElementHandle;
use jadawel_core::EditSession;
use jadawel_slint::update::{
    attach_editor_with_backend, parse_release_public_key, UpdateBackend, RELEASE_PUB_HEX,
};
use jadawel_slint::{bind_editor, EditAction, JadawelEditor, KitText, UpdatePhase};
use maktab_kit::update::{
    AuthenticodePolicy, Lang, ReleaseAsset, StagedUpdate, TransferCause, TransferError,
    UpdateConfig, UpdateError,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};

const PATIENCE: Duration = Duration::from_secs(30);

fn pump() {
    for _ in 0..3 {
        slint::quit_event_loop().expect("queue quit");
        slint::run_event_loop().expect("run event loop");
    }
}

fn pump_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        pump();
        if done() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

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

fn press_with_shift(window: &slint::Window, text: impl Into<SharedString>) {
    let shift: SharedString = Key::Shift.into();
    window.dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    press_key(window, text);
    window.dispatch_event(WindowEvent::KeyReleased { text: shift });
}

fn press_ctrl_shift(window: &slint::Window, text: impl Into<SharedString>) {
    let ctrl: SharedString = Key::Control.into();
    let shift: SharedString = Key::Shift.into();
    window.dispatch_event(WindowEvent::KeyPressed { text: ctrl.clone() });
    window.dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    press_key(window, text);
    window.dispatch_event(WindowEvent::KeyReleased { text: shift });
    window.dispatch_event(WindowEvent::KeyReleased { text: ctrl });
}

fn type_text(window: &slint::Window, text: &str) {
    for c in text.chars() {
        press_key(window, c.to_string());
    }
}

fn sample_staged(version: &str) -> StagedUpdate {
    StagedUpdate {
        version: version.to_owned(),
        target: "windows-x64".to_owned(),
        path: PathBuf::from(format!("JadawelSetup-{version}-windows-x64.exe")),
        asset: ReleaseAsset {
            size: 4096,
            sha256: "a".repeat(64),
            url: None,
            filename: None,
        },
    }
}

fn test_config() -> UpdateConfig {
    let key = parse_release_public_key(RELEASE_PUB_HEX).unwrap();
    let mut cfg = UpdateConfig::with_dirs(
        "Jadawel",
        "جداول",
        "0.1.7",
        "https://github.com/Hamza-Labs-Core/Jadawel/releases/latest/download/release.json",
        key,
        std::env::temp_dir().join("jadawel-test-install"),
        std::env::temp_dir().join("jadawel-test-staging"),
    );
    cfg.authenticode_policy = AuthenticodePolicy::RequireValid;
    cfg
}

enum CheckMode {
    Immediate(Result<Option<StagedUpdate>, TransferError>),
    WaitForCancel,
}

struct GateState {
    entered: bool,
    released: bool,
    outcome: Result<(), UpdateError>,
}

struct MockBackend {
    check_calls: AtomicUsize,
    handoff_calls: AtomicUsize,
    check_mode: Mutex<CheckMode>,
    check_started: AtomicBool,
    check_observed_cancel: AtomicBool,
    handoff_gate: (Mutex<GateState>, Condvar),
}

impl MockBackend {
    fn new(mode: CheckMode) -> Arc<Self> {
        Arc::new(Self {
            check_calls: AtomicUsize::new(0),
            handoff_calls: AtomicUsize::new(0),
            check_mode: Mutex::new(mode),
            check_started: AtomicBool::new(false),
            check_observed_cancel: AtomicBool::new(false),
            handoff_gate: (
                Mutex::new(GateState {
                    entered: false,
                    released: false,
                    outcome: Ok(()),
                }),
                Condvar::new(),
            ),
        })
    }

    fn set_check_mode(&self, mode: CheckMode) {
        self.check_started.store(false, Ordering::SeqCst);
        self.check_observed_cancel.store(false, Ordering::SeqCst);
        *self.check_mode.lock().unwrap() = mode;
    }

    fn reset_handoff_gate(&self, outcome: Result<(), UpdateError>) {
        let mut g = self.handoff_gate.0.lock().unwrap();
        g.entered = false;
        g.released = false;
        g.outcome = outcome;
    }

    fn wait_for_handoff_entered(&self) {
        let (lock, cvar) = &self.handoff_gate;
        let mut g = lock.lock().unwrap();
        let deadline = Instant::now() + PATIENCE;
        while !g.entered {
            let rem = deadline.saturating_duration_since(Instant::now());
            assert!(!rem.is_zero(), "timed out waiting for handoff to start");
            let (guard, _) = cvar.wait_timeout(g, rem).unwrap();
            g = guard;
        }
    }

    fn release_handoff(&self, outcome: Result<(), UpdateError>) {
        let (lock, cvar) = &self.handoff_gate;
        let mut g = lock.lock().unwrap();
        g.outcome = outcome;
        g.released = true;
        cvar.notify_all();
    }
}

impl UpdateBackend for MockBackend {
    fn check_and_stage(
        &self,
        _config: &UpdateConfig,
        _asked: &AtomicBool,
        cancelled: &AtomicBool,
    ) -> Result<Option<StagedUpdate>, TransferError> {
        self.check_calls.fetch_add(1, Ordering::SeqCst);
        self.check_started.store(true, Ordering::SeqCst);
        let wait_cancel = {
            let mode = self.check_mode.lock().unwrap();
            match &*mode {
                CheckMode::Immediate(res) => return res.clone(),
                CheckMode::WaitForCancel => true,
            }
        };
        if wait_cancel {
            let deadline = Instant::now() + PATIENCE;
            while !cancelled.load(Ordering::Acquire) {
                if Instant::now() >= deadline {
                    return Err(TransferError {
                        error: UpdateError::Network("test timeout".into()),
                        cause: TransferCause::Stalled,
                    });
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            self.check_observed_cancel.store(true, Ordering::SeqCst);
            return Err(TransferError {
                error: UpdateError::Cancelled,
                cause: TransferCause::Stalled,
            });
        }
        Ok(None)
    }

    fn handoff(
        &self,
        _config: &UpdateConfig,
        _staged: &StagedUpdate,
        _lang: Lang,
        _relaunch_args: &[&str],
    ) -> Result<(), UpdateError> {
        self.handoff_calls.fetch_add(1, Ordering::SeqCst);
        let (lock, cvar) = &self.handoff_gate;
        let mut g = lock.lock().unwrap();
        g.entered = true;
        cvar.notify_all();
        let deadline = Instant::now() + PATIENCE;
        while !g.released {
            let rem = deadline.saturating_duration_since(Instant::now());
            assert!(!rem.is_zero(), "timed out waiting for handoff release");
            let (guard, _) = cvar.wait_timeout(g, rem).unwrap();
            g = guard;
        }
        g.outcome.clone()
    }
}

fn new_editor_with_backend(
    backend: Arc<MockBackend>,
) -> (
    JadawelEditor,
    std::rc::Rc<jadawel_slint::update::UpdateHandle>,
    Arc<AtomicUsize>,
) {
    let ui = JadawelEditor::new().unwrap();
    ui.set_ui_rtl(false);
    bind_editor(&ui, EditSession::new_blank(false), None).unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.show().unwrap();
    ui.invoke_focus_grid();
    let exits = Arc::new(AtomicUsize::new(0));
    let exits_cb = exits.clone();
    let handle = attach_editor_with_backend(
        &ui,
        test_config(),
        false,
        backend,
        Arc::new(move || {
            exits_cb.fetch_add(1, Ordering::SeqCst);
        }),
    );
    pump();
    (ui, handle, exits)
}

fn run_palette_check_for_updates(ui: &JadawelEditor) {
    if jadawel_slint::ui_has_debug_info() {
        let t = ui.global::<KitText>();
        click_label(ui, &t.get_command_field_label());
        type_text(ui.window(), &t.get_check_for_updates());
        press_key(ui.window(), Key::Return);
    } else {
        ui.invoke_check_updates();
    }
}

fn delayed_handoff_freezes_edits_and_rejects_palette_checks() {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, _handle, exits) = new_editor_with_backend(backend.clone());

    // 1. Check for updates via palette -> stages 0.2.0 and displays Available banner.
    run_palette_check_for_updates(&ui);
    pump_until("Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });
    assert_eq!(backend.check_calls.load(Ordering::SeqCst), 1);
    assert!(!ui.get_update_installing());

    // 2. Trigger Update now -> enters delayed handoff and freezes ALL edits immediately.
    ui.invoke_install_update();
    backend.wait_for_handoff_entered();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Closing);
    assert!(ui.get_update_busy());
    assert!(ui.get_update_installing());

    // Attempt cell typing, F2 inline edit, formula bar focus, toolbar/a11y actions,
    // sheet mutation, navigation, and pointer pick: ALL must be rejected.
    press_key(ui.window(), "7");
    press_key(ui.window(), Key::F2);
    assert!(!ui.get_inline_edit());
    ui.invoke_focus_formula();
    assert!(!ui.get_formula_has_focus());
    assert!(!ui.invoke_action(EditAction::Bold, 0));
    assert!(!ui.invoke_action(EditAction::AddSheet, 0));
    assert!(!ui.invoke_action(EditAction::InsertRow, 0));
    assert!(!ui.invoke_navigate(0, 1, false));
    assert!(!ui.invoke_pick(120., 60., false));
    if jadawel_slint::ui_has_debug_info() {
        if let Some(bold_btn) = ElementHandle::find_by_accessible_label(&ui, "Bold (Ctrl+B)").next()
        {
            bold_btn.invoke_accessible_default_action();
        }
    }
    assert!(!ui.get_dirty());
    assert!(!ui.get_bold());
    assert_eq!(ui.get_sheets().row_count(), 1);
    assert_eq!(ui.get_address(), "A1");

    // 3. Palette "Check for updates" during handoff MUST be rejected without starting
    //    a second worker or overwriting Closing.
    run_palette_check_for_updates(&ui);
    pump();
    assert_eq!(backend.check_calls.load(Ordering::SeqCst), 1);
    assert_eq!(ui.get_update_phase(), UpdatePhase::Closing);
    assert!(ui.get_update_installing());

    // Dismiss during handoff is also ignored.
    ui.invoke_dismiss_update();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Closing);
    assert!(ui.get_update_installing());

    // 4. Release handoff with Ok(()) -> clean revalidation passes and exit hook fires.
    backend.release_handoff(Ok(()));
    pump_until("exit hook fired", || exits.load(Ordering::SeqCst) == 1);
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 1);
}

fn handoff_failure_unfreezes_editing_and_preserves_session() {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, _handle, exits) = new_editor_with_backend(backend.clone());

    ui.invoke_check_updates();
    pump_until("Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });

    ui.invoke_install_update();
    backend.wait_for_handoff_entered();
    assert!(ui.get_update_installing());
    assert!(!ui.invoke_action(EditAction::Bold, 0));

    // Fail handoff -> must unfreeze editing, surface RelaunchFailed, and NOT exit.
    backend.release_handoff(Err(UpdateError::LaunchFailed("spawn failed".into())));
    pump_until("RelaunchFailed banner", || {
        ui.get_update_phase() == UpdatePhase::RelaunchFailed
    });
    assert_eq!(exits.load(Ordering::SeqCst), 0);
    assert!(!ui.get_update_installing());
    assert!(!ui.get_update_busy());

    // Editing is cleanly restored.
    ui.set_draft("123".into());
    assert!(ui.invoke_action(EditAction::Commit, 0));
    assert_eq!(ui.get_display_value(), "123");
    assert!(ui.get_dirty());
}

fn dirty_save_palette_check_stays_available_until_explicit_update_now() {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, _handle, exits) = new_editor_with_backend(backend.clone());

    ui.invoke_check_updates();
    pump_until("Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });

    // Make workbook dirty.
    ui.set_draft("42".into());
    assert!(ui.invoke_action(EditAction::Commit, 0));
    ui.invoke_focus_grid();
    assert!(ui.get_dirty());

    // Attempting Update now while dirty blocks safely without launching handoff.
    ui.invoke_install_update();
    pump();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Blocked);
    assert!(!ui.get_update_installing());
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 0);
    assert_eq!(exits.load(Ordering::SeqCst), 0);

    // Save workbook to a temporary .xlsx file so dirty becomes false.
    let save_file = std::env::temp_dir().join(format!(
        "jadawel-update-save-test-{}.xlsx",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&save_file);
    ui.set_parameter(save_file.to_string_lossy().as_ref().into());
    assert!(ui.invoke_action(EditAction::Save, 0));
    assert!(!ui.get_dirty());
    let _ = std::fs::remove_file(&save_file);

    // Selecting "Check for updates" from palette MUST restore Available and NEVER
    // auto-install or exit!
    run_palette_check_for_updates(&ui);
    pump();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Available);
    assert!(!ui.get_update_installing());
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 0);
    assert_eq!(exits.load(Ordering::SeqCst), 0);

    // Only an explicit "Update now" launches the handoff.
    backend.reset_handoff_gate(Ok(()));
    backend.release_handoff(Ok(()));
    ui.invoke_install_update();
    pump_until("explicit Update now exits", || {
        exits.load(Ordering::SeqCst) == 1
    });
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 1);
}

fn post_handoff_revalidation_aborts_exit_if_workbook_mutated() {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, _handle, exits) = new_editor_with_backend(backend.clone());

    ui.invoke_check_updates();
    pump_until("Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });

    ui.invoke_install_update();
    backend.wait_for_handoff_entered();
    assert!(ui.get_update_installing());

    // Simulate an unexpected mutation bypassing UI guards right before handoff finishes.
    ui.set_dirty(true);
    backend.release_handoff(Ok(()));
    pump_until("revalidation aborts to Blocked", || {
        ui.get_update_phase() == UpdatePhase::Blocked
    });
    assert_eq!(exits.load(Ordering::SeqCst), 0);
    assert!(!ui.get_update_installing());
}

fn cooperative_cancellation_on_dismiss_and_shutdown() {
    let backend = MockBackend::new(CheckMode::WaitForCancel);
    let (ui, handle, _exits) = new_editor_with_backend(backend.clone());

    // 1. Start manual check -> wait until worker is active -> dismiss cancels cooperatively.
    ui.invoke_check_updates();
    wait_until("worker started", || {
        backend.check_started.load(Ordering::Acquire)
    });
    assert_eq!(ui.get_update_phase(), UpdatePhase::Checking);

    ui.invoke_dismiss_update();
    wait_until("worker observed cancel on dismiss", || {
        backend.check_observed_cancel.load(Ordering::Acquire)
    });
    pump();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Idle);
    assert!(!ui.get_update_busy());

    // 2. Subsequent check after dismiss is NOT stuck cancelled and completes cleanly.
    backend.set_check_mode(CheckMode::Immediate(Ok(None)));
    ui.invoke_check_updates();
    pump_until("Latest banner after fresh check", || {
        ui.get_update_phase() == UpdatePhase::Latest
    });

    // 3. Shutdown cancels an in-flight worker cooperatively.
    backend.set_check_mode(CheckMode::WaitForCancel);
    ui.invoke_check_updates();
    wait_until("second blocking worker started", || {
        backend.check_started.load(Ordering::Acquire)
    });
    handle.shutdown();
    wait_until("worker observed cancel on shutdown", || {
        backend.check_observed_cancel.load(Ordering::Acquire)
    });
}

fn update_banner_keyboard_access_preserves_tab_and_restores_grid_focus() {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, _handle, _exits) = new_editor_with_backend(backend);

    ui.invoke_check_updates();
    pump_until("Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });

    // Grid keeps Tab for spreadsheet cell navigation even while banner is visible.
    ui.invoke_focus_grid();
    assert!(ui.get_grid_has_focus());
    assert_eq!(ui.get_address(), "A1");
    press_key(ui.window(), Key::Tab);
    assert_eq!(ui.get_address(), "B1");
    assert!(ui.get_grid_has_focus());

    // Shift+F6 moves focus into the banner without mutating the grid; Escape restores grid focus.
    press_with_shift(ui.window(), Key::F6);
    pump();
    assert!(!ui.get_grid_has_focus());
    assert!(!ui.get_update_banner_entry_has_focus());
    press_key(ui.window(), Key::Escape);
    pump();
    assert!(ui.get_grid_has_focus());
    assert_eq!(ui.get_update_phase(), UpdatePhase::Available);

    // Ctrl+Shift+U also focuses the banner; Tab to Dismiss + Return dismisses and restores grid focus.
    press_ctrl_shift(ui.window(), "u");
    pump();
    assert!(!ui.get_grid_has_focus());
    press_key(ui.window(), Key::Tab);
    press_key(ui.window(), Key::Return);
    pump();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Idle);
    assert!(ui.get_grid_has_focus());
}

#[test]
fn production_update_controller_hardening_guarantees() {
    i_slint_backend_testing::init_integration_test_with_system_time();

    delayed_handoff_freezes_edits_and_rejects_palette_checks();
    handoff_failure_unfreezes_editing_and_preserves_session();
    dirty_save_palette_check_stays_available_until_explicit_update_now();
    post_handoff_revalidation_aborts_exit_if_workbook_mutated();
    cooperative_cancellation_on_dismiss_and_shutdown();
    update_banner_keyboard_access_preserves_tab_and_restores_grid_focus();
}
