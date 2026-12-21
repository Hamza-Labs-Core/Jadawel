// SPDX-License-Identifier: MPL-2.0
//! End-to-end integration tests driving the REAL production update controller
//! through the SINGLE production editor and viewer binding paths
//! (`bind_editor_with_update_backend` and
//! `JadawelController::bind_window_with_update_backend`) on a real Slint event
//! loop with an injectable `UpdateBackend`.
//!
//! Exercises:
//! 1. Delayed handoff freezing ALL workbook/cell/formula-bar/IME/clipboard/
//!    dialog/toolbar/palette/a11y mutations, rejecting palette "Check for updates",
//!    and blocking real `WindowEvent::CloseRequested` in both Editor & Viewer
//! 2. Handoff failure cleanly unfreezing editing, preserving user session, and
//!    restoring normal `WindowEvent::CloseRequested` behavior
//! 3. Safe default Documents save path, rejecting save/export inside the managed
//!    installation directory (bilingual error), and blocking update handoff when
//!    the open workbook resides inside the installation directory
//! 4. Dirty/dialog/IME workbook -> save -> palette "Check for updates" restoring
//!    `Available` (never auto-installing/exiting) until explicit "Update now"
//! 5. UI-thread revalidation right before exit aborting exit if mutated
//! 6. Cooperative cancellation on dismiss, racing completion queued right before
//!    dismissal staying dismissed, live `Checking -> Downloading` progress +
//!    user-reachable cancel button / Escape, and real `WindowEvent::CloseRequested`
//!    shutting down an in-flight check through the single production close handler
//! 7. Direct keyboard access to `UpdateBanner` (`Shift+F6` and `Ctrl+Shift+U`)
//!    tested in BOTH `JadawelEditor` and `JadawelWindow` by pumping the event
//!    loop BEFORE releasing held modifiers, without stealing spreadsheet `Tab`
//! 8. Viewer (`JadawelWindow`) About-dialog bilingual "Check for updates" action
//!    and viewer keyboard navigation through the single production lifecycle

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use i_slint_backend_testing::ElementHandle;
use jadawel_core::EditSession;
use jadawel_slint::update::{
    install_dir_blocked_error, is_path_inside_dir, parse_release_public_key, UpdateBackend,
    RELEASE_PUB_HEX,
};
use jadawel_slint::{
    bind_editor_with_update_backend, demo_workbook, EditAction, JadawelController, JadawelEditor,
    JadawelWindow, KitText, MemoryClipboard, UpdatePhase,
};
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

fn press_ctrl(window: &slint::Window, text: impl Into<SharedString>) {
    let ctrl: SharedString = Key::Control.into();
    window.dispatch_event(WindowEvent::KeyPressed { text: ctrl.clone() });
    press_key(window, text);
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

fn test_config_with_install_dir(install_dir: PathBuf) -> UpdateConfig {
    let key = parse_release_public_key(RELEASE_PUB_HEX).unwrap();
    let mut cfg = UpdateConfig::with_dirs(
        "Jadawel",
        "جداول",
        "0.1.7",
        "https://github.com/Hamza-Labs-Core/Jadawel/releases/latest/download/release.json",
        key,
        install_dir,
        std::env::temp_dir().join(format!("jadawel-test-staging-{}", std::process::id())),
    );
    cfg.authenticode_policy = AuthenticodePolicy::RequireValid;
    cfg
}

fn default_test_config() -> UpdateConfig {
    test_config_with_install_dir(
        std::env::temp_dir().join(format!("jadawel-test-install-{}", std::process::id())),
    )
}

enum CheckMode {
    Immediate(Result<Option<StagedUpdate>, TransferError>),
    WaitForCancel,
    DownloadingThenWaitForCancel,
}

struct GateState {
    entered: bool,
    released: bool,
    outcome: Result<(), UpdateError>,
}

struct MockBackend {
    check_calls: AtomicUsize,
    handoff_calls: AtomicUsize,
    replaces_in_place: bool,
    check_mode: Mutex<CheckMode>,
    check_started: AtomicBool,
    check_finished: AtomicBool,
    check_observed_cancel: AtomicBool,
    handoff_gate: (Mutex<GateState>, Condvar),
}

impl MockBackend {
    fn new(mode: CheckMode) -> Arc<Self> {
        Self::with_replaces_in_place(mode, false)
    }

    fn with_replaces_in_place(mode: CheckMode, replaces_in_place: bool) -> Arc<Self> {
        Arc::new(Self {
            check_calls: AtomicUsize::new(0),
            handoff_calls: AtomicUsize::new(0),
            replaces_in_place,
            check_mode: Mutex::new(mode),
            check_started: AtomicBool::new(false),
            check_finished: AtomicBool::new(false),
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
        self.check_finished.store(false, Ordering::SeqCst);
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
        on_downloading: &(dyn Fn() + Send + Sync),
    ) -> Result<Option<StagedUpdate>, TransferError> {
        self.check_calls.fetch_add(1, Ordering::SeqCst);
        self.check_started.store(true, Ordering::SeqCst);
        let (immediate, notify_downloading) = {
            let mode = self.check_mode.lock().unwrap();
            match &*mode {
                CheckMode::Immediate(res) => (Some(res.clone()), false),
                CheckMode::WaitForCancel => (None, false),
                CheckMode::DownloadingThenWaitForCancel => (None, true),
            }
        };
        if let Some(res) = immediate {
            if matches!(res, Ok(Some(_))) {
                on_downloading();
            }
            self.check_finished.store(true, Ordering::SeqCst);
            return res;
        }
        if notify_downloading {
            on_downloading();
        }
        let deadline = Instant::now() + PATIENCE;
        while !cancelled.load(Ordering::Acquire) {
            if Instant::now() >= deadline {
                self.check_finished.store(true, Ordering::SeqCst);
                return Err(TransferError {
                    error: UpdateError::Network("test timeout".into()),
                    cause: TransferCause::Stalled,
                });
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.check_observed_cancel.store(true, Ordering::SeqCst);
        self.check_finished.store(true, Ordering::SeqCst);
        Err(TransferError {
            error: UpdateError::Cancelled,
            cause: TransferCause::Stalled,
        })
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

    fn handoff_replaces_in_place(&self) -> bool {
        self.replaces_in_place
    }
}

fn new_editor_with_backend_and_config(
    backend: Arc<MockBackend>,
    config: UpdateConfig,
    source: Option<PathBuf>,
) -> (JadawelEditor, Arc<AtomicUsize>) {
    let ui = JadawelEditor::new().unwrap();
    ui.set_ui_rtl(false);
    let exits = Arc::new(AtomicUsize::new(0));
    let exits_cb = exits.clone();
    // Single production binding path: NO second updater attached.
    let _handle = bind_editor_with_update_backend(
        &ui,
        EditSession::new_blank(false),
        source,
        config,
        false,
        backend,
        Arc::new(move |win: &JadawelEditor| {
            exits_cb.fetch_add(1, Ordering::SeqCst);
            let _ = win.hide();
        }),
    )
    .unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.show().unwrap();
    ui.invoke_focus_grid();
    pump();
    (ui, exits)
}

fn new_editor_with_backend(backend: Arc<MockBackend>) -> (JadawelEditor, Arc<AtomicUsize>) {
    new_editor_with_backend_and_config(backend, default_test_config(), None)
}

fn new_viewer_with_backend(
    backend: Arc<MockBackend>,
    config: UpdateConfig,
) -> (JadawelController, JadawelWindow, Arc<AtomicUsize>) {
    let ctrl = JadawelController::with_clipboard(demo_workbook(), Arc::new(MemoryClipboard::new()));
    let ui = JadawelWindow::new().unwrap();
    ui.window().set_size(LogicalSize::new(1100., 700.));
    let exits = Arc::new(AtomicUsize::new(0));
    let exits_cb = exits.clone();
    // Single production binding path: NO second updater attached.
    let _handle = ctrl.bind_window_with_update_backend(
        &ui,
        config,
        false,
        backend,
        Arc::new(move |win: &JadawelWindow| {
            exits_cb.fetch_add(1, Ordering::SeqCst);
            let _ = win.hide();
        }),
    );
    ui.set_ui_rtl(false);
    ui.show().unwrap();
    ui.invoke_focus_grid();
    pump();
    (ctrl, ui, exits)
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

fn delayed_handoff_freezes_edits_ime_clipboard_dialogs_and_window_close() {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, exits) = new_editor_with_backend(backend.clone());

    // 1. Check for updates via palette -> stages 0.2.0 and displays Available banner.
    run_palette_check_for_updates(&ui);
    pump_until("Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });
    assert_eq!(backend.check_calls.load(Ordering::SeqCst), 1);
    assert!(!ui.get_update_installing());

    // 2. Open dialog (Save / Rename) BEFORE install blocks handoff safely.
    ui.invoke_open_dialog("rename".into(), "Sheet1".into());
    assert_eq!(ui.get_dialog(), "rename");
    assert!(ui.get_editing_active());
    ui.invoke_install_update();
    pump();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Blocked);
    assert!(!ui.get_update_installing());
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 0);
    press_key(ui.window(), Key::Escape);
    assert!(ui.get_dialog().is_empty());

    // 3. Trigger Update now -> enters delayed handoff and freezes ALL edits immediately.
    ui.invoke_install_update();
    backend.wait_for_handoff_entered();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Closing);
    assert!(ui.get_update_busy());
    assert!(ui.get_update_installing());
    assert!(ui.window().is_visible());

    // Real WindowEvent::CloseRequested MUST be blocked while installing (KeepWindowShown).
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    pump();
    assert!(
        ui.window().is_visible(),
        "editor window must stay shown when CloseRequested arrives during install handoff"
    );
    assert!(ui.get_dialog().is_empty());
    assert!(ui.get_update_installing());

    // Attempt cell typing, IME multi-char commit, clipboard shortcuts (Ctrl+V/Ctrl+X/Ctrl+S),
    // F2 inline edit, formula bar focus, opening dialogs, toolbar/a11y actions,
    // sheet mutation, navigation, and pointer pick: ALL must be rejected.
    press_key(ui.window(), "7");
    press_key(ui.window(), "مرحبا");
    press_ctrl(ui.window(), "v");
    press_ctrl(ui.window(), "x");
    press_ctrl(ui.window(), "s");
    press_key(ui.window(), Key::F2);
    assert!(!ui.get_inline_edit());
    assert!(ui.get_dialog().is_empty());
    ui.invoke_open_dialog("save".into(), ui.get_save_path());
    assert!(ui.get_dialog().is_empty());
    ui.invoke_focus_formula();
    assert!(!ui.get_formula_has_focus());
    assert!(!ui.invoke_action(EditAction::Bold, 0));
    assert!(!ui.invoke_action(EditAction::AddSheet, 0));
    assert!(!ui.invoke_action(EditAction::InsertRow, 0));
    assert!(!ui.invoke_navigate(0, 1, false));
    assert!(!ui.invoke_pick(120., 60., false));
    if jadawel_slint::ui_has_debug_info() {
        for label in ["Bold (Ctrl+B)", "Italic (Ctrl+I)", "Insert row"] {
            if let Some(btn) = ElementHandle::find_by_accessible_label(&ui, label).next() {
                btn.invoke_accessible_default_action();
            }
        }
    }
    assert!(!ui.get_dirty());
    assert!(!ui.get_bold());
    assert!(!ui.get_italic());
    assert_eq!(ui.get_sheets().row_count(), 1);
    assert_eq!(ui.get_address(), "A1");

    // 4. Palette "Check for updates" during handoff MUST be rejected without starting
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

    // 5. Release handoff with Ok(()) -> clean revalidation passes, exit hook fires and hides window.
    backend.release_handoff(Ok(()));
    pump_until("exit hook fired", || exits.load(Ordering::SeqCst) == 1);
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 1);
    assert!(
        !ui.window().is_visible(),
        "editor window should close/hide cleanly after successful handoff"
    );
}

fn handoff_failure_unfreezes_editing_and_restores_window_close() {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, exits) = new_editor_with_backend(backend.clone());

    ui.invoke_check_updates();
    pump_until("Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });

    ui.invoke_install_update();
    backend.wait_for_handoff_entered();
    assert!(ui.get_update_installing());
    assert!(!ui.invoke_action(EditAction::Bold, 0));

    // CloseRequested stays blocked while handoff is running.
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    pump();
    assert!(ui.window().is_visible());

    // Fail handoff -> must unfreeze editing, surface RelaunchFailed, and NOT exit.
    backend.release_handoff(Err(UpdateError::LaunchFailed("spawn failed".into())));
    pump_until("RelaunchFailed banner", || {
        ui.get_update_phase() == UpdatePhase::RelaunchFailed
    });
    assert_eq!(exits.load(Ordering::SeqCst), 0);
    assert!(!ui.get_update_installing());
    assert!(!ui.get_update_busy());
    assert!(ui.window().is_visible());

    // Editing is cleanly restored.
    ui.set_draft("123".into());
    assert!(ui.invoke_action(EditAction::Commit, 0));
    assert_eq!(ui.get_display_value(), "123");
    assert!(ui.get_dirty());

    // Now CloseRequested follows normal dirty behavior (shows discard dialog, then hides).
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    pump();
    assert_eq!(ui.get_dialog(), "discard");
    assert!(ui.window().is_visible());
    ui.invoke_discard();
    pump();
    assert!(!ui.window().is_visible());
}

fn viewer_close_freeze_manual_check_and_keyboard_navigation() {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (_ctrl, ui, exits) = new_viewer_with_backend(backend.clone(), default_test_config());

    // Viewer keyboard navigation works normally in the single production lifecycle.
    assert_eq!(ui.get_active_cell_ref(), "A1");
    press_key(ui.window(), Key::DownArrow);
    pump();
    assert_ne!(ui.get_active_cell_ref(), "A1");

    // Viewer About dialog provides an accessible bilingual "Check for updates" button.
    for (rtl, label, next_mode, expected_phase) in [
        (
            false,
            "Check for updates",
            CheckMode::Immediate(Ok(None)),
            UpdatePhase::Latest,
        ),
        (
            true,
            "التحقق من التحديثات",
            CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))),
            UpdatePhase::Available,
        ),
    ] {
        backend.set_check_mode(next_mode);
        ui.set_ui_rtl(rtl);
        ui.invoke_open_about();
        pump();
        assert!(ui.get_show_about());
        let before = backend.check_calls.load(Ordering::SeqCst);
        if jadawel_slint::ui_has_debug_info() {
            click_label(&ui, label);
        } else {
            // Keyboard path: Tab from Close -> Check for updates, then Return.
            press_key(ui.window(), Key::Tab);
            press_key(ui.window(), Key::Return);
        }
        pump_until("viewer banner after About check", || {
            ui.get_update_phase() == expected_phase
        });
        assert!(!ui.get_show_about());
        assert_eq!(backend.check_calls.load(Ordering::SeqCst), before + 1);
        ui.invoke_dismiss_update();
        pump();
    }

    // Re-open About and trigger via keyboard (Tab -> Return) to restore Available.
    ui.set_ui_rtl(false);
    ui.invoke_open_about();
    pump();
    press_key(ui.window(), Key::Tab);
    press_key(ui.window(), Key::Return);
    pump_until("viewer restored Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });

    // Delayed failed handoff in viewer: CloseRequested MUST stay blocked while installing.
    ui.invoke_install_update();
    backend.wait_for_handoff_entered();
    assert!(ui.get_update_installing());
    assert!(ui.window().is_visible());
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    pump();
    assert!(
        ui.window().is_visible(),
        "viewer window must stay shown when CloseRequested arrives during install handoff"
    );

    // Fail handoff -> unfreezes viewer; then retry and succeed.
    backend.release_handoff(Err(UpdateError::LaunchFailed("failed".into())));
    pump_until("viewer RelaunchFailed", || {
        ui.get_update_phase() == UpdatePhase::RelaunchFailed
    });
    assert!(!ui.get_update_installing());
    assert_eq!(exits.load(Ordering::SeqCst), 0);

    // Delayed successful handoff in viewer -> CloseRequested blocked, then exit hook hides.
    backend.reset_handoff_gate(Ok(()));
    ui.invoke_install_update();
    backend.wait_for_handoff_entered();
    assert!(ui.get_update_installing());
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    pump();
    assert!(ui.window().is_visible());

    backend.release_handoff(Ok(()));
    pump_until("viewer exit hook fired", || {
        exits.load(Ordering::SeqCst) == 1
    });
    assert!(!ui.window().is_visible());

    // Separate viewer: after failed handoff unfreezes, CloseRequested closes normally.
    let backend2 = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (_ctrl2, ui2, _exits2) = new_viewer_with_backend(backend2.clone(), default_test_config());
    ui2.invoke_check_updates();
    pump_until("second viewer Available", || {
        ui2.get_update_phase() == UpdatePhase::Available
    });
    ui2.invoke_install_update();
    backend2.wait_for_handoff_entered();
    backend2.release_handoff(Err(UpdateError::Network("io".into())));
    pump_until("second viewer Failed", || {
        ui2.get_update_phase() == UpdatePhase::Failed
    });
    assert!(!ui2.get_update_installing());
    ui2.window().dispatch_event(WindowEvent::CloseRequested);
    pump();
    assert!(
        !ui2.window().is_visible(),
        "viewer should close normally on CloseRequested after failed handoff unfreezes"
    );
}

fn default_save_path_and_install_dir_save_and_handoff_guards() {
    let base = std::env::temp_dir().join(format!("jadawel-install-guard-{}", std::process::id()));
    let install_dir = base.join("InstallApp");
    let safe_dir = base.join("UserDocs");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&install_dir).unwrap();
    std::fs::create_dir_all(&safe_dir).unwrap();

    // 1. Blank workbook defaults to an absolute safe path outside install_dir.
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, _exits) = new_editor_with_backend_and_config(
        backend.clone(),
        test_config_with_install_dir(install_dir.clone()),
        None,
    );
    let default_save = PathBuf::from(ui.get_save_path().as_str());
    let default_export = PathBuf::from(ui.get_export_path().as_str());
    assert!(
        default_save.is_absolute(),
        "blank workbook default save_path must be absolute, got {default_save:?}"
    );
    assert!(
        default_export.is_absolute(),
        "blank workbook default export_path must be absolute, got {default_export:?}"
    );
    assert!(!is_path_inside_dir(&default_save, &install_dir));
    assert!(!is_path_inside_dir(&default_export, &install_dir));

    // 2. Saving or exporting inside install_dir is rejected with bilingual errors
    //    and leaves the session dirty without creating any file.
    ui.set_draft("important".into());
    assert!(ui.invoke_action(EditAction::Commit, 0));
    assert!(ui.get_dirty());

    let bad_save = install_dir.join("user-book.xlsx");
    let bad_nested = install_dir.join("sub").join("export.csv");
    let bad_traversal = safe_dir.join("..").join("InstallApp").join("tricky.xlsx");
    for (rtl, expected_substr) in [
        (false, "installation folder"),
        (true, "داخل مجلد تثبيت التطبيق"),
    ] {
        ui.set_ui_rtl(rtl);
        for (target, action) in [
            (&bad_save, EditAction::Save),
            (&bad_nested, EditAction::Export),
            (&bad_traversal, EditAction::Save),
        ] {
            ui.set_parameter(target.to_string_lossy().as_ref().into());
            assert!(
                !ui.invoke_action(action, 0),
                "must refuse {action:?} to {target:?} inside install_dir"
            );
            assert!(
                ui.get_message().as_str().contains(expected_substr),
                "expected bilingual install-dir error ({expected_substr:?}), got {:?}",
                ui.get_message()
            );
            assert!(!Path::new(target).exists());
            assert!(ui.get_dirty());
        }
    }

    // 3. Opening an existing workbook inside install_dir:
    //    - suggested save path redirects OUTSIDE install_dir
    //    - update handoff is BLOCKED with bilingual warning while the file exists inside install_dir
    //    - saving a copy elsewhere STILL blocks while the original file remains inside install_dir
    //    - handoff succeeds once that original file is removed/moved out!
    let dangerous_source = install_dir.join("legacy-in-install.xlsx");
    std::fs::write(&dangerous_source, b"legacy workbook").unwrap();
    let backend2 = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui2, exits2) = new_editor_with_backend_and_config(
        backend2.clone(),
        test_config_with_install_dir(install_dir.clone()),
        Some(dangerous_source.clone()),
    );
    assert!(!is_path_inside_dir(
        Path::new(ui2.get_save_path().as_str()),
        &install_dir
    ));

    ui2.invoke_check_updates();
    pump_until("Available banner for install-dir workbook", || {
        ui2.get_update_phase() == UpdatePhase::Available
    });
    assert!(!ui2.get_dirty());
    assert!(!ui2.get_editing_active());

    // Clean workbook inside install_dir MUST block handoff in English and Arabic!
    ui2.invoke_install_update();
    pump();
    assert_eq!(ui2.get_update_phase(), UpdatePhase::Blocked);
    assert!(!ui2.get_update_installing());
    assert!(ui2
        .get_update_message()
        .as_str()
        .contains("inside the installation folder"));
    assert_eq!(backend2.handoff_calls.load(Ordering::SeqCst), 0);
    assert_eq!(exits2.load(Ordering::SeqCst), 0);

    ui2.set_ui_rtl(true);
    pump();
    assert!(ui2
        .get_update_message()
        .as_str()
        .contains("داخل مجلد التثبيت"));
    ui2.set_ui_rtl(false);

    // Saving a copy outside install_dir moves workbook_path to safe_dir, but handoff MUST STILL
    // block while the original workbook file remains on disk inside install_dir!
    let safe_copy = safe_dir.join("safe-copy.xlsx");
    ui2.set_parameter(safe_copy.to_string_lossy().as_ref().into());
    assert!(ui2.invoke_action(EditAction::Save, 0));
    assert!(!is_path_inside_dir(
        Path::new(ui2.get_workbook_path().as_str()),
        &install_dir
    ));
    assert!(dangerous_source.exists());

    ui2.invoke_install_update();
    pump();
    assert_eq!(
        ui2.get_update_phase(),
        UpdatePhase::Blocked,
        "saving a copy elsewhere must STILL block while original file remains inside install_dir"
    );
    assert!(!ui2.get_update_installing());
    assert_eq!(backend2.handoff_calls.load(Ordering::SeqCst), 0);
    assert_eq!(exits2.load(Ordering::SeqCst), 0);

    // Once the original file is removed/moved out of install_dir, replacement-boundary abort
    // maps cleanly back to Blocked + unfrozen, and a subsequent clean handoff exits!
    std::fs::remove_file(&dangerous_source).unwrap();

    backend2.reset_handoff_gate(Err(install_dir_blocked_error("workbook appeared")));
    ui2.invoke_install_update();
    backend2.wait_for_handoff_entered();
    assert!(ui2.get_update_installing());
    backend2.release_handoff(Err(install_dir_blocked_error("workbook appeared")));
    pump_until("replacement-boundary abort maps back to Blocked", || {
        ui2.get_update_phase() == UpdatePhase::Blocked
    });
    assert!(!ui2.get_update_installing());
    assert!(ui2
        .get_update_message()
        .as_str()
        .contains("inside the installation folder"));
    assert_eq!(exits2.load(Ordering::SeqCst), 0);
    assert_eq!(backend2.handoff_calls.load(Ordering::SeqCst), 1);

    backend2.reset_handoff_gate(Ok(()));
    backend2.release_handoff(Ok(()));
    ui2.invoke_install_update();
    pump_until("unblocked handoff exits cleanly", || {
        exits2.load(Ordering::SeqCst) == 1
    });
    assert_eq!(backend2.handoff_calls.load(Ordering::SeqCst), 2);

    let _ = std::fs::remove_dir_all(&base);
}

fn dirty_save_palette_check_stays_available_until_explicit_update_now() {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, exits) = new_editor_with_backend(backend.clone());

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
    let (ui, exits) = new_editor_with_backend(backend.clone());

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

fn cooperative_cancellation_queued_completion_race_and_close_shutdown() {
    // 1. Live Downloading phase + user-reachable Cancel button / Escape cancels active check.
    let backend = MockBackend::new(CheckMode::DownloadingThenWaitForCancel);
    let (ui, _exits) = new_editor_with_backend(backend.clone());

    ui.invoke_check_updates();
    pump_until("Downloading phase reached", || {
        ui.get_update_phase() == UpdatePhase::Downloading
    });
    assert!(ui.get_update_busy());

    if jadawel_slint::ui_has_debug_info() {
        click_label(&ui, "Cancel update check");
    } else {
        ui.invoke_focus_update_banner();
        press_key(ui.window(), Key::Escape);
    }
    wait_until("worker observed cancel via cancel button", || {
        backend.check_observed_cancel.load(Ordering::Acquire)
    });
    pump();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Idle);
    assert!(!ui.get_update_busy());

    // 2. Regression test: successful completion queued right BEFORE dismissal MUST stay dismissed!
    backend.set_check_mode(CheckMode::Immediate(Ok(Some(sample_staged("0.3.0")))));
    ui.invoke_check_updates();
    wait_until("worker completed and queued result", || {
        backend.check_finished.load(Ordering::Acquire)
    });
    // Give the worker thread a moment to enqueue `upgrade_in_event_loop` without pumping!
    std::thread::sleep(Duration::from_millis(25));
    // Dismiss BEFORE pumping the already-queued completion.
    ui.invoke_dismiss_update();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Idle);
    // Now pump the event loop so the queued completion runs and MUST be rejected.
    pump();
    assert_eq!(
        ui.get_update_phase(),
        UpdatePhase::Idle,
        "a completion queued right before dismissal must NOT restore the dismissed banner"
    );
    assert!(!ui.get_update_busy());

    // 3. Subsequent fresh check after dismiss works cleanly.
    backend.set_check_mode(CheckMode::Immediate(Ok(None)));
    ui.invoke_check_updates();
    pump_until("Latest banner after fresh check", || {
        ui.get_update_phase() == UpdatePhase::Latest
    });

    // 4. Real WindowEvent::CloseRequested cancels an in-flight worker through the
    //    SINGLE production close handler!
    backend.set_check_mode(CheckMode::WaitForCancel);
    ui.invoke_check_updates();
    wait_until("blocking worker started", || {
        backend.check_started.load(Ordering::Acquire)
    });
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    wait_until("worker observed cancel on real CloseRequested", || {
        backend.check_observed_cancel.load(Ordering::Acquire)
    });
    pump();
    assert!(!ui.window().is_visible());
}

fn update_banner_keyboard_shortcuts_survive_held_modifiers_in_editor_and_viewer() {
    // --- Editor: Shift+F6 and Ctrl+Shift+U pumped BEFORE releasing held modifiers ---
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, _exits) = new_editor_with_backend(backend);

    ui.invoke_check_updates();
    pump_until("Editor Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });

    // Grid keeps Tab for spreadsheet cell navigation even while banner is visible.
    ui.invoke_focus_grid();
    assert!(ui.get_grid_has_focus());
    assert_eq!(ui.get_address(), "A1");
    press_key(ui.window(), Key::Tab);
    assert_eq!(ui.get_address(), "B1");
    assert!(ui.get_grid_has_focus());

    // Shift+F6 with Shift STILL HELD across event-loop pump!
    let shift: SharedString = Key::Shift.into();
    let f6: SharedString = Key::F6.into();
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: f6.clone() });
    pump();
    assert!(
        ui.get_update_banner_has_focus(),
        "Editor Shift+F6 must focus banner even while Shift is still held"
    );
    assert!(!ui.get_grid_has_focus());
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: f6 });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: shift.clone(),
    });
    pump();
    assert!(ui.get_update_banner_has_focus());

    // Escape restores grid focus without dismissing Available.
    press_key(ui.window(), Key::Escape);
    pump();
    assert!(ui.get_grid_has_focus());
    assert_eq!(ui.get_update_phase(), UpdatePhase::Available);

    // Ctrl+Shift+U with Ctrl AND Shift STILL HELD across event-loop pump!
    let ctrl: SharedString = Key::Control.into();
    let u_key: SharedString = "u".into();
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: ctrl.clone() });
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: u_key.clone(),
    });
    pump();
    assert!(
        ui.get_update_banner_has_focus(),
        "Editor Ctrl+Shift+U must focus banner even while Ctrl+Shift are still held"
    );
    assert!(!ui.get_grid_has_focus());
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: u_key.clone(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: shift.clone(),
    });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: ctrl.clone() });
    pump();
    // Tab walks into UpdateBanner's Update now -> Dismiss, Return dismisses and restores grid.
    press_key(ui.window(), Key::Tab);
    press_key(ui.window(), Key::Tab);
    press_key(ui.window(), Key::Return);
    pump();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Idle);
    assert!(ui.get_grid_has_focus());

    // --- Viewer: Shift+F6 and Ctrl+Shift+U pumped BEFORE releasing held modifiers ---
    let v_backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (_ctrl, viewer, _v_exits) = new_viewer_with_backend(v_backend, default_test_config());

    viewer.invoke_check_updates();
    pump_until("Viewer Available banner", || {
        viewer.get_update_phase() == UpdatePhase::Available
    });
    viewer.invoke_focus_grid();
    pump();
    assert!(viewer.get_grid_has_focus());

    // Shift+F6 with Shift STILL HELD across event-loop pump!
    let f6: SharedString = Key::F6.into();
    viewer.window().dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    viewer
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: f6.clone() });
    pump();
    assert!(
        viewer.get_update_banner_has_focus(),
        "Viewer Shift+F6 must focus banner even while Shift is still held"
    );
    assert!(!viewer.get_grid_has_focus());
    viewer
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: f6 });
    viewer.window().dispatch_event(WindowEvent::KeyReleased {
        text: shift.clone(),
    });
    press_key(viewer.window(), Key::Escape);
    pump();
    assert!(viewer.get_grid_has_focus());
    assert_eq!(viewer.get_update_phase(), UpdatePhase::Available);

    // Ctrl+Shift+U with Ctrl AND Shift STILL HELD across event-loop pump!
    viewer
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: ctrl.clone() });
    viewer.window().dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    viewer.window().dispatch_event(WindowEvent::KeyPressed {
        text: u_key.clone(),
    });
    pump();
    assert!(
        viewer.get_update_banner_has_focus(),
        "Viewer Ctrl+Shift+U must focus banner even while Ctrl+Shift are still held"
    );
    assert!(!viewer.get_grid_has_focus());
    viewer
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: u_key });
    viewer
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: shift });
    viewer
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: ctrl });
    // Tab to Update now -> Tab to Dismiss -> Return dismisses and restores grid focus.
    press_key(viewer.window(), Key::Tab);
    press_key(viewer.window(), Key::Tab);
    press_key(viewer.window(), Key::Return);
    pump();
    assert_eq!(viewer.get_update_phase(), UpdatePhase::Idle);
    assert!(viewer.get_grid_has_focus());
}

fn unix_in_place_replacement_supersedes_process_and_hides_dead_retry() {
    // 1. Unix post-replacement LaunchFailed -> dismiss-only Latest notice in EN & AR,
    //    superseded process rejects further checks and installs.
    let backend = MockBackend::with_replaces_in_place(
        CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))),
        true,
    );
    let (ui, exits) = new_editor_with_backend(backend.clone());

    ui.invoke_check_updates();
    pump_until("Unix Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });

    ui.invoke_install_update();
    backend.wait_for_handoff_entered();
    backend.release_handoff(Err(UpdateError::LaunchFailed("exec failed".into())));
    pump_until("Unix post-replacement dismiss-only notice", || {
        ui.get_update_phase() == UpdatePhase::Latest
    });
    assert_eq!(exits.load(Ordering::SeqCst), 0);
    assert!(!ui.get_update_installing());
    assert!(!ui.get_update_busy());
    assert!(ui
        .get_update_message()
        .as_str()
        .contains("Close and reopen Jadawel"));

    // Language switch keeps the localized close-and-reopen notice in Arabic.
    ui.set_ui_rtl(true);
    ui.invoke_ui_rtl_changed(true);
    pump();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Latest);
    assert!(ui
        .get_update_message()
        .as_str()
        .contains("أغلق جداول وأعد فتحه"));

    // Superseded process refuses further checks and installs.
    ui.invoke_check_updates();
    ui.invoke_install_update();
    pump();
    assert_eq!(backend.check_calls.load(Ordering::SeqCst), 1);
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 1);
    assert_eq!(ui.get_update_phase(), UpdatePhase::Latest);

    // Dismiss hides the notice cleanly while keeping checks disabled.
    ui.invoke_dismiss_update();
    pump();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Idle);
    ui.invoke_check_updates();
    pump();
    assert_eq!(backend.check_calls.load(Ordering::SeqCst), 1);

    // 2. Unix successful in-place replacement when workbook becomes dirty before exit:
    //    keeps window open without restoring Blocked or allowing retries/checks.
    let backend2 = MockBackend::with_replaces_in_place(
        CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))),
        true,
    );
    let (ui2, exits2) = new_editor_with_backend(backend2.clone());
    ui2.invoke_check_updates();
    pump_until("Unix dirty-post-replace Available", || {
        ui2.get_update_phase() == UpdatePhase::Available
    });
    ui2.invoke_install_update();
    backend2.wait_for_handoff_entered();
    ui2.set_dirty(true);
    backend2.release_handoff(Ok(()));
    pump_until("Unix dirty-post-replace unfrozen to Idle", || {
        !ui2.get_update_installing() && ui2.get_update_phase() == UpdatePhase::Idle
    });
    assert_eq!(exits2.load(Ordering::SeqCst), 0);
    assert!(ui2.window().is_visible());
    ui2.invoke_check_updates();
    ui2.invoke_install_update();
    pump();
    assert_eq!(backend2.check_calls.load(Ordering::SeqCst), 1);
    assert_eq!(backend2.handoff_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn production_update_controller_hardening_guarantees() {
    i_slint_backend_testing::init_integration_test_with_system_time();

    delayed_handoff_freezes_edits_ime_clipboard_dialogs_and_window_close();
    handoff_failure_unfreezes_editing_and_restores_window_close();
    viewer_close_freeze_manual_check_and_keyboard_navigation();
    default_save_path_and_install_dir_save_and_handoff_guards();
    dirty_save_palette_check_stays_available_until_explicit_update_now();
    post_handoff_revalidation_aborts_exit_if_workbook_mutated();
    cooperative_cancellation_queued_completion_race_and_close_shutdown();
    update_banner_keyboard_shortcuts_survive_held_modifiers_in_editor_and_viewer();
    unix_in_place_replacement_supersedes_process_and_hides_dead_retry();
}
