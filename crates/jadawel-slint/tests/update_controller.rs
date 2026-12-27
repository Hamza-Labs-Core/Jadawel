// SPDX-License-Identifier: MPL-2.0
//! Exercise the real Kit check runner and Jadawel's editor bindings on a Slint
//! event loop. Scripted downloads and installers cover timing and failure cases
//! while retaining the Kit's peer protocol.
//!
//! Exercises:
//! 1. Delayed handoff freezing ALL workbook/cell/formula-bar/IME/clipboard/
//!    dialog/toolbar/palette/a11y mutations, rejecting palette "Check for updates",
//!    and blocking real `WindowEvent::CloseRequested`
//! 2. Handoff failure cleanly unfreezing editing, preserving user session, and
//!    restoring normal `WindowEvent::CloseRequested` behavior
//! 3. Safe default Documents save path, rejecting save/export inside the managed
//!    installation directory (bilingual error); a workbook that is open there
//!    does not stop the update
//! 4. Dirty/dialog/IME workbook -> save -> palette "Check for updates" restoring
//!    `Available` (never auto-installing/exiting) until explicit "Update now"
//! 5. The question about unsaved changes: Save (in the open file, or through the
//!    save dialog; both name what the file would lose), Cancel update and Discard changes, and
//!    what each leaves for the new version to open
//! 6. Cooperative cancellation on dismiss, racing completion queued right before
//!    dismissal staying dismissed, live `Checking -> Downloading` progress +
//!    user-reachable cancel button / Escape, and real `WindowEvent::CloseRequested`
//!    shutting down an in-flight check through the single production close handler
//! 7. Direct keyboard access to `UpdateBanner` (`Shift+F6` and `Ctrl+Shift+U`)
//!    tested by pumping the event loop BEFORE releasing held modifiers, without stealing spreadsheet `Tab`

#[path = "support/palette.rs"]
mod palette;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jadawel_core::model::{ChartKind, MergedRange};
use jadawel_core::{write_xlsx, EditSession, SecurityLimits};
use jadawel_slint::reopen::{start_window, Opening};
use jadawel_slint::update::{
    install_dir_blocked_error, is_path_inside_dir, parse_release_public_key, UpdateInjection,
    RELEASE_PUB_HEX,
};
use jadawel_slint::{
    bind_editor_with_update_backend, ChartForm, EditAction, JadawelEditor, KitText, PrintState,
    UpdatePhase,
};
use maktab_kit::update::{
    peers::{Handoff, Initiator, Progress, Stopped},
    AuthenticodePolicy, Lang, ReleaseAsset, StagedUpdate, TransferCause, TransferError,
    UpdateConfig, UpdateError,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};

#[path = "../../jadawel-core/tests/package/mod.rs"]
mod package;
use package::{Package, SALES};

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

/// Answers the question as a screen reader does: at first it takes no pointer.
fn answer(ui: &JadawelEditor, label: &str) {
    let button = |label: &str| {
        ElementHandle::find_by_accessible_label(ui, label)
            .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
            // The question is above the toolbar.
            .last()
    };
    pump_until("the answers", || {
        // An event brings the question up on a window that is not drawn.
        ui.window().dispatch_event(WindowEvent::PointerExited);
        ui.get_unsaved_open() && button("Discard changes").is_some()
    });
    button(label)
        .unwrap_or_else(|| panic!("no answer {label:?}"))
        .invoke_accessible_default_action();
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

/// The folders of one test of this program, removed at its end.
fn test_root() -> PathBuf {
    std::env::temp_dir().join(format!("jadawel-controller-{}", std::process::id()))
}

fn test_config_with_install_dir(install_dir: PathBuf) -> UpdateConfig {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let staging = test_root().join(format!("staging-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&install_dir).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    let key = parse_release_public_key(RELEASE_PUB_HEX).unwrap();
    let mut cfg = UpdateConfig::with_dirs(
        "Jadawel",
        "جداول",
        "0.1.7",
        "https://github.com/Hamza-Labs-Core/Jadawel/releases/latest/download/release.json",
        key,
        install_dir,
        staging,
    );
    cfg.authenticode_policy = AuthenticodePolicy::RequireValid;
    cfg
}

fn default_test_config() -> UpdateConfig {
    test_config_with_install_dir(test_root().join("install"))
}

/// The workbooks the new version would open: their files and views.
fn records(staging: &Path) -> Vec<String> {
    let Ok(files) = std::fs::read_dir(staging.join("reopen")) else {
        return vec![];
    };
    files
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect()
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

    /// The Kit asks this window on its event loop, so that has to run.
    fn wait_for_handoff_entered(&self) {
        pump_until("the installation to start", || {
            self.handoff_gate.0.lock().unwrap().entered
        });
        // The banner is told on the same loop.
        pump();
    }

    fn release_handoff(&self, outcome: Result<(), UpdateError>) {
        let (lock, cvar) = &self.handoff_gate;
        let mut g = lock.lock().unwrap();
        g.outcome = outcome;
        g.released = true;
        cvar.notify_all();
    }
}

#[path = "support/installer.rs"]
mod installer;

impl installer::UpdateBackend for MockBackend {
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

    fn install(
        &self,
        initiator: &Initiator,
        _config: &UpdateConfig,
        staged: &StagedUpdate,
        _lang: Lang,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Handoff<()>, Stopped> {
        let replace = || {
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
        };
        initiator.update(&staged.version, cancel, progress, replace, |()| Ok(()))
    }

    fn replaces_in_place(&self) -> bool {
        self.replaces_in_place
    }
}

fn new_editor_with_backend_and_config(
    backend: Arc<MockBackend>,
    config: UpdateConfig,
    source: Option<PathBuf>,
) -> (JadawelEditor, Arc<AtomicUsize>) {
    editor_on(EditSession::new_blank(false), backend, config, source)
}

fn editor_on(
    session: EditSession,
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
        session,
        source,
        config,
        false,
        installer::driver(backend),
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

fn run_palette_check_for_updates(ui: &JadawelEditor) {
    if jadawel_slint::ui_has_debug_info() {
        let t = ui.global::<KitText>();
        click_label(ui, palette::command_label(ui));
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

    // 2. Open dialog (Save / Rename) is open: it closes, as its Cancel does.
    ui.invoke_open_dialog("rename".into(), "Sheet1".into());
    assert_eq!(ui.get_dialog(), "rename");
    assert!(ui.get_editing_active());

    // 3. Trigger Update now -> enters delayed handoff and freezes ALL edits.
    ui.invoke_install_update();
    backend.wait_for_handoff_entered();
    pump_until("install progress", || {
        ui.get_update_phase() == UpdatePhase::Closing
    });
    assert!(ui.get_dialog().is_empty());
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
        for label in ["Bold", "Italic", "Insert row"] {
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

    // 5. Release handoff with Ok(()) -> the exit hook fires and hides window.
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

fn default_save_path_and_install_dir_save_and_handoff_guards() {
    let base = std::env::temp_dir().join(format!("jadawel-install-guard-{}", std::process::id()));
    let install_dir = base.join("InstallApp");
    let safe_dir = base.join("UserDocs");
    let _ = std::fs::remove_dir_all(&base);
    use maktab_kit::update::owned_tree::{write_manifest, DEFAULT_MAX_MANIFEST_BYTES};
    std::fs::create_dir_all(&install_dir).unwrap();
    std::fs::write(install_dir.join("Jadawel.exe"), b"bin").unwrap();
    std::fs::write(install_dir.join("Jadawel.ico"), b"icon").unwrap();
    std::fs::write(install_dir.join("uninstall.exe"), b"uninst").unwrap();
    write_manifest(&install_dir, DEFAULT_MAX_MANIFEST_BYTES).unwrap();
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
    //    - the update goes on: setup keeps files that are not its own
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

    // A separate backend refusal still unfreezes the editor and permits retry.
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
        .contains("installation folder has changed"));
    assert_eq!(exits2.load(Ordering::SeqCst), 0);
    assert_eq!(backend2.handoff_calls.load(Ordering::SeqCst), 1);

    backend2.reset_handoff_gate(Ok(()));
    backend2.release_handoff(Ok(()));
    ui2.invoke_install_update();
    pump_until("unblocked handoff exits cleanly", || {
        exits2.load(Ordering::SeqCst) == 1
    });
    assert_eq!(backend2.handoff_calls.load(Ordering::SeqCst), 2);
    assert!(dangerous_source.exists());

    let _ = std::fs::remove_dir_all(&base);
}

/// 0.2.0 is ready, and the workbook has unsaved work.
fn unsaved_editor(
    session: EditSession,
    source: Option<PathBuf>,
) -> (JadawelEditor, Arc<AtomicUsize>, Arc<MockBackend>, PathBuf) {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let config = default_test_config();
    let staging = config.staging_dir.clone();
    let (ui, exits) = editor_on(session, backend.clone(), config, source);
    ui.invoke_check_updates();
    pump_until("Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });
    ui.set_draft("42".into());
    assert!(ui.invoke_action(EditAction::Commit, 0));
    ui.invoke_focus_grid();
    assert!(ui.get_dirty());
    (ui, exits, backend, staging)
}

fn dirty_save_palette_check_stays_available_until_explicit_update_now() {
    let (ui, exits, backend, _) = unsaved_editor(EditSession::new_blank(false), None);

    // Save workbook to a temporary .xlsx file so dirty becomes false.
    let save_file = test_root().join("saved-first.xlsx");
    ui.set_parameter(save_file.to_string_lossy().as_ref().into());
    assert!(ui.invoke_action(EditAction::Save, 0));
    assert!(!ui.get_dirty());

    // Selecting "Check for updates" from palette MUST restore Available and NEVER
    // auto-install or exit!
    run_palette_check_for_updates(&ui);
    pump();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Available);
    assert!(!ui.get_update_installing());
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 0);
    assert_eq!(exits.load(Ordering::SeqCst), 0);

    // Only an explicit "Update now" launches the handoff.
    backend.release_handoff(Ok(()));
    ui.invoke_install_update();
    pump_until("explicit Update now exits", || {
        exits.load(Ordering::SeqCst) == 1
    });
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 1);
}

fn cancelling_the_question_keeps_everything_as_it_was() {
    let (ui, exits, backend, staging) = unsaved_editor(EditSession::new_blank(false), None);
    // Another dialog does not hide the question.
    ui.invoke_open_about();
    ui.invoke_install_update();
    pump_until("the question", || ui.get_update_asking());
    assert_eq!(ui.get_dialog(), "update");
    assert_eq!(ui.get_update_phase(), UpdatePhase::Waiting);
    assert!(!ui.get_update_installing());
    press_key(ui.window(), Key::Escape);
    pump_until("the update is offered again", || {
        ui.get_update_phase() == UpdatePhase::Available
    });
    assert!(!ui.get_update_asking() && ui.get_dialog().is_empty());

    // The banner's Cancel does the same, also from the save dialog.
    ui.set_ui_rtl(true);
    ui.invoke_install_update();
    pump_until("the question again", || ui.get_update_asking());
    press_key(ui.window(), Key::Return);
    assert_eq!(ui.get_dialog(), "save");
    ui.invoke_dismiss_update();
    pump_until("the update is offered once more", || {
        ui.get_update_phase() == UpdatePhase::Available && !ui.get_update_asking()
    });
    assert!(ui.get_dialog().is_empty());

    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 0);
    assert_eq!(exits.load(Ordering::SeqCst), 0);
    assert!(records(&staging).is_empty());
    assert!(ui.get_dirty() && ui.window().is_visible());
    assert!(ui.invoke_action(EditAction::Undo, 0));
    assert!(!ui.get_dirty());
}

/// The update waits for a job that is on its way to the printer, and asks
/// about the changes once, after it.
fn a_print_job_ends_before_the_question() {
    let (ui, exits, backend, _) = unsaved_editor(EditSession::new_blank(false), None);
    let wait = || {
        let end = Instant::now() + Duration::from_millis(600);
        while Instant::now() < end {
            pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let state = ui.global::<PrintState>();
    state.set_open(true);
    state.set_printing(true);
    ui.invoke_install_update();
    wait();
    assert!(!ui.get_update_asking() && ui.get_dialog().is_empty());
    assert!(state.get_open());
    state.set_printing(false);
    state.set_open(false);
    pump_until("the question", || ui.get_update_asking());
    assert_eq!(ui.get_dialog(), "update");
    press_key(ui.window(), Key::Escape);
    pump_until("the update is offered again", || {
        ui.get_update_phase() == UpdatePhase::Available
    });
    wait();
    assert!(!ui.get_update_asking() && ui.get_dialog().is_empty());
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 0);
    assert_eq!(exits.load(Ordering::SeqCst), 0);
}

/// A workbook with a defined name that Jadawel cannot keep.
fn workbook_with_losses() -> EditSession {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in [
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="One"/></sheets><definedNames><definedName name="Bad" localSheetId="x">A1</definedName></definedNames></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            "<worksheet><sheetData/></worksheet>",
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    let data = zip.finish().unwrap().into_inner();
    EditSession::open(&data, Some("losses.xlsx"), &Default::default()).unwrap()
}

fn saving_shows_the_losses_and_brings_the_new_file_back() {
    let (ui, exits, backend, staging) = unsaved_editor(workbook_with_losses(), None);
    ui.invoke_open_dialog("save".into(), ui.get_save_path());
    let losses = ui.get_omissions();
    assert!(!losses.is_empty(), "the usual save dialog lists losses");
    press_key(ui.window(), Key::Escape);
    assert!(ui.invoke_navigate(4, 1, false));

    ui.invoke_install_update();
    pump_until("the question", || ui.get_update_asking());
    if jadawel_slint::ui_has_debug_info() {
        answer(&ui, "Save");
    } else {
        press_key(ui.window(), Key::Return);
    }
    assert_eq!(ui.get_dialog(), "save");
    assert_eq!(ui.get_omissions(), losses);
    let file = test_root().join("saved.xlsx");
    type_text(ui.window(), &file.to_string_lossy());
    press_key(ui.window(), Key::Return);
    backend.wait_for_handoff_entered();
    assert!(file.is_file() && !ui.get_update_asking() && ui.get_update_installing());
    let saved = records(&staging);
    assert_eq!(saved.len(), 1);
    assert!(saved[0].contains("saved.xlsx"), "{saved:?}");
    assert!(
        saved[0].contains(ui.invoke_view_state().as_str()),
        "{saved:?}"
    );
    backend.release_handoff(Ok(()));
    pump_until("exit", || exits.load(Ordering::SeqCst) == 1);
    // The new version reads the record after this process.
    assert_eq!(records(&staging).len(), 1);
}

/// A window on `file` as the app opens it, with unsaved work and the question.
fn asked_about(
    file: &Path,
    config: UpdateConfig,
    installed: bool,
    change: EditAction,
) -> (JadawelEditor, Arc<AtomicUsize>, Arc<MockBackend>) {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let exits = Arc::new(AtomicUsize::new(0));
    let exits_cb = exits.clone();
    let updates = UpdateInjection {
        config: config.clone(),
        installed,
        backend: installer::driver(backend.clone()),
        on_exit: Arc::new(move |win: &JadawelEditor| {
            exits_cb.fetch_add(1, Ordering::SeqCst);
            let _ = win.hide();
        }),
    };
    let opening = Opening {
        file: Some(file.into()),
        rtl: Some(false),
        ..Default::default()
    };
    let ui = start_window(&opening, false, || Ok(config), Some(updates)).unwrap();
    ui.window().set_size(LogicalSize::new(1360., 840.));
    ui.show().unwrap();
    pump();
    ui.invoke_check_updates();
    pump_until("Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });
    assert!(ui.invoke_action(change, 0));
    ui.invoke_focus_grid();
    assert!(ui.get_dirty());
    ui.invoke_install_update();
    pump_until("the question", || ui.get_update_asking());
    assert_eq!(ui.get_dialog(), "update");
    (ui, exits, backend)
}

fn save_writes_the_open_file_and_updates() {
    let file = test_root().join("open.xlsx");
    let before = Package::new().bytes();
    std::fs::write(&file, &before).unwrap();
    let config = default_test_config();
    let staging = config.staging_dir.clone();
    let (ui, exits, backend) = asked_about(&file, config, false, EditAction::Bold);
    // Save asks nothing more: there is nothing to lose.
    press_key(ui.window(), Key::Return);
    backend.wait_for_handoff_entered();
    assert!(!ui.get_update_asking() && !ui.get_dirty());
    assert!(ui.get_dialog().is_empty() && ui.get_save_warning().is_empty());
    assert_ne!(std::fs::read(&file).unwrap(), before);
    let saved = records(&staging);
    assert_eq!(saved.len(), 1);
    assert!(saved[0].contains("open.xlsx"), "{saved:?}");
    backend.release_handoff(Ok(()));
    pump_until("exit", || exits.load(Ordering::SeqCst) == 1);
}

fn save_names_what_the_open_file_would_lose_before_the_update() {
    const RULE: &str = r#"<conditionalFormatting sqref="A2:A3"><cfRule type="expression" priority="1"><formula>$A$1&gt;1</formula></cfRule></conditionalFormatting>"#;
    let file = test_root().join("rule.xlsx");
    let before = Package::new().after(SALES, "</sheetData>", RULE).bytes();
    std::fs::write(&file, &before).unwrap();
    // The rule is lost with the cell that it uses.
    let (ui, exits, backend) =
        asked_about(&file, default_test_config(), false, EditAction::DeleteRow);
    press_key(ui.window(), Key::Return);
    let lost = ui.get_save_warning();
    assert!(lost.contains("conditional formatting"), "{lost}");
    assert!(ui.get_update_asking() && ui.get_dialog().is_empty());

    // Cancel goes back to the question, also from the dialog for a copy.
    press_key(ui.window(), Key::Escape);
    assert!(ui.get_save_warning().is_empty() && ui.get_update_asking());
    assert_eq!(ui.get_dialog(), "update");
    press_key(ui.window(), Key::Return);
    assert_eq!(ui.get_save_warning(), lost);
    press_key(ui.window(), Key::Return);
    assert_eq!(ui.get_dialog(), "save");
    assert!(!ui.get_omissions().is_empty());
    press_key(ui.window(), Key::Escape);
    assert_eq!(ui.get_dialog(), "update");
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 0);

    // When the update is called off, the list of losses goes with the question.
    press_key(ui.window(), Key::Return);
    assert_eq!(ui.get_save_warning(), lost);
    ui.invoke_dismiss_update();
    pump_until("the update is offered again", || {
        ui.get_update_phase() == UpdatePhase::Available && !ui.get_update_asking()
    });
    assert!(ui.get_save_warning().is_empty() && ui.get_dialog().is_empty());
    assert!(ui.get_dirty());

    // "Replace anyway" is the second button. It saves, and the update goes on.
    ui.invoke_install_update();
    pump_until("the question again", || ui.get_update_asking());
    press_key(ui.window(), Key::Return);
    press_key(ui.window(), Key::Tab);
    press_key(ui.window(), Key::Return);
    backend.wait_for_handoff_entered();
    assert!(!ui.get_dirty() && ui.get_save_warning().is_empty());
    assert_ne!(std::fs::read(&file).unwrap(), before);
    backend.release_handoff(Ok(()));
    pump_until("exit", || exits.load(Ordering::SeqCst) == 1);
}

fn a_save_that_fails_keeps_the_question_and_says_why() {
    let config = default_test_config();
    std::fs::create_dir_all(&config.install_dir).unwrap();
    // Nothing is ever saved in the folder of the app.
    let file = config.install_dir.join("inside.xlsx");
    let before = Package::new().bytes();
    std::fs::write(&file, &before).unwrap();
    let (ui, exits, backend) = asked_about(&file, config, true, EditAction::Bold);
    press_key(ui.window(), Key::Return);
    assert!(ui.get_update_asking() && ui.get_dirty());
    assert_eq!(ui.get_dialog(), "update");
    assert!(!ui.get_message().is_empty());
    assert_eq!(std::fs::read(&file).unwrap(), before);
    std::fs::remove_file(&file).unwrap();
    press_key(ui.window(), Key::Escape);
    pump_until("the update is offered again", || {
        ui.get_update_phase() == UpdatePhase::Available && !ui.get_update_asking()
    });
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 0);
    assert_eq!(exits.load(Ordering::SeqCst), 0);
}

fn not_saving_brings_back_only_what_was_saved() {
    for source in [None, Some(test_root().join("before.xlsx"))] {
        let named = source.is_some();
        let (ui, exits, backend, staging) = unsaved_editor(EditSession::new_blank(false), source);
        ui.invoke_install_update();
        pump_until("the question", || ui.get_update_asking());
        if jadawel_slint::ui_has_debug_info() {
            answer(&ui, "Discard changes");
        } else {
            ui.invoke_update_answer(true);
        }
        backend.wait_for_handoff_entered();
        let saved = records(&staging);
        assert_eq!(saved.len(), usize::from(named));
        assert!(saved.iter().all(|r| r.contains("before.xlsx")), "{saved:?}");
        // A failed installation gives the window back with its changes.
        backend.release_handoff(Err(UpdateError::Io("disk full".into())));
        pump_until("the failure", || {
            ui.get_update_phase() == UpdatePhase::Failed && !ui.get_update_installing()
        });
        assert!(ui.get_dirty() && records(&staging).is_empty());
        assert_eq!(exits.load(Ordering::SeqCst), 0);
    }
}

fn what_is_being_typed_is_entered_before_the_question() {
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, _) = new_editor_with_backend(backend.clone());
    ui.invoke_check_updates();
    pump_until("Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });
    // What cannot be entered stays as it was typed, and is not lost.
    // No cell holds this many characters.
    let long = "a".repeat(32768);
    for (typed, entered) in [("12", true), (long.as_str(), false)] {
        ui.invoke_focus_formula();
        ui.set_draft(typed.into());
        ui.invoke_install_update();
        pump_until("the question", || ui.get_update_asking());
        assert!(ui.get_dirty());
        assert_eq!(ui.get_draft(), typed);
        assert_eq!(ui.get_message().is_empty(), entered);
        assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 0);
        press_key(ui.window(), Key::Escape);
        pump_until("the update is offered again", || {
            ui.get_update_phase() == UpdatePhase::Available
        });
        assert_eq!(ui.get_draft(), typed);
    }
}

fn a_wrong_value_in_the_chart_pane_keeps_the_window() {
    let mut session = EditSession::new_blank(false);
    for (row, name, tons) in [(0, "Month", "Olives"), (1, "Jan", "4"), (2, "Feb", "6")] {
        session.set_cell_input(0, row, 0, name).unwrap();
        session.set_cell_input(0, row, 1, tons).unwrap();
    }
    let cells = MergedRange::clamped(0, 0, 2, 1);
    session.insert_chart(0, cells, ChartKind::Column).unwrap();
    // As it comes from a file: nothing is unsaved.
    let bytes = write_xlsx(session.workbook()).unwrap();
    let limits = SecurityLimits::default();
    let session = EditSession::open(&bytes, Some("chart.xlsx"), &limits).unwrap();
    let backend = MockBackend::new(CheckMode::Immediate(Ok(Some(sample_staged("0.2.0")))));
    let (ui, exits) = editor_on(session, backend.clone(), default_test_config(), None);
    ui.invoke_check_updates();
    pump_until("Available banner", || {
        ui.get_update_phase() == UpdatePhase::Available
    });
    let form = ui.global::<ChartForm>();
    let run = |kind: &str, text: &str| form.invoke_run(kind.into(), 0, text.into());
    assert!(run("open", "") && run("type-min", "many"));
    assert!(!ui.get_dirty());
    ui.invoke_install_update();
    pump_until("the pane says why", || !form.get_message().is_empty());
    pump_until("the update is offered again", || {
        ui.get_update_phase() != UpdatePhase::Waiting && !ui.get_update_installing()
    });
    assert!(ui.window().is_visible() && !ui.get_update_asking());
    assert!(!form.get_message().is_empty());
    assert_eq!(backend.handoff_calls.load(Ordering::SeqCst), 0);
    assert_eq!(exits.load(Ordering::SeqCst), 0);
    // A value that fits is in the chart, and there is something to save.
    assert!(run("type-min", "2"));
    ui.invoke_install_update();
    pump_until("the question", || ui.get_update_asking());
    assert!(ui.get_dirty());
    press_key(ui.window(), Key::Escape);
    pump_until("the update is offered once more", || {
        ui.get_update_phase() == UpdatePhase::Available
    });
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
    // Give the worker thread a moment to queue its result without pumping!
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

fn update_banner_keyboard_shortcuts_survive_held_modifiers() {
    // Shift+F6 and Ctrl+Shift+U pumped BEFORE releasing held modifiers.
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
    assert!(ui.get_update_message().as_str().contains("أغلقه وأعد فتحه"));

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
}

fn kit_check_reports_an_invalid_feed_in_both_languages() {
    let ui = JadawelEditor::new().unwrap();
    ui.set_ui_rtl(false);
    let mut config = default_test_config();
    // Rejected locally before any network request.
    config.feed_url = "invalid feed".into();
    let handle = bind_editor_with_update_backend(
        &ui,
        EditSession::new_blank(false),
        None,
        config,
        false,
        Box::new(|config, installed, host| {
            jadawel_slint::update::kit_driver(config, installed, host).unwrap()
        }),
        Arc::new(|_| panic!("an invalid feed cannot start an installation")),
    )
    .unwrap();
    ui.invoke_check_updates();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Checking);
    assert!(ui.get_update_busy());
    pump_until("Kit rejects the invalid feed", || {
        ui.get_update_phase() == UpdatePhase::Failed
    });
    let english = ui.get_update_message();
    assert!(!english.is_empty() && !ui.get_update_busy());
    ui.set_ui_rtl(true);
    ui.invoke_ui_rtl_changed(true);
    assert_ne!(ui.get_update_message(), english);
    ui.invoke_check_updates();
    ui.invoke_dismiss_update();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Idle);
    handle.shutdown();
}

#[test]
fn production_update_controller_hardening_guarantees() {
    i_slint_backend_testing::init_integration_test_with_system_time();

    kit_check_reports_an_invalid_feed_in_both_languages();
    delayed_handoff_freezes_edits_ime_clipboard_dialogs_and_window_close();
    handoff_failure_unfreezes_editing_and_restores_window_close();
    default_save_path_and_install_dir_save_and_handoff_guards();
    dirty_save_palette_check_stays_available_until_explicit_update_now();
    cancelling_the_question_keeps_everything_as_it_was();
    a_print_job_ends_before_the_question();
    saving_shows_the_losses_and_brings_the_new_file_back();
    save_writes_the_open_file_and_updates();
    save_names_what_the_open_file_would_lose_before_the_update();
    a_save_that_fails_keeps_the_question_and_says_why();
    not_saving_brings_back_only_what_was_saved();
    what_is_being_typed_is_entered_before_the_question();
    a_wrong_value_in_the_chart_pane_keeps_the_window();
    cooperative_cancellation_queued_completion_race_and_close_shutdown();
    update_banner_keyboard_shortcuts_survive_held_modifiers();
    unix_in_place_replacement_supersedes_process_and_hides_dead_retry();
    let _ = std::fs::remove_dir_all(test_root());
}
