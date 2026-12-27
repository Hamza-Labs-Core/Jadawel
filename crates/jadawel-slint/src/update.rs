// SPDX-License-Identifier: MPL-2.0
//! Signed in-app self-update controller for Jadawel, built on `maktab_kit::update`.
//!
//! Connects `JadawelEditor` to:
//! - Manual "Check for updates" from the command palette and banner retry button
//! - Quiet background scheduled checks respecting `maktab_kit::update::schedule`
//! - Installing through `maktab_kit::update::peers`: every window of the app is
//!   asked first, each saves its workbook or keeps the update from happening,
//!   and the workbooks come back afterwards
//! - Answering the same question when another window installs the update
//! - Cooperative cancellation on dismiss or window shutdown

use crate::{JadawelEditor, UpdatePhase};
use maktab_kit::update::{
    decode_hex, path_is_inside_dir,
    peers::{self, Answer, Stopped},
    scan_install_dir_safety, verifying_key_from_bytes, AuthenticodePolicy, InstallDirSafety,
    InstallMode, Lang, StatusState, UpdateConfig, UpdateController, UpdateError, UpdateHost,
    UpdatePhase as Phase, UpdateView, INSTALL_MARKER,
};
use slint::ComponentHandle;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

/// Committed Ed25519 public verification key for `Hamza-Labs-Core/Jadawel` releases.
pub const RELEASE_PUB_HEX: &str = include_str!("../../../packaging/release.pub");

/// GitHub repository slug hosting signed `release.json` feeds and installers.
pub const GITHUB_REPO: &str = "Hamza-Labs-Core/Jadawel";

/// How often an update that waits for a print job looks again.
const PRINTING_TICK: Duration = Duration::from_millis(250);

/// Setup keeps the files of the user. Never hand it a linked folder.
fn ensure_install_dirs_safe(folders: &[PathBuf]) -> Result<(), UpdateError> {
    if folders.iter().any(|dir| unsafe_install_root(dir)) {
        return Err(install_dir_blocked_error("invalid installation folder"));
    }
    Ok(())
}

#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum Action {
    Check,
    Install,
    Dismiss,
    Refresh,
}
#[doc(hidden)]
pub type Driver = Rc<dyn Fn(Action)>;
#[doc(hidden)]
pub type DriverFactory = Box<dyn FnOnce(UpdateConfig, bool, EditorHost) -> Driver>;
/// The updater of a window that a test opens: its own backend instead of the
/// network and the installer, and what to do when the window closes for an update.
pub struct UpdateInjection {
    pub config: UpdateConfig,
    pub installed: bool,
    pub backend: DriverFactory,
    pub on_exit: Arc<dyn Fn(&JadawelEditor) + Send + Sync + 'static>,
}

/// Decodes and validates the 64-hex Ed25519 release public key.
pub fn parse_release_public_key(hex: &str) -> Result<[u8; 32], UpdateError> {
    let bytes = decode_hex::<32>(hex.trim())?;
    let _ = verifying_key_from_bytes(&bytes)?;
    Ok(bytes)
}

/// Builds the production [`UpdateConfig`] for Jadawel with the embedded Ed25519
/// public key and strict Windows Authenticode verification.
pub fn default_update_config() -> Result<UpdateConfig, UpdateError> {
    build_update_config(env!("CARGO_PKG_VERSION"), RELEASE_PUB_HEX)
}

/// Builds an [`UpdateConfig`] for Jadawel from an explicit version and hex public key.
pub fn build_update_config(
    current_version: &str,
    release_pub_hex: &str,
) -> Result<UpdateConfig, UpdateError> {
    let verifying_key = parse_release_public_key(release_pub_hex)?;
    let mut config = UpdateConfig::for_github_repo(
        "Jadawel",
        "جداول",
        current_version,
        GITHUB_REPO,
        verifying_key,
    )?;
    config.authenticode_policy = AuthenticodePolicy::RequireValid;
    Ok(config)
}

// Setup carries unowned entries over without following nested links.
fn unsafe_install_root(dir: &std::path::Path) -> bool {
    use maktab_kit::update::owned_tree::{is_symlink_or_reparse, normalize_root_path};
    match std::fs::symlink_metadata(normalize_root_path(dir)) {
        Ok(meta) => !meta.is_dir() || is_symlink_or_reparse(&meta),
        Err(err) => err.kind() != std::io::ErrorKind::NotFound,
    }
}

const INSTALL_DIR_BLOCKED_ERR_PREFIX: &str = "install_dir_blocked:";

/// Constructs the structured `UpdateError` returned when pre-replacement
/// verification detects user files (or an incomplete scan) in a managed
/// installation directory.
pub fn install_dir_blocked_error(detail: impl Into<String>) -> UpdateError {
    UpdateError::UnsafePath(format!(
        "{INSTALL_DIR_BLOCKED_ERR_PREFIX} {}",
        detail.into()
    ))
}

/// Returns whether `error` signals that handoff aborted at the replacement
/// boundary because a managed installation directory could not be certified
/// free of user files.
pub fn is_install_dir_blocked_error(error: &UpdateError) -> bool {
    matches!(
        error,
        UpdateError::UnsafePath(msg) if msg.starts_with(INSTALL_DIR_BLOCKED_ERR_PREFIX)
            // The Kit's own refusals to replace the folder.
            || msg.starts_with("refusing to replace install directory ")
            || msg.contains("user or modified file")
    )
}

/// Recursively scans `dir` fail-closed via
/// [`maktab_kit::update::scan_install_dir_safety`], rejecting user documents,
/// root and nested symlinks/junctions, I/O errors, and depth/entry overflows.
pub fn scan_install_dir_for_workbooks(dir: &Path) -> InstallDirSafety {
    scan_install_dir_safety(dir)
}

/// Scans every directory in `install_dirs` fail-closed via
/// [`maktab_kit::update::scan_install_dir_safety`].
pub fn scan_protected_install_dirs(install_dirs: &[PathBuf]) -> InstallDirSafety {
    let mut found = Vec::new();
    for dir in install_dirs {
        match scan_install_dir_safety(dir) {
            InstallDirSafety::Clean => {}
            InstallDirSafety::ContainsUserFiles(mut paths) => found.append(&mut paths),
            InstallDirSafety::Incomplete(reason) => return InstallDirSafety::Incomplete(reason),
        }
    }
    if found.is_empty() {
        InstallDirSafety::Clean
    } else {
        found.sort();
        found.dedup();
        InstallDirSafety::ContainsUserFiles(found)
    }
}

/// Returns whether `path` resides inside `dir`, delegating directly to
/// [`maktab_kit::update::path_is_inside_dir`].
pub fn is_path_inside_dir(path: &Path, dir: &Path) -> bool {
    path_is_inside_dir(path, dir)
}

/// Returns whether `exe` resides inside `install_dir` (case-insensitive on Windows).
pub fn is_installed_executable(exe: &Path, install_dir: &Path) -> bool {
    is_path_inside_dir(exe, install_dir)
}

/// Collects the managed installation directories whose contents will be replaced
/// during an in-app self-update.
pub fn protected_install_dirs(install_dir: &Path, installed: bool) -> Vec<PathBuf> {
    let mut dirs = vec![install_dir.to_path_buf()];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let exe_is_managed = installed || exe_dir.join(INSTALL_MARKER).exists();
            if exe_is_managed && !dirs.iter().any(|d| is_path_inside_dir(exe_dir, d)) {
                dirs.push(exe_dir.to_path_buf());
            }
        }
    }
    dirs
}

/// Returns whether `path` resolves inside any managed installation directory.
pub fn is_path_in_protected_install_dirs(path: &Path, install_dirs: &[PathBuf]) -> bool {
    install_dirs.iter().any(|dir| is_path_inside_dir(path, dir))
}

/// Returns a safe absolute user directory (Documents, falling back to home or
/// temp) guaranteed never to resolve inside `protected_dirs`.
pub fn default_documents_dir(protected_dirs: &[PathBuf]) -> PathBuf {
    let candidates = user_document_candidates();
    for candidate in candidates {
        if candidate.is_absolute()
            && candidate.is_dir()
            && !is_path_in_protected_install_dirs(&candidate, protected_dirs)
        {
            return candidate;
        }
    }
    std::env::temp_dir()
}

fn user_document_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
            out.push(profile.join("Documents"));
            out.push(profile);
        }
        if let (Some(drive), Some(path)) =
            (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH"))
        {
            let mut home = PathBuf::from(drive);
            home.push(path);
            out.push(home.join("Documents"));
            out.push(home);
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg_docs) = std::env::var_os("XDG_DOCUMENTS_DIR").map(PathBuf::from) {
            out.push(xdg_docs);
        }
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            out.push(home.join("Documents"));
            out.push(home);
        }
    }
    out
}

fn current_exe_is_installed(install_dir: &Path) -> bool {
    std::env::current_exe()
        .ok()
        .is_some_and(|exe| is_installed_executable(&exe, install_dir))
}

fn format_manual_reopen_after_update(lang: Lang) -> String {
    match lang {
        Lang::Ar => {
            "ثُبّت التحديث، لكن تعذّرت إعادة فتح التطبيق تلقائيًا. أغلقه وأعد فتحه لاستخدام الإصدار الجديد."
                .to_owned()
        }
        Lang::En => {
            "The update was installed, but Jadawel could not reopen automatically. Close and reopen Jadawel to use the new version."
                .to_owned()
        }
    }
}

fn slint_phase(phase: Phase) -> UpdatePhase {
    match phase {
        Phase::Idle => UpdatePhase::Idle,
        Phase::Checking => UpdatePhase::Checking,
        Phase::Downloading => UpdatePhase::Downloading,
        Phase::Latest => UpdatePhase::Latest,
        Phase::Available => UpdatePhase::Available,
        Phase::Paused => UpdatePhase::Paused,
        Phase::Blocked => UpdatePhase::Blocked,
        Phase::Waiting => UpdatePhase::Waiting,
        Phase::Closing => UpdatePhase::Closing,
        Phase::RelaunchFailed => UpdatePhase::RelaunchFailed,
        Phase::Failed => UpdatePhase::Failed,
    }
}

impl JadawelEditor {
    fn is_printing(&self) -> bool {
        crate::print::busy(self)
    }
    fn settle(&self) -> bool {
        crate::print::dismiss(self);
        // What cannot be used calls the update off. It stays, with the reason.
        if !self.invoke_settle_open() {
            return false;
        }
        // Before the dialogs close, so that the pane keeps what it says.
        let chart = self.global::<crate::ChartForm>();
        if chart.get_open() && !chart.invoke_store() {
            return false;
        }
        self.invoke_close_dialogs();
        // What cannot be entered stays as it is, and the question says why.
        self.invoke_action(crate::EditAction::Commit, 0);
        true
    }
    fn is_dirty(&self) -> bool {
        self.get_dirty() || self.get_pending_edit()
    }
    fn document(&self) -> Option<peers::Document> {
        let path = self.get_workbook_path();
        if path.is_empty() {
            return None;
        }
        let path = std::path::absolute(crate::reopen::plain_path(path.as_str())).ok()?;
        let view = self.invoke_view_state();
        if self.get_opened_csv_comma() {
            return Some((path, format!("csv-comma {view}")));
        }
        Some((path, view.into()))
    }
    fn let_work_go(&self) {
        self.invoke_let_work_go();
    }
    fn ask_to_save(&self, ask: bool) {
        self.invoke_ask_update(ask);
        if ask {
            crate::chrome::raise(self.window());
        }
    }
}

struct WindowState {
    window: slint::Weak<JadawelEditor>,
    config: UpdateConfig,
    folders: Vec<PathBuf>,
    answer: RefCell<Option<Answer>>,
    printing: slint::Timer,
    on_exit: Arc<dyn Fn(&JadawelEditor) + Send + Sync>,
}

impl WindowState {
    /// Close for the update, or ask to save first.
    fn prepare(self: &Rc<Self>) {
        // It can be called off while this waits.
        if self.answer.borrow().is_none() {
            return;
        }
        let Some(ui) = self.window.upgrade() else {
            return;
        };
        if ui.is_printing() {
            let runtime = Rc::downgrade(self);
            self.printing
                .start(slint::TimerMode::SingleShot, PRINTING_TICK, move || {
                    if let Some(runtime) = runtime.upgrade() {
                        runtime.prepare();
                    }
                });
            return;
        }
        if !ui.settle() {
            if let Some(answer) = self.answer.take() {
                tracing::info!("something typed does not fit; this window stays open");
                answer.refuse();
            }
            return;
        }
        if ui.is_dirty() {
            tracing::info!("asking to save before the update");
            ui.ask_to_save(true);
        } else {
            self.agree(&ui);
        }
    }

    /// Everything is saved, or may go: this window can close.
    fn agree(&self, ui: &JadawelEditor) {
        let Some(answer) = self.answer.take() else {
            return;
        };
        let document = ui.document();
        ui.let_work_go();
        ui.set_update_installing(true);
        answer.ready(document);
    }

    fn save_answered(&self, agreed: bool) {
        let Some(ui) = self.window.upgrade() else {
            return;
        };
        ui.ask_to_save(false);
        if agreed {
            self.agree(&ui);
        } else if let Some(answer) = self.answer.take() {
            tracing::info!("the user kept this window open; no update");
            answer.refuse();
        }
    }
}

#[derive(Clone)]
#[doc(hidden)]
pub struct EditorHost(Rc<WindowState>);

impl UpdateHost for EditorHost {
    fn language(&self) -> Lang {
        Lang::from_rtl(self.0.window.upgrade().is_some_and(|ui| ui.get_ui_rtl()))
    }

    fn prepare(&self, answer: Answer) {
        *self.0.answer.borrow_mut() = Some(answer);
        self.0.prepare();
    }
    fn release(&self) {
        tracing::info!("the update was called off; this window stays open");
        self.0.printing.stop();
        self.0.answer.take();
        if let Some(ui) = self.0.window.upgrade() {
            ui.ask_to_save(false);
            ui.set_update_installing(false);
        }
    }
    fn exit(&self) {
        tracing::info!("closing this window for the update");
        if let Some(ui) = self.0.window.upgrade() {
            (self.0.on_exit)(&ui);
        }
    }
    fn render(&self, mut view: UpdateView) {
        let Some(ui) = self.0.window.upgrade() else {
            return;
        };
        let lang = self.language();
        let config = &self.0.config;
        let mut phase = slint_phase(view.phase);
        match view.phase {
            Phase::Closing if view.message == config.format_status(&StatusState::Closing, lang) => {
                view.message = match lang {
                    Lang::En => {
                        "Another Jadawel window is updating the app. This window will close, then its workbook comes back."
                    }
                    Lang::Ar => {
                        "تُحدّث نافذة أخرى تطبيق «جداول». ستُغلق هذه النافذة ثم يعود مصنفها."
                    }
                }
                .to_owned();
            }
            Phase::RelaunchFailed => {
                phase = UpdatePhase::Latest;
                view.message = format_manual_reopen_after_update(lang);
                view.busy = false;
            }
            Phase::Failed
                if view.message == UpdateError::LaunchFailed(String::new()).message(lang) =>
            {
                phase = UpdatePhase::RelaunchFailed;
                view.message = config.format_status(&StatusState::RelaunchFailed, lang);
            }
            Phase::Failed
                if !view.version.is_empty()
                    && view.message == UpdateError::UnsafePath(String::new()).message(lang) =>
            {
                phase = UpdatePhase::Blocked;
                view.message = blocked_message(lang);
            }
            Phase::Failed => {
                view.message = config.format_status(&StatusState::Failed(view.message), lang)
            }
            Phase::Blocked
                if view.message == Stopped::Cancelled.message(config, lang)
                    && !view.version.is_empty() =>
            {
                phase = UpdatePhase::Available;
                view.message =
                    config.format_status(&StatusState::Available(view.version.clone()), lang);
            }
            Phase::Idle => view.busy = false,
            _ => {}
        }
        if phase != ui.get_update_phase() {
            if phase == UpdatePhase::Failed {
                tracing::warn!(?phase, "update failed");
            } else {
                tracing::info!(?phase, version = %view.version, "update status changed");
            }
        }
        if phase != UpdatePhase::Available {
            view.version.clear();
        }
        ui.set_update_phase(phase);
        ui.set_update_message(view.message.into());
        ui.set_update_version(view.version.into());
        ui.set_update_busy(view.busy);
        ui.set_update_cancellable(view.can_cancel && phase == UpdatePhase::Waiting);
        // Kit is already coordinating peers while the save dialog still needs edits.
        // Only agree() freezes the workbook. Release also handles peer cancellation.
        if !view.installing {
            ui.set_update_installing(false);
        }
    }
}

fn blocked_message(lang: Lang) -> String {
    match lang {
        Lang::En => "The update stopped because the installation folder has changed. Move your own files out of it, or install Jadawel again.",
        Lang::Ar => "توقّف التحديث لأن مجلد التثبيت تغيّر. انقل ملفاتك منه، أو ثبّت جداول من جديد.",
    }
    .to_owned()
}

pub struct UpdateHandle(RefCell<Option<Driver>>);
impl UpdateHandle {
    pub fn shutdown(&self) {
        self.0.take();
    }
}

fn attach(
    ui: &JadawelEditor,
    config: UpdateConfig,
    installed: bool,
    on_exit: Arc<dyn Fn(&JadawelEditor) + Send + Sync>,
    make: impl FnOnce(UpdateConfig, bool, EditorHost) -> Result<Driver, UpdateError>,
) -> Result<Rc<UpdateHandle>, UpdateError> {
    let state = Rc::new(WindowState {
        window: ui.as_weak(),
        config: config.clone(),
        folders: protected_install_dirs(&config.install_dir, installed),
        answer: RefCell::default(),
        printing: slint::Timer::default(),
        on_exit,
    });
    let driver = make(config, installed, EditorHost(state.clone()))?;
    let weak = Rc::downgrade(&driver);
    let window = Rc::downgrade(&state);
    let dispatch = move |action: Action| {
        let (Some(driver), Some(state)) = (weak.upgrade(), window.upgrade()) else {
            return;
        };
        let Some(ui) = state.window.upgrade() else {
            return;
        };
        match action {
            Action::Install => {
                if ui.get_update_installing()
                    || !matches!(
                        ui.get_update_phase(),
                        UpdatePhase::Available | UpdatePhase::Blocked | UpdatePhase::RelaunchFailed
                    )
                {
                    return;
                }
                if ensure_install_dirs_safe(&state.folders).is_err() {
                    ui.set_update_phase(UpdatePhase::Blocked);
                    ui.set_update_message(blocked_message(Lang::from_rtl(ui.get_ui_rtl())).into());
                    ui.set_update_version("".into());
                    return;
                }
                tracing::info!("installing the update was requested");
            }
            Action::Check => tracing::info!("checking signed release feed and staging updates"),
            Action::Dismiss => tracing::info!("dismissing update banner or cancelling update"),
            Action::Refresh => {}
        }
        driver(action);
    };
    let check = dispatch.clone();
    ui.on_check_updates(move || check(Action::Check));
    let install = dispatch.clone();
    ui.on_install_update(move || install(Action::Install));
    let dismiss = dispatch.clone();
    ui.on_dismiss_update(move || dismiss(Action::Dismiss));
    ui.on_ui_rtl_changed(move |_| dispatch(Action::Refresh));
    let weak = Rc::downgrade(&state);
    ui.on_update_answer(move |agreed| {
        if let Some(state) = weak.upgrade() {
            state.save_answered(agreed)
        }
    });
    tracing::debug!(installed, "attached in-app updater controller");
    Ok(Rc::new(UpdateHandle(RefCell::new(Some(driver)))))
}

/// Start the shared check runner and peer controller on this window's event loop.
#[doc(hidden)]
pub fn kit_driver(
    config: UpdateConfig,
    installed: bool,
    host: EditorHost,
) -> Result<Driver, UpdateError> {
    let controller = UpdateController::new(
        config,
        installed,
        InstallMode::Platform("jadawel".into()),
        host,
    )?;
    let timer = controller.start_slint();
    Ok(Rc::new(move |action| {
        let _keep_alive = &timer;
        match action {
            Action::Check => controller.check(),
            Action::Install => controller.install(),
            Action::Dismiss => controller.dismiss(),
            Action::Refresh => {
                // Slint can deliver a queued language change after the editor has
                // supplied its own banner. An idle controller has nothing to translate.
                if controller.view().phase != Phase::Idle {
                    controller.refresh();
                }
            }
        }
    }))
}

/// Attaches the signed in-app updater to a [`JadawelEditor`], returning both
/// the handle and the protected installation directories for save/export guards.
pub(crate) fn attach_editor(ui: &JadawelEditor) -> (Option<Rc<UpdateHandle>>, Vec<PathBuf>) {
    let _span = tracing::info_span!("jadawel_update_attach").entered();
    let config = match default_update_config() {
        Ok(cfg) => cfg,
        Err(err) => {
            tracing::warn!(error = %err, "could not initialize in-app updater config");
            return (None, Vec::new());
        }
    };
    let installed = current_exe_is_installed(&config.install_dir);
    let protected = protected_install_dirs(&config.install_dir, installed);
    let on_exit = Arc::new(|ui: &JadawelEditor| {
        let _ = ui.hide();
        let _ = slint::quit_event_loop();
    });
    let handle = attach(ui, config, installed, on_exit, kit_driver)
        .map_err(|error| tracing::warn!(%error, "could not start Jadawel updater"))
        .ok();
    (handle, protected)
}

pub(crate) fn attach_editor_with(ui: &JadawelEditor, updates: UpdateInjection) -> Rc<UpdateHandle> {
    let UpdateInjection {
        config,
        installed,
        backend,
        on_exit,
    } = updates;
    attach(
        ui,
        config,
        installed,
        on_exit,
        move |config, installed, host| Ok(backend(config, installed, host)),
    )
    .expect("injected driver is infallible")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn an_update_waits_for_a_print_job_and_closes_an_idle_print_window() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = JadawelEditor::new().unwrap();
        let state = ui.global::<crate::PrintState>();
        let weak = ui.as_weak();
        state.on_close(move || {
            let ui = weak.unwrap();
            ui.global::<crate::PrintState>().set_open(false);
        });
        state.set_open(true);
        state.set_printing(true);
        assert!(ui.is_printing());
        state.set_printing(false);
        state.set_saving(true);
        assert!(ui.is_printing());
        state.set_saving(false);
        assert!(!ui.is_printing());
        assert!(ui.settle());
        assert!(!state.get_open(), "the question would be under it");
    }

    #[test]
    fn release_pub_decodes_to_valid_ed25519_key_and_builds_require_valid_config() {
        assert_eq!(RELEASE_PUB_HEX.trim().len(), 64);
        assert_eq!(
            RELEASE_PUB_HEX.trim(),
            "c8e033d20fcd6e970f4af43d296ac9afdf0cff42c196aca0972d08ca127aa9bc"
        );
        let key_bytes = parse_release_public_key(RELEASE_PUB_HEX)
            .expect("packaging/release.pub must decode to a valid 32-byte Ed25519 key");
        let verifying_key = verifying_key_from_bytes(&key_bytes)
            .expect("decoded bytes must form a valid Ed25519 VerifyingKey");
        assert_eq!(verifying_key.as_bytes(), &key_bytes);

        let cfg = build_update_config("0.1.7", RELEASE_PUB_HEX)
            .expect("UpdateConfig::for_github_repo must succeed");
        assert_eq!(cfg.app_name, "Jadawel");
        assert_eq!(cfg.app_name_ar, "جداول");
        assert_eq!(cfg.verifying_key, key_bytes);
        assert_eq!(cfg.authenticode_policy, AuthenticodePolicy::RequireValid);
        assert_eq!(
            cfg.feed_url,
            "https://github.com/Hamza-Labs-Core/Jadawel/releases/latest/download/release.json"
        );
        assert!(cfg
            .log_file
            .as_ref()
            .is_some_and(|p| p.ends_with("update.log")));
    }

    #[test]
    fn invalid_release_pub_hex_is_rejected() {
        assert!(parse_release_public_key("not-hex").is_err());
        assert!(parse_release_public_key("abcd").is_err());
    }

    #[test]
    fn path_containment_handles_nested_nonexistent_and_traversal_paths() {
        let base = std::env::temp_dir().join(format!("jadawel-containment-{}", std::process::id()));
        let install = base.join("Jadawel");
        let sibling = base.join("JadawelOther");
        let _ = std::fs::create_dir_all(&install);
        let _ = std::fs::create_dir_all(&sibling);

        assert!(is_path_inside_dir(&install.join("book.xlsx"), &install));
        assert!(is_path_inside_dir(
            &install.join("sub").join("deep").join("book.xlsx"),
            &install
        ));
        assert!(is_path_inside_dir(
            &sibling.join("..").join("Jadawel").join("book.xlsx"),
            &install
        ));
        assert!(!is_path_inside_dir(&sibling.join("book.xlsx"), &install));
        assert!(!is_path_inside_dir(
            &install.join("..").join("JadawelOther").join("book.xlsx"),
            &install
        ));

        let docs = default_documents_dir(std::slice::from_ref(&install));
        assert!(docs.is_absolute());
        assert!(!is_path_inside_dir(&docs, &install));

        let _ = std::fs::remove_dir_all(&base);
    }

    fn make_dir_link(link: &Path, target: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link)
        }
        #[cfg(windows)]
        {
            let output = maktab_kit::update::command_without_console("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &link.to_string_lossy(),
                    &target.to_string_lossy(),
                ])
                .output()?;
            if output.status.success() {
                Ok(())
            } else {
                Err(std::io::Error::other(
                    String::from_utf8_lossy(&output.stderr).into_owned(),
                ))
            }
        }
    }

    fn remove_dir_link(link: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::fs::remove_file(link)
        }
        #[cfg(windows)]
        {
            std::fs::remove_dir(link)
        }
    }

    fn make_file_symlink(link: &Path, target: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link)
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link)
        }
    }

    fn write_managed_install(install: &std::path::Path) {
        use maktab_kit::update::owned_tree::{write_manifest, DEFAULT_MAX_MANIFEST_BYTES};
        std::fs::write(install.join("Jadawel.exe"), b"bin").unwrap();
        std::fs::write(install.join("Jadawel.ico"), b"icon").unwrap();
        std::fs::write(install.join("uninstall.exe"), b"uninst").unwrap();
        write_manifest(install, DEFAULT_MAX_MANIFEST_BYTES).unwrap();
    }

    #[test]
    fn install_dir_scan_detects_nested_workbooks_and_fails_closed() {
        let base = std::env::temp_dir().join(format!("jadawel-scan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let missing = base.join("does-not-exist");
        assert_eq!(
            scan_install_dir_for_workbooks(&missing),
            InstallDirSafety::Clean
        );

        let install = base.join("Install");
        std::fs::create_dir_all(&install).unwrap();
        write_managed_install(&install);
        assert_eq!(
            scan_install_dir_for_workbooks(&install),
            InstallDirSafety::Clean
        );

        // Nested spreadsheet files across all supported extensions (case-insensitive).
        let nested = install.join("sub").join("deep");
        std::fs::create_dir_all(&nested).unwrap();
        for name in [
            "a.xlsx", "b.XLS", "c.XlSm", "d.xlsb", "e.CSV", "f.tsv", "g.OdS",
        ] {
            let p = nested.join(name);
            std::fs::write(&p, b"sheet").unwrap();
            match scan_install_dir_for_workbooks(&install) {
                InstallDirSafety::ContainsUserFiles(paths) => {
                    assert!(
                        paths.iter().any(|found| found == &p),
                        "expected {p:?} in {paths:?}"
                    );
                }
                other => panic!("expected ContainsUserFiles for {name}, got {other:?}"),
            }
            std::fs::remove_file(&p).unwrap();
        }
        assert_eq!(
            scan_install_dir_for_workbooks(&install),
            InstallDirSafety::Clean
        );

        // Depth cap (MAX_INSTALL_SCAN_DEPTH = 16) MUST fail closed with Incomplete (never Clean!).
        let mut too_deep = install.join("depth_root");
        for i in 0..=maktab_kit::update::MAX_INSTALL_SCAN_DEPTH {
            too_deep = too_deep.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&too_deep).unwrap();
        assert!(matches!(
            scan_install_dir_for_workbooks(&install),
            InstallDirSafety::Incomplete(_)
        ));
        std::fs::remove_dir_all(install.join("depth_root")).unwrap();

        // Non-directory install path MUST fail closed with Incomplete (never Clean!).
        let file_as_dir = base.join("not-a-dir.bin");
        std::fs::write(&file_as_dir, b"binary").unwrap();
        assert!(matches!(
            scan_install_dir_for_workbooks(&file_as_dir),
            InstallDirSafety::Incomplete(_)
        ));

        // On Unix (when non-root), unreadable subdir MUST fail closed with Incomplete.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = install.join("locked");
            std::fs::create_dir_all(&locked).unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            let unreadable = std::fs::read_dir(&locked).is_err();
            let scan = scan_install_dir_for_workbooks(&install);
            let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755));
            if unreadable {
                assert!(matches!(scan, InstallDirSafety::Incomplete(_)));
            }
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn install_dir_scan_rejects_root_and_nested_non_workbook_symlinks() {
        let base =
            std::env::temp_dir().join(format!("jadawel-scan-symlink-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let install = base.join("Install");
        let outside = base.join("Outside");
        std::fs::create_dir_all(install.join("nested")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        write_managed_install(&install);
        std::fs::write(outside.join("helper.bin"), b"non-workbook").unwrap();

        // 1. Root symlink / junction (bare, trailing separator, and trailing `.`) MUST fail closed
        //    with Incomplete — even when the target directory is clean.
        let root_link = base.join("InstallLink");
        make_dir_link(&root_link, &install).expect("create root dir link");
        assert!(
            matches!(
                scan_install_dir_for_workbooks(&root_link),
                InstallDirSafety::Incomplete(_)
            ),
            "root symlink/junction must return Incomplete"
        );
        let with_trailing_sep = PathBuf::from(format!(
            "{}{}",
            root_link.display(),
            std::path::MAIN_SEPARATOR
        ));
        assert!(
            matches!(
                scan_install_dir_for_workbooks(&with_trailing_sep),
                InstallDirSafety::Incomplete(_)
            ),
            "root symlink/junction with trailing separator must return Incomplete"
        );
        let with_trailing_dot = root_link.join(".");
        assert!(
            matches!(
                scan_install_dir_for_workbooks(&with_trailing_dot),
                InstallDirSafety::Incomplete(_)
            ),
            "root symlink/junction with trailing /. must return Incomplete"
        );

        let blocked = ensure_install_dirs_safe(&[install.clone(), with_trailing_dot])
            .expect_err("a linked installation folder is refused");
        assert!(is_install_dir_blocked_error(&blocked));

        // 2. Nested non-workbook directory symlink / junction inside a clean install_dir MUST
        //    fail closed with Incomplete.
        let nested_dir_link = install.join("nested").join("helper_dir");
        make_dir_link(&nested_dir_link, &outside).expect("create nested non-workbook dir link");
        assert!(
            matches!(
                scan_install_dir_for_workbooks(&install),
                InstallDirSafety::Incomplete(_)
            ),
            "nested non-workbook directory symlink/junction must return Incomplete"
        );
        assert!(!unsafe_install_root(&install));
        remove_dir_link(&nested_dir_link).expect("remove nested dir link");
        assert_eq!(
            scan_install_dir_for_workbooks(&install),
            InstallDirSafety::Clean
        );

        // 3. Nested non-workbook file symlink (always runs on Unix; runs on Windows when
        //    symlink privileges / Developer Mode allow).
        let nested_file_link = install.join("nested").join("helper.bin");
        if make_file_symlink(&nested_file_link, &outside.join("helper.bin")).is_ok() {
            assert!(
                matches!(
                    scan_install_dir_for_workbooks(&install),
                    InstallDirSafety::Incomplete(_)
                ),
                "nested non-workbook file symlink must return Incomplete"
            );
            std::fs::remove_file(&nested_file_link).unwrap();
            assert_eq!(
                scan_install_dir_for_workbooks(&install),
                InstallDirSafety::Clean
            );
        }

        let _ = remove_dir_link(&root_link);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn install_guard_preserves_workbooks_and_rejects_invalid_roots() {
        let base =
            std::env::temp_dir().join(format!("jadawel-prod-handoff-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let install = base.join("Install");
        std::fs::create_dir_all(install.join("nested")).unwrap();
        write_managed_install(&install);
        assert!(!unsafe_install_root(&install));
        std::fs::write(install.join("nested").join("budget.XLSX"), b"sheet").unwrap();
        assert!(!unsafe_install_root(&install));
        std::fs::write(install.join("Jadawel.exe"), b"modified").unwrap();
        assert!(!unsafe_install_root(&install));

        assert!(ensure_install_dirs_safe(std::slice::from_ref(&install)).is_ok());

        let file_install = base.join("not-a-dir");
        std::fs::write(&file_install, b"x").unwrap();
        let err = ensure_install_dirs_safe(&[install.clone(), file_install])
            .expect_err("a file cannot be the installation root");
        assert!(is_install_dir_blocked_error(&err));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn path_containment_rejects_symlinks_in_and_out_and_preserves_os_dotdot_order() {
        let base = std::env::temp_dir().join(format!(
            "jadawel-symlink-containment-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let install = base.join("Install");
        let install_sub = install.join("sub");
        let outside = base.join("Outside");
        let outside_sub = outside.join("sub");
        std::fs::create_dir_all(&install_sub).unwrap();
        std::fs::create_dir_all(&outside_sub).unwrap();

        let outside_real = outside.join("real.xlsx");
        let install_real = install.join("real.xlsx");
        std::fs::write(&outside_real, b"outside").unwrap();
        std::fs::write(&install_real, b"inside").unwrap();

        // 1. Directory link OUTSIDE install_dir pointing INSIDE install_dir/sub:
        //    - direct child is inside install_dir (rejected)
        //    - `outside/dir_in/../escape_in.xlsx` resolves through `dir_in` -> `install_dir/sub/..`
        //      = `install_dir/escape_in.xlsx` (MUST be rejected!)
        let outside_dir_in = outside.join("dir_in");
        make_dir_link(&outside_dir_in, &install_sub).expect("create outside->inside dir link");
        assert!(is_path_inside_dir(&outside_dir_in, &install));
        assert!(is_path_inside_dir(
            &outside_dir_in.join("book.xlsx"),
            &install
        ));
        assert!(
            is_path_inside_dir(&outside_dir_in.join("..").join("escape_in.xlsx"), &install),
            "outside/dir_in/../escape_in.xlsx resolves inside install_dir and must be rejected"
        );

        // 2. Directory link INSIDE install_dir pointing OUTSIDE to outside/sub:
        //    - the link path itself lives inside install_dir (rejected by parent check!)
        //    - On Windows, Win32 APIs collapse `..` lexically before traversing junctions/symlinks,
        //      so `Install\dir_out\..\sibling.xlsx` resolves to `Install\sibling.xlsx` (true).
        //    - On Unix, POSIX traverses `dir_out` -> `outside/sub` before `..` ->
        //      `outside/sibling.xlsx` (false).
        let install_dir_out = install.join("dir_out");
        make_dir_link(&install_dir_out, &outside_sub).expect("create inside->outside dir link");
        assert!(
            is_path_inside_dir(&install_dir_out, &install),
            "link inside install_dir pointing outside must be rejected"
        );
        #[cfg(windows)]
        assert!(
            is_path_inside_dir(&install_dir_out.join("..").join("sibling.xlsx"), &install),
            "on Windows, Win32 lexical ..-collapse maps Install\\dir_out\\..\\sibling.xlsx inside install_dir"
        );
        #[cfg(not(windows))]
        assert!(
            !is_path_inside_dir(&install_dir_out.join("..").join("sibling.xlsx"), &install),
            "on Unix, install/dir_out/../sibling.xlsx resolves through dir_out to outside/sibling.xlsx"
        );

        // 3. File symlinks (always run on Unix; run on Windows when privilege/DevMode allows).
        let file_link_inside_to_outside = install.join("link_out.xlsx");
        let file_link_outside_to_inside = outside.join("link_in.xlsx");
        let dangling_outside_to_inside = outside.join("dangling_in.xlsx");

        if make_file_symlink(&file_link_inside_to_outside, &outside_real).is_ok() {
            assert!(
                is_path_inside_dir(&file_link_inside_to_outside, &install),
                "file symlink inside install_dir pointing outside must be rejected"
            );
            make_file_symlink(&file_link_outside_to_inside, &install_real)
                .expect("create outside->inside file symlink");
            assert!(
                is_path_inside_dir(&file_link_outside_to_inside, &install),
                "file symlink outside install_dir pointing inside must be rejected"
            );
            make_file_symlink(&dangling_outside_to_inside, &install.join("future.xlsx"))
                .expect("create dangling outside->inside file symlink");
            assert!(
                is_path_inside_dir(&dangling_outside_to_inside, &install),
                "dangling file symlink outside install_dir pointing inside must be rejected"
            );
        }

        // Remove directory links before recursive cleanup.
        let _ = remove_dir_link(&outside_dir_in);
        let _ = remove_dir_link(&install_dir_out);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn install_dir_scan_blocks_v092_spreadsheet_template_extensions() {
        let base = std::env::temp_dir().join(format!("jadawel-v092-exts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let install = base.join("Install");
        std::fs::create_dir_all(&install).unwrap();

        for ext in ["xltx", "xltm", "xlt", "ots"] {
            let file = install.join(format!("template.{ext}"));
            std::fs::write(&file, b"sheet-template").unwrap();
            match scan_install_dir_for_workbooks(&install) {
                InstallDirSafety::ContainsUserFiles(paths) => {
                    assert!(
                        paths.iter().any(|p| p == &file),
                        "expected {file:?} in ContainsUserFiles, got {paths:?}"
                    );
                }
                other => {
                    panic!(
                        "expected ContainsUserFiles for .{ext} file in install_dir, got {other:?}"
                    );
                }
            }
            std::fs::remove_file(&file).unwrap();
        }

        assert_eq!(
            scan_install_dir_for_workbooks(&install),
            InstallDirSafety::Clean
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
