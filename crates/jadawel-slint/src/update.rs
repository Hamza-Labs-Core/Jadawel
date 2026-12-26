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
    awake, clock, decode_hex, path_is_inside_dir,
    peers::{self, Answer, Handoff, Initiator, Progress, Request, Stopped, Watch},
    random_sample, recover_interrupted_install, scan_install_dir_safety, verifying_key_from_bytes,
    AuthenticodePolicy, Gate, InstallDirSafety, Lang, Recheck, StagedUpdate, StatusState,
    TransferCause, TransferError, UpdateConfig, UpdateError, Updater, INSTALL_MARKER,
    RECHECK_JITTER, RECHECK_TICK,
};
use slint::ComponentHandle;
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

/// Committed Ed25519 public verification key for `Hamza-Labs-Core/Jadawel` releases.
pub const RELEASE_PUB_HEX: &str = include_str!("../../../packaging/release.pub");

/// GitHub repository slug hosting signed `release.json` feeds and installers.
pub const GITHUB_REPO: &str = "Hamza-Labs-Core/Jadawel";

/// How often an update that waits for a print job looks again.
const PRINTING_TICK: Duration = Duration::from_millis(250);

/// Whether an update check was requested explicitly by the user or triggered
/// quietly by the background scheduler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckKind {
    Manual,
    Background,
}

/// Action to take after a manual check request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManualCheckAction {
    /// Start a new background worker thread for a manual check.
    StartWorker,
    /// An existing quiet background check was promoted to manual; signal its
    /// `asked` flag without spawning a duplicate worker or download.
    PromotedExisting,
    /// A manual check is already in flight; ignore duplicate trigger.
    AlreadyInFlight,
    /// A verified update is already staged (e.g., recovering from `Blocked` or
    /// re-showing a dismissed `Available` banner); keep/restore `Available`
    /// without auto-installing or starting a redundant worker.
    RestoredAvailable,
    /// Rejected because an installation handoff is currently in progress.
    RejectedInstalling,
}

/// Outcome of requesting an install handoff for the currently staged update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoffDecision {
    /// Safe to hand off the staged update to the platform installer.
    Proceed(StagedUpdate),
    /// The installation folder is not a safe update destination.
    BlockedInstallDir,
    /// A check or install handoff is already in progress.
    Busy,
    /// No verified staged update is currently available.
    NoStagedUpdate,
}

/// Pure UI projection applied to `UpdateBanner` and the installation freeze
/// guard on `JadawelEditor`.
#[derive(Clone, Debug, PartialEq)]
pub struct BannerView {
    pub phase: UpdatePhase,
    pub message: String,
    pub version: String,
    pub busy: bool,
    /// The window takes no edits.
    pub installing: bool,
    /// The user can still call the installation off.
    pub cancellable: bool,
}

impl BannerView {
    fn hidden(installing: bool) -> Self {
        Self {
            phase: UpdatePhase::Idle,
            message: String::new(),
            version: String::new(),
            busy: installing,
            installing,
            cancellable: false,
        }
    }
}

/// Injectable backend for network update checks/downloads and the installation.
///
/// Production code uses [`maktab_kit::update::Updater`] and
/// [`Initiator::install`]. Integration tests replace the network and the
/// installer, and keep the Kit's agreement between the windows.
pub trait UpdateBackend: Send + Sync + 'static {
    /// Checks the signed feed and downloads/verifies any newer release,
    /// honoring `asked` (manual promotion) and `cancelled` (cooperative cancel),
    /// and invoking `on_downloading` when transitioning from feed verification
    /// to payload download.
    fn check_and_stage(
        &self,
        config: &UpdateConfig,
        asked: &AtomicBool,
        cancelled: &AtomicBool,
        on_downloading: &(dyn Fn() + Send + Sync),
    ) -> Result<Option<StagedUpdate>, TransferError>;

    /// Installs `staged` once every window agreed. Runs on a worker thread.
    fn install(
        &self,
        initiator: &Initiator,
        config: &UpdateConfig,
        staged: &StagedUpdate,
        lang: Lang,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Handoff<()>, Stopped>;

    /// Returns `true` when [`Self::install`] replaces the installation folder
    /// itself (Unix), instead of starting a setup that waits for this process
    /// to exit (Windows).
    fn replaces_in_place(&self) -> bool {
        false
    }
}

struct ProductionUpdateBackend;

impl UpdateBackend for ProductionUpdateBackend {
    fn check_and_stage(
        &self,
        config: &UpdateConfig,
        asked: &AtomicBool,
        cancelled: &AtomicBool,
        on_downloading: &(dyn Fn() + Send + Sync),
    ) -> Result<Option<StagedUpdate>, TransferError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(TransferError {
                error: UpdateError::Cancelled,
                cause: TransferCause::Stalled,
            });
        }
        let updater = Updater::new(config.clone());
        updater.cleanup_stale();
        let Some(update) = updater.check_for_update()? else {
            return Ok(None);
        };
        if cancelled.load(Ordering::Acquire) {
            return Err(TransferError {
                error: UpdateError::Cancelled,
                cause: TransferCause::Stalled,
            });
        }
        on_downloading();
        updater
            .download_update_with_cancel(&update, asked, cancelled)
            .map(Some)
    }

    fn install(
        &self,
        initiator: &Initiator,
        config: &UpdateConfig,
        staged: &StagedUpdate,
        lang: Lang,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Handoff<()>, Stopped> {
        let installed = current_exe_is_installed(&config.install_dir);
        let folders = protected_install_dirs(&config.install_dir, installed);
        initiator.install(staged, lang, Path::new("jadawel"), cancel, progress, || {
            ensure_install_dirs_safe(&folders)
        })
    }

    fn replaces_in_place(&self) -> bool {
        cfg!(not(windows))
    }
}

/// Setup keeps the files of the user. Never hand it a linked folder.
fn ensure_install_dirs_safe(folders: &[PathBuf]) -> Result<(), UpdateError> {
    if folders.iter().any(|dir| unsafe_install_root(dir)) {
        return Err(install_dir_blocked_error("invalid installation folder"));
    }
    Ok(())
}

/// The updater of a window that a test opens: its own backend instead of the
/// network and the installer, and what to do when the window closes for an update.
pub struct UpdateInjection {
    pub config: UpdateConfig,
    pub installed: bool,
    pub backend: Arc<dyn UpdateBackend>,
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

/// Maps `maktab_kit::update::StatusState` to the Slint `UpdatePhase` enum.
pub fn status_to_phase(status: &StatusState) -> UpdatePhase {
    match status {
        StatusState::Idle => UpdatePhase::Idle,
        StatusState::Checking => UpdatePhase::Checking,
        StatusState::Downloading => UpdatePhase::Downloading,
        StatusState::Latest => UpdatePhase::Latest,
        StatusState::Available(_) => UpdatePhase::Available,
        StatusState::Paused => UpdatePhase::Paused,
        StatusState::Blocked => UpdatePhase::Blocked,
        StatusState::Waiting(_) => UpdatePhase::Waiting,
        StatusState::Closing => UpdatePhase::Closing,
        StatusState::RelaunchFailed => UpdatePhase::RelaunchFailed,
        StatusState::Failed(_) => UpdatePhase::Failed,
    }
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

/// Pure, deterministic state machine for in-app update checks, background
/// scheduling, the progress of an installation, and bilingual banner
/// formatting.
#[derive(Debug)]
pub struct UpdateModel {
    config: UpdateConfig,
    recheck: Recheck,
    status: StatusState,
    staged: Option<StagedUpdate>,
    in_flight: Option<CheckKind>,
    downloading: bool,
    installing: bool,
    replaced_in_place: bool,
    dismissed: bool,
    dismissed_version: Option<String>,
    installed: bool,
    startup_check_pending: bool,
    lang: Lang,
    last_error: Option<UpdateError>,
    /// Why the last installation did not happen, while the banner says so.
    stopped: Option<Stopped>,
    /// What the installation waits for. `None` until the Kit says.
    progress: Option<Progress>,
    /// The window agreed to close: it takes no edits.
    frozen: bool,
}

impl UpdateModel {
    /// Creates a new [`UpdateModel`] in the idle state.
    pub fn new(config: UpdateConfig, installed: bool, lang: Lang) -> Self {
        Self {
            config,
            recheck: Recheck::new(),
            status: StatusState::Idle,
            staged: None,
            in_flight: None,
            downloading: false,
            installing: false,
            replaced_in_place: false,
            dismissed: false,
            dismissed_version: None,
            installed,
            startup_check_pending: installed,
            lang,
            last_error: None,
            stopped: None,
            progress: None,
            frozen: false,
        }
    }

    /// Returns the active [`UpdateConfig`].
    pub fn config(&self) -> &UpdateConfig {
        &self.config
    }

    /// Returns the current [`StatusState`].
    pub fn status(&self) -> &StatusState {
        &self.status
    }

    /// Returns the currently staged verified update, if any.
    pub fn staged(&self) -> Option<&StagedUpdate> {
        self.staged.as_ref()
    }

    /// Returns whether an update check is currently in flight.
    pub fn in_flight(&self) -> Option<CheckKind> {
        self.in_flight
    }

    /// Returns whether an installation handoff is currently in progress.
    pub fn is_installing(&self) -> bool {
        self.installing
    }

    /// Returns whether this process's installation directory was already
    /// replaced in place (Unix/macOS archive swap), superseding this process.
    pub fn is_replaced_in_place(&self) -> bool {
        self.replaced_in_place
    }

    /// Returns the planned timestamp of the next scheduled background check, if any.
    pub fn next_check_at(&self) -> Option<Duration> {
        self.recheck.next_check()
    }

    /// Returns whether the last installation was stopped with its update still ready.
    pub fn is_blocked_with_staged(&self) -> bool {
        self.status == StatusState::Blocked && self.staged.is_some()
    }

    /// Updates the display language and re-localizes any active error message.
    pub fn set_lang(&mut self, lang: Lang) {
        if self.lang == lang {
            return;
        }
        self.lang = lang;
        if matches!(self.status, StatusState::Failed(_)) {
            if let Some(err) = &self.last_error {
                self.status = StatusState::Failed(err.message(lang));
            }
        }
    }

    /// Projects the current state into `UpdateBanner` properties and the
    /// installation freeze flag.
    pub fn banner_view(&self) -> BannerView {
        // This window agreed to another one's update, and closes with it.
        if self.frozen && !self.installing {
            return BannerView {
                phase: UpdatePhase::Closing,
                message: match self.lang {
                    Lang::En => {
                        "Another Jadawel window is updating the app. This window will close, then its workbook comes back."
                    }
                    Lang::Ar => {
                        "تُحدّث نافذة أخرى تطبيق «جداول». ستُغلق هذه النافذة ثم يعود مصنفها."
                    }
                }
                .to_owned(),
                version: String::new(),
                busy: true,
                installing: true,
                cancellable: false,
            };
        }
        if self.dismissed || self.status == StatusState::Idle {
            return BannerView::hidden(self.frozen);
        }
        if self.replaced_in_place && self.status == StatusState::RelaunchFailed {
            return BannerView {
                phase: UpdatePhase::Latest,
                message: format_manual_reopen_after_update(self.lang),
                version: String::new(),
                busy: false,
                installing: false,
                cancellable: false,
            };
        }
        let version = match &self.status {
            StatusState::Available(v) => v.clone(),
            _ => String::new(),
        };
        let busy = self.installing
            || self.in_flight == Some(CheckKind::Manual)
            || matches!(
                self.status,
                StatusState::Checking
                    | StatusState::Downloading
                    | StatusState::Waiting(_)
                    | StatusState::Closing
            );
        let message = match (&self.status, &self.stopped) {
            (StatusState::Closing, _) => match (self.progress, self.lang) {
                (Some(progress), lang) => progress.message(&self.config, lang),
                (None, Lang::En) => "Getting ready to update…".to_owned(),
                (None, Lang::Ar) => "جارٍ الاستعداد للتحديث…".to_owned(),
            },
            (StatusState::Blocked, Some(stopped)) => stopped.message(&self.config, self.lang),
            (StatusState::Blocked, None) => match self.lang {
                Lang::En => "The update stopped because the installation folder has changed. Move your own files out of it, or install Jadawel again.",
                Lang::Ar => "توقّف التحديث لأن مجلد التثبيت تغيّر. انقل ملفاتك منه، أو ثبّت جداول من جديد.",
            }
            .to_owned(),
            _ => self.config.format_status(&self.status, self.lang),
        };
        let cancellable = self.can_cancel_install();
        BannerView {
            phase: if cancellable {
                UpdatePhase::Waiting
            } else {
                status_to_phase(&self.status)
            },
            message,
            version,
            busy,
            installing: self.frozen,
            cancellable,
        }
    }

    /// Whether the installation in progress still waits for the windows.
    pub fn can_cancel_install(&self) -> bool {
        self.installing && self.progress != Some(Progress::Installing)
    }

    /// Records what the installation waits for now.
    pub fn install_progress(&mut self, progress: Progress) {
        if self.installing {
            self.progress = Some(progress);
        }
    }

    /// Whether this window agreed to close for an update.
    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// Stops or allows edits, for the update of this window or of another.
    pub fn set_frozen(&mut self, frozen: bool) {
        self.frozen = frozen;
    }

    /// Handles an explicit user request to check for updates (from the command
    /// palette, menu, or retry after error).
    ///
    /// - Always rejects while installation handoff is in progress (`installing` / `Closing`).
    /// - Never auto-installs: if a verified update is already staged and the state is
    ///   `Blocked`, `Available`, or `Idle`, restores/keeps `Available` and requires an
    ///   explicit **Update now** click.
    pub fn request_manual_check(&mut self, now: Duration) -> ManualCheckAction {
        if self.installing || self.frozen || self.replaced_in_place {
            tracing::warn!(
                replaced_in_place = self.replaced_in_place,
                "rejecting manual update check while installation handoff is in progress or superseded"
            );
            return ManualCheckAction::RejectedInstalling;
        }

        self.dismissed = false;
        self.dismissed_version = None;
        self.stopped = None;
        self.startup_check_pending = false;
        self.recheck.record_manual(now);

        match self.in_flight {
            Some(CheckKind::Manual) => {
                tracing::debug!("ignoring duplicate manual update check while already in flight");
                ManualCheckAction::AlreadyInFlight
            }
            Some(CheckKind::Background) => {
                tracing::info!("promoting in-flight background update check to manual");
                self.in_flight = Some(CheckKind::Manual);
                self.last_error = None;
                self.status = if self.downloading {
                    StatusState::Downloading
                } else {
                    StatusState::Checking
                };
                ManualCheckAction::PromotedExisting
            }
            None => {
                if let Some(staged) = &self.staged {
                    if matches!(
                        self.status,
                        StatusState::Blocked | StatusState::Available(_) | StatusState::Idle
                    ) {
                        let version = staged.version.clone();
                        tracing::info!(
                            version = %version,
                            prev_status = ?self.status,
                            "restoring Available banner for already-staged update without auto-installing"
                        );
                        self.last_error = None;
                        self.status = StatusState::Available(version);
                        return ManualCheckAction::RestoredAvailable;
                    }
                }
                self.in_flight = Some(CheckKind::Manual);
                self.downloading = false;
                self.last_error = None;
                self.status = StatusState::Checking;
                ManualCheckAction::StartWorker
            }
        }
    }

    /// Evaluates whether a quiet background check is due and permitted at `(now, awake_now)`.
    pub fn request_background_check(&mut self, now: Duration, awake_now: Duration) -> bool {
        if self.installing || self.frozen || self.replaced_in_place {
            return false;
        }
        let is_due = self.recheck.due(now, awake_now)
            || (self.startup_check_pending && self.recheck.next_check().is_none());
        if !is_due {
            return false;
        }
        let gate = Gate {
            installed: self.installed,
            staged: self.staged.is_some(),
            busy: self.in_flight.is_some()
                || self.installing
                || self.status == StatusState::Closing,
            blocked: matches!(
                self.status,
                StatusState::Blocked
                    | StatusState::Paused
                    | StatusState::RelaunchFailed
                    | StatusState::Failed(_)
            ),
        };
        match self.recheck.allow_background(now, gate) {
            Ok(()) => {
                self.startup_check_pending = false;
                self.in_flight = Some(CheckKind::Background);
                self.downloading = false;
                true
            }
            Err(skip) => {
                tracing::debug!(?skip, "skipping background update check");
                false
            }
        }
    }

    /// Marks the active check as downloading a verified release payload.
    pub fn mark_downloading(&mut self) {
        if self.installing || self.replaced_in_place {
            return;
        }
        self.downloading = true;
        if self.in_flight == Some(CheckKind::Manual) {
            self.status = StatusState::Downloading;
        }
    }

    /// Completes an in-flight check and schedules the next background recheck.
    pub fn finish_check(
        &mut self,
        now: Duration,
        sample: u64,
        result: Result<Option<StagedUpdate>, TransferError>,
    ) {
        let kind = self.in_flight.take().unwrap_or(CheckKind::Manual);
        self.downloading = false;
        self.startup_check_pending = false;
        if self.installing || self.replaced_in_place {
            tracing::debug!(
                "discarding late check completion while installation is in progress or superseded"
            );
            return;
        }

        match result {
            Ok(Some(staged)) => {
                self.recheck.plan(now, TransferCause::Settled, sample);
                let version = staged.version.clone();
                let already_dismissed = kind == CheckKind::Background
                    && self.dismissed_version.as_deref() == Some(version.as_str());
                self.staged = Some(staged);
                self.last_error = None;
                self.status = StatusState::Available(version);
                self.dismissed = already_dismissed;
            }
            Ok(None) => {
                self.recheck.plan(now, TransferCause::Settled, sample);
                self.staged = None;
                self.last_error = None;
                self.dismissed_version = None;
                match kind {
                    CheckKind::Manual => {
                        self.dismissed = false;
                        self.status = StatusState::Latest;
                    }
                    CheckKind::Background => {
                        self.dismissed = false;
                        self.status = StatusState::Idle;
                    }
                }
            }
            Err(transfer_err) => {
                if transfer_err.error == UpdateError::Cancelled {
                    tracing::info!(?kind, "update check cancelled cooperatively");
                    if self.installed {
                        self.recheck
                            .plan(now, TransferCause::Settled, RECHECK_JITTER.as_secs());
                    }
                    self.last_error = None;
                    if matches!(
                        self.status,
                        StatusState::Checking | StatusState::Downloading
                    ) {
                        self.status = StatusState::Idle;
                    }
                    return;
                }
                self.recheck.plan(now, transfer_err.cause, sample);
                if transfer_err.error == UpdateError::BackgroundPaused {
                    self.last_error = None;
                    self.dismissed = false;
                    self.status = StatusState::Paused;
                    return;
                }
                match kind {
                    CheckKind::Manual => {
                        self.dismissed = false;
                        self.status = StatusState::Failed(transfer_err.error.message(self.lang));
                        self.last_error = Some(transfer_err.error);
                    }
                    CheckKind::Background => {
                        // Stay completely silent when offline or unreachable on background checks.
                        self.last_error = None;
                        self.dismissed = false;
                        self.status = StatusState::Idle;
                    }
                }
            }
        }
    }

    /// Attempts to begin installing the staged update. Unsaved work is no
    /// reason to refuse: every window asks about its own.
    pub fn begin_handoff(&mut self, install_dir_unsafe: bool) -> HandoffDecision {
        if self.replaced_in_place {
            return HandoffDecision::NoStagedUpdate;
        }
        if self.in_flight.is_some() || self.installing || self.status == StatusState::Closing {
            return HandoffDecision::Busy;
        }
        let Some(staged) = self.staged.clone() else {
            return HandoffDecision::NoStagedUpdate;
        };
        self.dismissed = false;
        self.last_error = None;
        self.stopped = None;
        if install_dir_unsafe {
            self.status = StatusState::Blocked;
            return HandoffDecision::BlockedInstallDir;
        }
        self.installing = true;
        self.progress = None;
        self.status = StatusState::Closing;
        HandoffDecision::Proceed(staged)
    }

    /// The update did not happen and this window stays open.
    pub fn install_stopped(&mut self, stopped: Stopped, replaced_in_place: bool) {
        match stopped {
            Stopped::Failed(error) => {
                self.handoff_failed_with_replacement(error, replaced_in_place)
            }
            // The user called it off here: offer it again.
            Stopped::Cancelled => {
                self.installing = false;
                self.frozen = false;
                self.last_error = None;
                self.stopped = None;
                self.status = match &self.staged {
                    Some(staged) => StatusState::Available(staged.version.clone()),
                    None => StatusState::Idle,
                };
            }
            other => {
                self.installing = false;
                self.frozen = false;
                self.dismissed = false;
                self.last_error = None;
                self.stopped = Some(other);
                self.status = StatusState::Blocked;
            }
        }
    }

    /// Records a pre-replacement handoff failure, unfreezing editing without
    /// losing user state or the staged update so the user can retry.
    pub fn handoff_failed(&mut self, error: UpdateError) {
        self.handoff_failed_with_replacement(error, false);
    }

    /// Records a handoff failure, distinguishing post-replacement Unix relaunch
    /// failures (`replaced_in_place == true` + `LaunchFailed`, which clear the
    /// staged update and disable further checks/retries/installs in this
    /// superseded process) from pre-replacement failures.
    pub fn handoff_failed_with_replacement(&mut self, error: UpdateError, replaced_in_place: bool) {
        self.installing = false;
        self.frozen = false;
        self.dismissed = false;
        self.stopped = None;
        if is_install_dir_blocked_error(&error) {
            self.last_error = None;
            self.status = StatusState::Blocked;
            return;
        }
        match error {
            UpdateError::LaunchFailed(_) => {
                self.last_error = None;
                if replaced_in_place {
                    self.in_flight = None;
                    self.downloading = false;
                    self.startup_check_pending = false;
                    self.staged = None;
                    self.replaced_in_place = true;
                    self.dismissed_version = None;
                }
                self.status = StatusState::RelaunchFailed;
            }
            other => {
                self.status = StatusState::Failed(other.message(self.lang));
                self.last_error = Some(other);
            }
        }
    }

    /// Hides the banner cleanly and cancels any active check when dismissed.
    /// When cancelling an active check for an installed copy, schedules a normal
    /// future background recheck so automatic checks remain active for the rest
    /// of the session.
    /// Returns `true` if dismissal succeeded (and any active worker should be
    /// signalled to cancel), or `false` if blocked by an in-progress install.
    pub fn dismiss(&mut self, now: Duration) -> bool {
        if self.installing || matches!(self.status, StatusState::Closing | StatusState::Waiting(_))
        {
            return false;
        }
        let was_in_flight = self.in_flight.take().is_some();
        self.downloading = false;
        self.stopped = None;
        self.dismissed = true;
        if was_in_flight && self.installed {
            self.recheck
                .plan(now, TransferCause::Settled, RECHECK_JITTER.as_secs());
        }
        match &self.status {
            StatusState::Available(v) => {
                self.dismissed_version = Some(v.clone());
            }
            StatusState::Blocked => {
                if let Some(staged) = &self.staged {
                    self.dismissed_version = Some(staged.version.clone());
                }
                self.status = StatusState::Idle;
                self.last_error = None;
            }
            _ => {
                self.status = StatusState::Idle;
                self.last_error = None;
            }
        }
        true
    }
}

trait UpdateHost: ComponentHandle + 'static {
    fn is_rtl(&self) -> bool;
    /// Something is on its way to the printer or to a PDF.
    fn is_printing(&self) -> bool;
    /// Closes the dialogs and enters what is being typed.
    /// `false`: something typed does not fit, the window says why and has to stay.
    fn settle(&self) -> bool;
    /// Something would be lost if the window closed now.
    fn is_dirty(&self) -> bool;
    /// The file of the window and its view, as they come back.
    fn document(&self) -> Option<peers::Document>;
    /// The changes are saved or may go: they need no recovery copy.
    fn let_work_go(&self);
    /// Shows or hides the question about unsaved changes.
    fn ask_to_save(&self, ask: bool);
    fn apply_update_banner(&self, view: &BannerView);
    fn on_check_updates_action(&self, f: impl FnMut() + 'static);
    fn on_install_update_action(&self, f: impl FnMut() + 'static);
    fn on_dismiss_update_action(&self, f: impl FnMut() + 'static);
    /// `true`: the workbook is saved, or its changes may go.
    fn on_save_answer(&self, f: impl FnMut(bool) + 'static);
    fn on_ui_rtl_changed_action(&self, f: impl FnMut(bool) + 'static);
}

impl UpdateHost for JadawelEditor {
    fn is_rtl(&self) -> bool {
        self.get_ui_rtl()
    }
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
    fn apply_update_banner(&self, view: &BannerView) {
        self.set_update_phase(view.phase);
        self.set_update_message(view.message.as_str().into());
        self.set_update_version(view.version.as_str().into());
        self.set_update_busy(view.busy);
        self.set_update_installing(view.installing);
        self.set_update_cancellable(view.cancellable);
    }
    fn on_check_updates_action(&self, f: impl FnMut() + 'static) {
        self.on_check_updates(f);
    }
    fn on_install_update_action(&self, f: impl FnMut() + 'static) {
        self.on_install_update(f);
    }
    fn on_dismiss_update_action(&self, f: impl FnMut() + 'static) {
        self.on_dismiss_update(f);
    }
    fn on_save_answer(&self, f: impl FnMut(bool) + 'static) {
        self.on_update_answer(f);
    }
    fn on_ui_rtl_changed_action(&self, f: impl FnMut(bool) + 'static) {
        self.on_ui_rtl_changed(f);
    }
}

struct UpdateState {
    model: UpdateModel,
    check_generation: u64,
    active_asked: Option<Arc<AtomicBool>>,
    active_cancel: Option<Arc<AtomicBool>>,
    install_cancel: Option<Arc<AtomicBool>>,
    shutdown: Arc<AtomicBool>,
}

impl UpdateState {
    fn sync_ui<W: UpdateHost>(&mut self, ui: &W) {
        self.model.set_lang(Lang::from_rtl(ui.is_rtl()));
        ui.apply_update_banner(&self.model.banner_view());
    }

    fn cancel_active_check(&mut self) {
        // Invalidate the current generation so any completion already queued on
        // the Slint event loop right before dismiss/cancel is rejected cleanly.
        self.check_generation = self.check_generation.wrapping_add(1);
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.active_asked = None;
    }

    fn cancel_install(&self) {
        if let Some(cancel) = &self.install_cancel {
            cancel.store(true, Ordering::SeqCst);
        }
    }

    fn mark_shutdown(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.cancel_install();
        self.cancel_active_check();
    }
}

type ExitHook<W> = Arc<dyn Fn(&W) + Send + Sync + 'static>;

struct UpdateRuntime<W: UpdateHost> {
    window: slint::Weak<W>,
    state: Arc<Mutex<UpdateState>>,
    backend: Arc<dyn UpdateBackend>,
    on_exit: ExitHook<W>,
    timer: RefCell<Option<slint::Timer>>,
    /// This window among the windows of the app. See [`Self::register`].
    watch: RefCell<Option<Watch>>,
    /// Another window's update, or ours, waits for the user to save.
    answer: RefCell<Option<Answer>>,
    /// The window closes for an update: nothing may ask or cancel any more.
    closing: Cell<bool>,
}

impl<W: UpdateHost> UpdateRuntime<W> {
    fn shutdown(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.mark_shutdown();
        }
        *self.timer.borrow_mut() = None;
        self.answer.take();
        // While closing, the Kit is still on the stack of this call.
        if !self.closing.get() {
            self.watch.take();
        }
    }

    /// Join the windows of the app, so that they update together. An
    /// installed copy does so at once, another one when it updates.
    fn register(self: &Rc<Self>) -> Option<Initiator> {
        if self.watch.borrow().is_none() {
            let config = self.state.lock().ok()?.model.config().clone();
            let runtime = Rc::downgrade(self);
            let watch = peers::watch(&config, move |request| {
                if let Some(runtime) = runtime.upgrade() {
                    runtime.requested(request);
                }
            });
            *self.watch.borrow_mut() = Some(watch);
        }
        self.watch.borrow().as_ref().map(Watch::initiator)
    }

    fn requested(self: &Rc<Self>, request: Request) {
        let Some(ui) = self.window.upgrade() else {
            // Dropping an answer refuses.
            return;
        };
        match request {
            Request::Prepare(answer) => {
                *self.answer.borrow_mut() = Some(answer);
                self.prepare();
            }
            Request::Release => {
                tracing::info!("the update was called off; this window stays open");
                self.answer.take();
                ui.ask_to_save(false);
                self.freeze(&ui, false);
            }
            Request::Close => {
                tracing::info!("closing this window for the update");
                self.closing.set(true);
                if let Ok(mut state) = self.state.lock() {
                    state.mark_shutdown();
                }
                (self.on_exit)(&ui);
            }
        }
    }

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
            slint::Timer::single_shot(PRINTING_TICK, move || {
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
    fn agree(&self, ui: &W) {
        let Some(answer) = self.answer.take() else {
            return;
        };
        let document = ui.document();
        ui.let_work_go();
        self.freeze(ui, true);
        answer.ready(document);
    }

    fn freeze(&self, ui: &W, frozen: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.model.set_frozen(frozen);
            state.sync_ui(ui);
        }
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

    fn refresh_language(&self, rtl: bool) {
        if let Ok(mut state) = self.state.try_lock() {
            let next = Lang::from_rtl(rtl);
            state.model.set_lang(next);
            if let Some(ui) = self.window.upgrade() {
                ui.apply_update_banner(&state.model.banner_view());
            }
        }
    }

    fn spawn_check(&self, kind: CheckKind) {
        let (config, check_id, asked, check_cancel, shutdown, weak_win, weak_state) = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if state.shutdown.load(Ordering::Acquire) || state.model.is_replaced_in_place() {
                return;
            }
            state.cancel_active_check();
            state.check_generation = state.check_generation.wrapping_add(1);
            let check_id = state.check_generation;
            let asked = Arc::new(AtomicBool::new(kind == CheckKind::Manual));
            let check_cancel = Arc::new(AtomicBool::new(false));
            state.active_asked = Some(asked.clone());
            state.active_cancel = Some(check_cancel.clone());
            (
                state.model.config().clone(),
                check_id,
                asked,
                check_cancel,
                state.shutdown.clone(),
                self.window.clone(),
                Arc::downgrade(&self.state),
            )
        };

        let backend = self.backend.clone();
        std::thread::spawn(move || {
            let _span = tracing::info_span!(
                "jadawel_update_check",
                kind = ?kind,
                check_id,
                version = %config.current_version
            )
            .entered();
            if shutdown.load(Ordering::Acquire) || check_cancel.load(Ordering::Acquire) {
                tracing::debug!("update check cancelled before start");
                return;
            }
            tracing::info!("checking signed release feed and staging updates");
            let weak_win_dl = weak_win.clone();
            let weak_state_dl = weak_state.clone();
            let cancel_dl = check_cancel.clone();
            let shutdown_dl = shutdown.clone();
            let on_downloading = move || {
                if shutdown_dl.load(Ordering::Acquire) || cancel_dl.load(Ordering::Acquire) {
                    return;
                }
                let weak_state_inner = weak_state_dl.clone();
                let cancel_inner = cancel_dl.clone();
                let _ = weak_win_dl.upgrade_in_event_loop(move |ui| {
                    let Some(state_arc) = weak_state_inner.upgrade() else {
                        return;
                    };
                    let Ok(mut state) = state_arc.lock() else {
                        return;
                    };
                    if state.shutdown.load(Ordering::Acquire)
                        || state.check_generation != check_id
                        || cancel_inner.load(Ordering::Acquire)
                    {
                        return;
                    }
                    state.model.mark_downloading();
                    state.sync_ui(&ui);
                });
            };
            let result = backend.check_and_stage(&config, &asked, &check_cancel, &on_downloading);

            if shutdown.load(Ordering::Acquire) || check_cancel.load(Ordering::Acquire) {
                tracing::debug!("update check discarded after shutdown or cancellation");
                return;
            }

            let now = clock();
            let sample = random_sample();
            let _ = weak_win.upgrade_in_event_loop(move |ui| {
                let Some(state_arc) = weak_state.upgrade() else {
                    return;
                };
                let Ok(mut state) = state_arc.lock() else {
                    return;
                };
                if state.shutdown.load(Ordering::Acquire)
                    || state.check_generation != check_id
                    || check_cancel.load(Ordering::Acquire)
                {
                    tracing::debug!(
                        check_id,
                        "ignoring stale or cancelled update check completion"
                    );
                    return;
                }
                state.active_asked = None;
                state.active_cancel = None;
                match &result {
                    Ok(Some(staged)) => {
                        tracing::info!(version = %staged.version, "update staged and ready");
                    }
                    Ok(None) => {
                        tracing::info!("update check completed: up to date");
                    }
                    Err(err) if err.error == UpdateError::Cancelled => {
                        tracing::info!("update check stopped on cancellation");
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err.error,
                            cause = ?err.cause,
                            "update check/stage failed"
                        );
                    }
                }
                state.model.finish_check(now, sample, result);
                state.sync_ui(&ui);
            });
        });
    }

    fn trigger_manual_check(&self) {
        let action = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if state.shutdown.load(Ordering::Acquire) || state.model.is_replaced_in_place() {
                return;
            }
            let action = state.model.request_manual_check(clock());
            match action {
                ManualCheckAction::RejectedInstalling => {
                    // Never touch banner state or spawn a worker while installing.
                    return;
                }
                ManualCheckAction::PromotedExisting => {
                    if let Some(asked) = &state.active_asked {
                        asked.store(true, Ordering::SeqCst);
                    }
                }
                ManualCheckAction::StartWorker
                | ManualCheckAction::AlreadyInFlight
                | ManualCheckAction::RestoredAvailable => {}
            }
            if let Some(ui) = self.window.upgrade() {
                state.sync_ui(&ui);
            }
            action
        };
        if action == ManualCheckAction::StartWorker {
            self.spawn_check(CheckKind::Manual);
        }
    }

    fn trigger_background_tick(&self) {
        let start = {
            let Ok(mut state) = self.state.try_lock() else {
                return;
            };
            if state.shutdown.load(Ordering::Acquire) || state.model.is_replaced_in_place() {
                return;
            }
            state.model.request_background_check(clock(), awake())
        };
        if start {
            self.spawn_check(CheckKind::Background);
        }
    }

    fn trigger_install(self: &Rc<Self>) {
        let Some(ui) = self.window.upgrade() else {
            return;
        };
        let lang = Lang::from_rtl(ui.is_rtl());
        let Some(initiator) = self.register() else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let (staged, config, shutdown) = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            // Another window is updating: this one waits for it.
            if state.shutdown.load(Ordering::Acquire) || state.model.is_frozen() {
                return;
            }
            let folders =
                protected_install_dirs(&state.model.config().install_dir, state.model.installed);
            let unsafe_dir = ensure_install_dirs_safe(&folders).is_err();
            state.model.set_lang(lang);
            let decision = state.model.begin_handoff(unsafe_dir);
            tracing::info!(?decision, "installing the update was requested");
            if decision == HandoffDecision::Busy {
                return;
            }
            state.sync_ui(&ui);
            let HandoffDecision::Proceed(staged) = decision else {
                return;
            };
            state.install_cancel = Some(cancel.clone());
            (staged, state.model.config().clone(), state.shutdown.clone())
        };
        let (weak_win, weak_state) = (self.window.clone(), Arc::downgrade(&self.state));
        let backend = self.backend.clone();
        let replaces_in_place = backend.replaces_in_place();
        let on_exit = self.on_exit.clone();

        std::thread::spawn(move || {
            let _span = tracing::info_span!(
                "jadawel_update_install",
                version = %staged.version,
                target = %staged.target
            )
            .entered();
            let mut progress = {
                let (weak_win, weak_state) = (weak_win.clone(), weak_state.clone());
                move |progress: Progress| {
                    tracing::info!(?progress, "installing the update");
                    let weak_state = weak_state.clone();
                    let _ = weak_win.upgrade_in_event_loop(move |ui| {
                        let Some(state) = weak_state.upgrade() else {
                            return;
                        };
                        if let Ok(mut state) = state.lock() {
                            state.model.install_progress(progress);
                            state.sync_ui(&ui);
                        };
                    });
                }
            };
            let outcome =
                backend.install(&initiator, &config, &staged, lang, &cancel, &mut progress);
            if let Err(stopped) = &outcome {
                tracing::warn!(
                    ?stopped,
                    "the update was not installed; this window stays open"
                );
            }
            // A window that is gone drops the handoff, which calls it off.
            let _ = weak_win.upgrade_in_event_loop(move |ui| {
                let Some(state) = weak_state.upgrade() else {
                    return;
                };
                let Ok(mut state) = state.lock() else {
                    return;
                };
                if shutdown.load(Ordering::Acquire) {
                    return;
                }
                state.install_cancel = None;
                match outcome {
                    Ok(handoff) => {
                        state.mark_shutdown();
                        drop(state);
                        handoff.accepted();
                        on_exit(&ui);
                    }
                    Err(stopped) => {
                        let replaced = replaces_in_place
                            && matches!(&stopped, Stopped::Failed(UpdateError::LaunchFailed(_)));
                        state.model.install_stopped(stopped, replaced);
                        state.sync_ui(&ui);
                    }
                }
            });
        });
    }

    fn trigger_dismiss(&self) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.model.can_cancel_install() {
            tracing::info!("the user calls the installation off");
            state.cancel_install();
            return;
        }
        if !state.model.dismiss(clock()) {
            tracing::debug!("ignoring dismiss while installation handoff is in progress");
            return;
        }
        tracing::info!("dismissing update banner and cancelling any in-flight check");
        state.cancel_active_check();
        if let Some(ui) = self.window.upgrade() {
            state.sync_ui(&ui);
        }
    }
}

impl<W: UpdateHost> Drop for UpdateRuntime<W> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Handle held by window close handlers (and tests) to cancel background checks
/// cleanly when a window closes or the handle is dropped.
pub struct UpdateHandle {
    shutdown: Box<dyn Fn()>,
}

impl UpdateHandle {
    pub fn shutdown(&self) {
        (self.shutdown)();
    }
}

impl Drop for UpdateHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn attach_host_with_backend<W: UpdateHost>(
    ui: &W,
    config: UpdateConfig,
    installed: bool,
    backend: Arc<dyn UpdateBackend>,
    on_exit: ExitHook<W>,
) -> Rc<UpdateHandle> {
    let lang = Lang::from_rtl(ui.is_rtl());
    tracing::debug!(installed, ?lang, "attached in-app updater controller");
    let shared = Rc::new(UpdateRuntime {
        window: ui.as_weak(),
        state: Arc::new(Mutex::new(UpdateState {
            model: UpdateModel::new(config, installed, lang),
            check_generation: 0,
            active_asked: None,
            active_cancel: None,
            install_cancel: None,
            shutdown: Arc::new(AtomicBool::new(false)),
        })),
        backend,
        on_exit,
        timer: RefCell::new(None),
        watch: RefCell::new(None),
        answer: RefCell::new(None),
        closing: Cell::new(false),
    });

    if let Ok(mut state) = shared.state.lock() {
        state.sync_ui(ui);
    }

    if installed {
        shared.register();
        let timer = slint::Timer::default();
        let weak_rt = Rc::downgrade(&shared);
        timer.start(slint::TimerMode::Repeated, RECHECK_TICK, move || {
            if let Some(rt) = weak_rt.upgrade() {
                rt.trigger_background_tick();
            }
        });
        *shared.timer.borrow_mut() = Some(timer);
    }

    let c = shared.clone();
    ui.on_check_updates_action(move || c.trigger_manual_check());
    let c = shared.clone();
    ui.on_install_update_action(move || c.trigger_install());
    let c = shared.clone();
    ui.on_dismiss_update_action(move || c.trigger_dismiss());
    let weak_answer = Rc::downgrade(&shared);
    ui.on_save_answer(move |agreed| {
        if let Some(rt) = weak_answer.upgrade() {
            rt.save_answered(agreed);
        }
    });
    let weak_lang = Rc::downgrade(&shared);
    ui.on_ui_rtl_changed_action(move |rtl| {
        if let Some(rt) = weak_lang.upgrade() {
            rt.refresh_language(rtl);
        }
    });

    let weak_stop = Rc::downgrade(&shared);
    Rc::new(UpdateHandle {
        shutdown: Box::new(move || {
            if let Some(rt) = weak_stop.upgrade() {
                rt.shutdown();
            }
        }),
    })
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
    if let Err(err) = recover_interrupted_install(&config.install_dir, &config.app_name) {
        tracing::warn!(error = %err, "failed to recover interrupted install backup");
    }
    let installed = current_exe_is_installed(&config.install_dir);
    let protected = protected_install_dirs(&config.install_dir, installed);
    let backend: Arc<dyn UpdateBackend> = Arc::new(ProductionUpdateBackend);
    let on_exit: ExitHook<JadawelEditor> = Arc::new(|ui: &JadawelEditor| {
        let _ = ui.hide();
        let _ = slint::quit_event_loop();
    });
    let handle = attach_host_with_backend(ui, config, installed, backend, on_exit);
    (Some(handle), protected)
}

/// Attaches the real production update controller to a [`JadawelEditor`] with
/// an injected [`UpdateBackend`] and exit hook (for single-lifecycle tests).
pub(crate) fn attach_editor_with(ui: &JadawelEditor, updates: UpdateInjection) -> Rc<UpdateHandle> {
    let UpdateInjection {
        config,
        installed,
        backend,
        on_exit,
    } = updates;
    attach_host_with_backend(ui, config, installed, backend, on_exit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_kit::update::{ReleaseAsset, RECHECK_FLOOR, RECHECK_INTERVAL};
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

    fn sample_staged(version: &str) -> StagedUpdate {
        StagedUpdate {
            version: version.to_owned(),
            target: "windows-x64".to_owned(),
            path: PathBuf::from("JadawelSetup-test.exe"),
            asset: ReleaseAsset {
                size: 1024,
                sha256: "0".repeat(64),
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
            PathBuf::from("/tmp/jadawel-install"),
            PathBuf::from("/tmp/jadawel-staging"),
        );
        cfg.authenticode_policy = AuthenticodePolicy::RequireValid;
        cfg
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
    fn manual_up_to_date_shows_bilingual_status_while_auto_stays_silent() {
        let mut auto_model = UpdateModel::new(test_config(), true, Lang::En);
        assert!(
            auto_model.request_background_check(Duration::from_secs(60), Duration::from_secs(60))
        );
        assert_eq!(auto_model.banner_view().phase, UpdatePhase::Idle);
        auto_model.finish_check(Duration::from_secs(61), 0, Ok(None));
        assert_eq!(*auto_model.status(), StatusState::Idle);
        assert_eq!(auto_model.banner_view().phase, UpdatePhase::Idle);
        assert!(auto_model.banner_view().message.is_empty());

        let mut manual_model = UpdateModel::new(test_config(), false, Lang::En);
        assert_eq!(
            manual_model.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::StartWorker
        );
        assert_eq!(manual_model.banner_view().phase, UpdatePhase::Checking);
        assert!(manual_model.banner_view().busy);
        assert!(!manual_model.banner_view().installing);
        manual_model.finish_check(Duration::from_secs(11), 0, Ok(None));
        assert_eq!(*manual_model.status(), StatusState::Latest);
        let en_view = manual_model.banner_view();
        assert_eq!(en_view.phase, UpdatePhase::Latest);
        assert_eq!(en_view.message, "You have the latest version.");
        assert!(!en_view.busy);

        manual_model.set_lang(Lang::Ar);
        let ar_view = manual_model.banner_view();
        assert_eq!(ar_view.phase, UpdatePhase::Latest);
        assert_eq!(ar_view.message, "لديك أحدث إصدار.");
    }

    #[test]
    fn auto_offline_error_is_silent_and_manual_error_can_retry() {
        let mut bg = UpdateModel::new(test_config(), true, Lang::En);
        assert!(bg.request_background_check(Duration::from_secs(60), Duration::from_secs(60)));
        bg.finish_check(
            Duration::from_secs(61),
            0,
            Err(TransferError {
                error: UpdateError::Network("offline".into()),
                cause: TransferCause::Offline,
            }),
        );
        assert_eq!(bg.banner_view().phase, UpdatePhase::Idle);
        assert!(bg.banner_view().message.is_empty());

        let mut manual = UpdateModel::new(test_config(), false, Lang::En);
        assert_eq!(
            manual.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::StartWorker
        );
        manual.finish_check(
            Duration::from_secs(12),
            0,
            Err(TransferError {
                error: UpdateError::Network("offline".into()),
                cause: TransferCause::Offline,
            }),
        );
        let err_en = manual.banner_view();
        assert_eq!(err_en.phase, UpdatePhase::Failed);
        assert!(err_en
            .message
            .contains("Could not reach the update server."));
        assert!(!err_en.busy);

        manual.set_lang(Lang::Ar);
        let err_ar = manual.banner_view();
        assert_eq!(err_ar.phase, UpdatePhase::Failed);
        assert!(err_ar.message.contains("تعذّر الوصول إلى خادم التحديثات."));

        assert_eq!(
            manual.request_manual_check(Duration::from_secs(20)),
            ManualCheckAction::StartWorker
        );
        assert_eq!(manual.banner_view().phase, UpdatePhase::Checking);
        assert!(manual.banner_view().busy);
    }

    fn staged_model() -> UpdateModel {
        let mut model = UpdateModel::new(test_config(), true, Lang::En);
        assert_eq!(
            model.request_manual_check(Duration::from_secs(5)),
            ManualCheckAction::StartWorker
        );
        model.finish_check(Duration::from_secs(6), 0, Ok(Some(sample_staged("0.2.0"))));
        model
    }

    #[test]
    fn an_installation_shows_what_it_waits_for_and_can_be_cancelled_until_it_installs() {
        let mut model = staged_model();
        let avail = model.banner_view();
        assert_eq!(avail.phase, UpdatePhase::Available);
        assert_eq!(avail.version, "0.2.0");
        assert_eq!(avail.message, "Jadawel 0.2.0 is available.");
        assert!(!avail.installing && !avail.cancellable);
        model.set_lang(Lang::Ar);
        assert_eq!(
            model.banner_view().message,
            "الإصدار 0.2.0 من «جداول» متاح الآن."
        );

        assert_eq!(
            model.begin_handoff(false),
            HandoffDecision::Proceed(sample_staged("0.2.0"))
        );
        assert_eq!(model.begin_handoff(false), HandoffDecision::Busy);
        let shown = |model: &mut UpdateModel, en: &str, ar: &str, cancellable| {
            for (lang, message) in [(Lang::En, en), (Lang::Ar, ar)] {
                model.set_lang(lang);
                let view = model.banner_view();
                assert_eq!(view.message, message);
                assert_eq!(view.cancellable, cancellable);
                assert!(view.busy);
                let phase = if cancellable {
                    UpdatePhase::Waiting
                } else {
                    UpdatePhase::Closing
                };
                assert_eq!(view.phase, phase);
            }
        };
        shown(
            &mut model,
            "Getting ready to update…",
            "جارٍ الاستعداد للتحديث…",
            true,
        );
        // Only the answer of this window stops the edits.
        assert!(!model.banner_view().installing);
        model.set_frozen(true);
        assert!(model.banner_view().installing);
        model.install_progress(Progress::Asking);
        shown(
            &mut model,
            "Checking the other Jadawel windows…",
            "جارٍ مراجعة نوافذ «جداول» الأخرى…",
            true,
        );
        model.install_progress(Progress::CloseOthers);
        shown(
            &mut model,
            "Close the other Jadawel windows. The update will then continue by itself.",
            "أغلق نوافذ «جداول» الأخرى، وسيُستأنف التحديث تلقائيًا بعد ذلك.",
            true,
        );
        model.install_progress(Progress::Installing);
        shown(
            &mut model,
            "Installing the update…",
            "جارٍ تثبيت التحديث…",
            false,
        );

        // Nothing else starts meanwhile.
        assert_eq!(
            model.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::RejectedInstalling
        );
        let later = Duration::from_secs(70) + RECHECK_FLOOR;
        assert!(!model.request_background_check(later, later));
        assert!(!model.dismiss(Duration::from_secs(11)));
        assert!(model.is_installing());

        model.install_stopped(
            Stopped::Failed(UpdateError::LaunchFailed("spawn failed".into())),
            false,
        );
        let view = model.banner_view();
        assert_eq!(view.phase, UpdatePhase::RelaunchFailed);
        assert!(!view.busy && !view.installing && !view.cancellable);
        assert!(model.staged().is_some());
    }

    #[test]
    fn a_stopped_installation_says_why_and_can_be_tried_again() {
        let mut model = staged_model();
        for (stopped, en, ar) in [
            (Stopped::Refused, "Nothing was closed", "لم تُغلق أي نافذة"),
            (Stopped::NoAnswer, "did not answer", "لم تستجب نافذة أخرى"),
            (Stopped::AlreadyUpdating, "already updating", "بالفعل"),
        ] {
            assert!(matches!(
                model.begin_handoff(false),
                HandoffDecision::Proceed(_)
            ));
            model.set_frozen(true);
            model.install_stopped(stopped, false);
            for (lang, part) in [(Lang::Ar, ar), (Lang::En, en)] {
                model.set_lang(lang);
                let view = model.banner_view();
                assert_eq!(view.phase, UpdatePhase::Blocked);
                assert!(view.message.contains(part), "{}", view.message);
                assert!(!view.busy && !view.installing && !view.cancellable);
            }
            assert!(model.is_blocked_with_staged());
        }
        // Cancelled here: the update is offered again, without a notice.
        assert!(matches!(
            model.begin_handoff(false),
            HandoffDecision::Proceed(_)
        ));
        model.install_stopped(Stopped::Cancelled, false);
        assert_eq!(model.banner_view().phase, UpdatePhase::Available);
        assert!(!model.is_installing());
    }

    #[test]
    fn a_window_that_closes_for_another_one_says_so() {
        let mut model = UpdateModel::new(test_config(), true, Lang::En);
        model.set_frozen(true);
        for (lang, part) in [
            (Lang::En, "Another Jadawel window"),
            (Lang::Ar, "نافذة أخرى"),
        ] {
            model.set_lang(lang);
            let view = model.banner_view();
            assert!(view.message.contains(part));
            assert!(view.installing && !view.cancellable);
        }
        assert_eq!(
            model.request_manual_check(Duration::from_secs(5)),
            ManualCheckAction::RejectedInstalling
        );
        model.set_frozen(false);
        assert_eq!(model.banner_view().phase, UpdatePhase::Idle);
        assert!(!model.banner_view().installing);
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

    #[test]
    fn cancelled_check_returns_idle_without_error_banner() {
        let mut model = UpdateModel::new(test_config(), false, Lang::En);
        assert_eq!(
            model.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::StartWorker
        );
        model.finish_check(
            Duration::from_secs(11),
            0,
            Err(TransferError {
                error: UpdateError::Cancelled,
                cause: TransferCause::Stalled,
            }),
        );
        assert_eq!(*model.status(), StatusState::Idle);
        assert_eq!(model.banner_view().phase, UpdatePhase::Idle);
        assert!(!model.banner_view().busy);
        assert!(model.banner_view().message.is_empty());

        // Dismiss during active manual check cancels cleanly.
        assert_eq!(
            model.request_manual_check(Duration::from_secs(12)),
            ManualCheckAction::StartWorker
        );
        assert!(model.dismiss(Duration::from_secs(13)));
        assert_eq!(model.in_flight(), None);
        assert_eq!(model.banner_view().phase, UpdatePhase::Idle);
    }

    #[test]
    fn dismiss_hides_banner_and_concurrent_background_check_promotes_cleanly() {
        let mut model = UpdateModel::new(test_config(), true, Lang::En);
        assert!(model.request_background_check(Duration::from_secs(60), Duration::from_secs(60)));
        model.mark_downloading();
        assert_eq!(model.banner_view().phase, UpdatePhase::Idle);

        assert_eq!(
            model.request_manual_check(Duration::from_secs(65)),
            ManualCheckAction::PromotedExisting
        );
        assert_eq!(model.banner_view().phase, UpdatePhase::Downloading);
        assert!(model.banner_view().busy);

        assert_eq!(
            model.request_manual_check(Duration::from_secs(66)),
            ManualCheckAction::AlreadyInFlight
        );

        model.finish_check(Duration::from_secs(70), 0, Ok(Some(sample_staged("0.2.0"))));
        assert_eq!(model.banner_view().phase, UpdatePhase::Available);
        assert!(model.dismiss(Duration::from_secs(75)));
        assert_eq!(model.banner_view().phase, UpdatePhase::Idle);
        assert!(model.banner_view().message.is_empty());

        let later = Duration::from_secs(70) + RECHECK_FLOOR + Duration::from_secs(10);
        assert!(!model.request_background_check(later, later));
    }

    #[test]
    fn not_installed_skips_background_checks() {
        let mut model = UpdateModel::new(test_config(), false, Lang::En);
        assert!(!model.request_background_check(Duration::from_secs(120), Duration::from_secs(120)));
        assert_eq!(model.in_flight(), None);
    }

    #[test]
    fn cancelling_first_check_preserves_scheduled_background_rechecks() {
        // 1. Installed app starts initial background startup check, then cancels via dismiss.
        let mut model = UpdateModel::new(test_config(), true, Lang::En);
        assert!(model.request_background_check(Duration::from_secs(60), Duration::from_secs(60)));
        assert_eq!(model.in_flight(), Some(CheckKind::Background));

        let cancelled_at = Duration::from_secs(65);
        assert!(model.dismiss(cancelled_at));
        assert_eq!(model.in_flight(), None);
        assert_eq!(model.next_check_at(), Some(cancelled_at + RECHECK_INTERVAL));

        // Before RECHECK_INTERVAL elapses, background check stays quiet.
        let before = cancelled_at + RECHECK_INTERVAL - Duration::from_secs(1);
        assert!(!model.request_background_check(before, before));

        // Once the clock advances past RECHECK_INTERVAL, background check fires again!
        let after = cancelled_at + RECHECK_INTERVAL + Duration::from_secs(1);
        assert!(model.request_background_check(after, after));
        assert_eq!(model.in_flight(), Some(CheckKind::Background));

        // 2. Installed app starts a manual check first, then cancels via finish_check(Cancelled).
        let mut model2 = UpdateModel::new(test_config(), true, Lang::En);
        assert_eq!(
            model2.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::StartWorker
        );
        let cancel_finish = Duration::from_secs(15);
        model2.finish_check(
            cancel_finish,
            0,
            Err(TransferError {
                error: UpdateError::Cancelled,
                cause: TransferCause::Stalled,
            }),
        );
        assert_eq!(
            model2.next_check_at(),
            Some(cancel_finish + RECHECK_INTERVAL)
        );
        let after2 = cancel_finish + RECHECK_INTERVAL + Duration::from_secs(1);
        assert!(model2.request_background_check(after2, after2));
        assert_eq!(model2.in_flight(), Some(CheckKind::Background));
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
    fn production_backend_handoff_aborts_before_replacement_and_unfreezes_to_blocked() {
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
        let staged = sample_staged("0.2.0");

        let file_install = base.join("not-a-dir");
        std::fs::write(&file_install, b"x").unwrap();
        let err = ensure_install_dirs_safe(&[install.clone(), file_install])
            .expect_err("a file cannot be the installation root");
        assert!(is_install_dir_blocked_error(&err));

        // Feeding the replacement-boundary abort into UpdateModel unfreezes cleanly to Blocked.
        let mut model = UpdateModel::new(test_config(), false, Lang::En);
        assert_eq!(
            model.request_manual_check(Duration::from_secs(5)),
            ManualCheckAction::StartWorker
        );
        model.finish_check(Duration::from_secs(6), 0, Ok(Some(staged.clone())));
        assert!(matches!(
            model.begin_handoff(false),
            HandoffDecision::Proceed(_)
        ));
        assert!(model.is_installing());

        model.handoff_failed(err);
        assert!(!model.is_installing());
        assert_eq!(model.banner_view().phase, UpdatePhase::Blocked);
        assert!(model.banner_view().message.contains("installation folder"));
        assert!(model.staged().is_some());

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
    fn unix_in_place_replacement_supersedes_process_and_hides_dead_retry_while_windows_keeps_retry()
    {
        let staged = sample_staged("0.2.0");
        let far_future = Duration::from_secs(100_000);

        // 1. Unix post-replacement LaunchFailed clears staged, disables further checks/installs,
        //    and projects a dismiss-only notice (UpdatePhase::Latest) in EN & AR.
        let mut unix_relaunch_err = UpdateModel::new(test_config(), true, Lang::En);
        assert_eq!(
            unix_relaunch_err.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::StartWorker
        );
        unix_relaunch_err.finish_check(Duration::from_secs(11), 0, Ok(Some(staged.clone())));
        assert!(matches!(
            unix_relaunch_err.begin_handoff(false),
            HandoffDecision::Proceed(_)
        ));
        unix_relaunch_err.handoff_failed_with_replacement(
            UpdateError::LaunchFailed("exec failed".to_owned()),
            true,
        );
        assert!(unix_relaunch_err.is_replaced_in_place());
        assert!(unix_relaunch_err.staged().is_none());
        assert_eq!(*unix_relaunch_err.status(), StatusState::RelaunchFailed);

        let en_view = unix_relaunch_err.banner_view();
        assert_eq!(en_view.phase, UpdatePhase::Latest);
        assert!(!en_view.busy);
        assert!(!en_view.installing);
        assert!(en_view.version.is_empty());
        assert!(
            en_view.message.contains("Close and reopen Jadawel"),
            "expected EN manual-reopen notice, got: {}",
            en_view.message
        );

        unix_relaunch_err.set_lang(Lang::Ar);
        let ar_view = unix_relaunch_err.banner_view();
        assert_eq!(ar_view.phase, UpdatePhase::Latest);
        assert!(
            ar_view.message.contains("أغلقه وأعد فتحه"),
            "expected AR manual-reopen notice, got: {}",
            ar_view.message
        );

        unix_relaunch_err.set_lang(Lang::En);
        let en_again = unix_relaunch_err.banner_view();
        assert_eq!(en_again.phase, UpdatePhase::Latest);
        assert!(en_again.message.contains("Close and reopen Jadawel"));

        assert_eq!(
            unix_relaunch_err.request_manual_check(Duration::from_secs(30)),
            ManualCheckAction::RejectedInstalling
        );
        assert!(!unix_relaunch_err.request_background_check(far_future, far_future));
        assert_eq!(
            unix_relaunch_err.begin_handoff(false),
            HandoffDecision::NoStagedUpdate
        );
        assert!(unix_relaunch_err.dismiss(Duration::from_secs(35)));
        assert_eq!(unix_relaunch_err.banner_view().phase, UpdatePhase::Idle);
        // Still off once the notice is dismissed and the status is idle again.
        assert!(!unix_relaunch_err.request_background_check(far_future, far_future));
        assert_eq!(
            unix_relaunch_err.request_manual_check(Duration::from_secs(40)),
            ManualCheckAction::RejectedInstalling
        );

        // 2. Unix pre-replacement error (non-LaunchFailed) preserves staged and keeps Retry.
        let mut unix_pre_err = UpdateModel::new(test_config(), true, Lang::En);
        assert_eq!(
            unix_pre_err.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::StartWorker
        );
        unix_pre_err.finish_check(Duration::from_secs(11), 0, Ok(Some(staged.clone())));
        assert!(matches!(
            unix_pre_err.begin_handoff(false),
            HandoffDecision::Proceed(_)
        ));
        unix_pre_err
            .handoff_failed_with_replacement(UpdateError::Io("extract failed".to_owned()), true);
        assert!(!unix_pre_err.is_replaced_in_place());
        assert!(unix_pre_err.staged().is_some());
        assert_eq!(unix_pre_err.banner_view().phase, UpdatePhase::Failed);

        // 3. Windows LaunchFailed (pre-replacement) preserves staged and keeps Retry.
        let mut win_err = UpdateModel::new(test_config(), true, Lang::En);
        assert_eq!(
            win_err.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::StartWorker
        );
        win_err.finish_check(Duration::from_secs(11), 0, Ok(Some(staged)));
        assert!(matches!(
            win_err.begin_handoff(false),
            HandoffDecision::Proceed(_)
        ));
        win_err.handoff_failed_with_replacement(
            UpdateError::LaunchFailed("spawn failed".to_owned()),
            false,
        );
        assert!(!win_err.is_replaced_in_place());
        assert!(win_err.staged().is_some());
        assert_eq!(win_err.banner_view().phase, UpdatePhase::RelaunchFailed);
        assert!(matches!(
            win_err.begin_handoff(false),
            HandoffDecision::Proceed(_)
        ));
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
