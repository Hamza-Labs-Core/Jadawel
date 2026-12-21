// SPDX-License-Identifier: MPL-2.0
//! Signed in-app self-update controller for Jadawel, built on `maktab_kit::update`.
//!
//! Connects both `JadawelEditor` and `JadawelWindow` to:
//! - Manual "Check for updates" from the command palette and banner retry button
//! - Quiet background scheduled checks respecting `maktab_kit::update::schedule`
//! - Safe install handoff that blocks whenever the workbook has unsaved changes
//!   or an active inline cell / formula-bar / dialog edit, freezes all workbook
//!   mutations while handoff runs, revalidates clean state before exiting, and
//!   unfreezes cleanly on handoff failure
//! - Cooperative cancellation on dismiss or window shutdown

use crate::{JadawelEditor, JadawelWindow, UpdatePhase};
use maktab_kit::update::{
    awake, clock, decode_hex, random_sample, recover_interrupted_install, verifying_key_from_bytes,
    AuthenticodePolicy, Gate, Lang, Recheck, StagedUpdate, StatusState, TransferCause,
    TransferError, UpdateConfig, UpdateError, Updater, INSTALL_MARKER, RECHECK_TICK,
};
use slint::ComponentHandle;
use std::{
    cell::RefCell,
    path::{Component, Path, PathBuf},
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
    /// The active workbook has unsaved edits; handoff is refused safely.
    BlockedDirty,
    /// A cell, formula-bar, or dialog edit is currently active; handoff is refused safely.
    BlockedEditing,
    /// The active workbook path resides inside the managed installation directory
    /// and would be deleted during an update; handoff is refused safely.
    BlockedInstallDir,
    /// A check or install handoff is already in progress.
    Busy,
    /// No verified staged update is currently available.
    NoStagedUpdate,
}

/// Pure UI projection applied to `UpdateBanner` and the installation freeze
/// guard on `JadawelEditor` / `JadawelWindow`.
#[derive(Clone, Debug, PartialEq)]
pub struct BannerView {
    pub phase: UpdatePhase,
    pub message: String,
    pub version: String,
    pub busy: bool,
    pub installing: bool,
}

impl BannerView {
    fn hidden(installing: bool) -> Self {
        Self {
            phase: UpdatePhase::Idle,
            message: String::new(),
            version: String::new(),
            busy: installing,
            installing,
        }
    }
}

/// Injectable backend for network update checks/downloads and platform
/// installer handoff.
///
/// Production code uses [`maktab_kit::update::Updater`] via
/// `check_and_stage_with_cancel` and `handoff_windows_in_app` /
/// `handoff_unix_archive`. Integration tests inject a deterministic mock to
/// exercise the real production controller without network or process launch.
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

    /// Executes the platform installer handoff for a verified staged update.
    fn handoff(
        &self,
        config: &UpdateConfig,
        staged: &StagedUpdate,
        lang: Lang,
        relaunch_args: &[&str],
    ) -> Result<(), UpdateError>;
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

    fn handoff(
        &self,
        config: &UpdateConfig,
        staged: &StagedUpdate,
        lang: Lang,
        relaunch_args: &[&str],
    ) -> Result<(), UpdateError> {
        let updater = Updater::new(config.clone());
        #[cfg(windows)]
        {
            let _ = relaunch_args;
            run_platform_handoff(&updater, staged, lang)
        }
        #[cfg(not(windows))]
        {
            let _ = lang;
            run_platform_handoff(&updater, staged, relaunch_args)
        }
    }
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

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(windows)]
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

#[cfg(not(windows))]
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

/// Resolves `path` (even when the target file or leaf subdirectories do not yet
/// exist) to an absolute, lexically normalized path whose deepest existing
/// ancestor has been canonicalized (resolving symlinks and Windows short names).
pub fn resolve_path_for_containment(path: &Path) -> PathBuf {
    let abs = if path.is_relative() {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    let normalized = normalize_lexical(&abs);
    let mut existing = normalized.as_path();
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return strip_verbatim_prefix(normalized);
        };
        tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            return strip_verbatim_prefix(normalized);
        };
        existing = parent;
    }
    let mut resolved = std::fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    strip_verbatim_prefix(resolved)
}

/// Returns whether `path` resolves to `dir` or any descendant inside `dir`
/// (case-insensitive on Windows, symlink-aware on existing ancestors, safe for
/// not-yet-created target filenames).
pub fn is_path_inside_dir(path: &Path, dir: &Path) -> bool {
    let path = resolve_path_for_containment(path);
    let dir = resolve_path_for_containment(dir);
    #[cfg(windows)]
    {
        let path_s = path
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        let dir_s = dir
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        let dir_trimmed = dir_s.trim_end_matches('\\');
        if dir_trimmed.is_empty() {
            return false;
        }
        if path_s == dir_trimmed {
            return true;
        }
        path_s
            .strip_prefix(dir_trimmed)
            .is_some_and(|rest| rest.starts_with('\\'))
    }
    #[cfg(not(windows))]
    {
        path.starts_with(&dir)
    }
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

/// Pure, deterministic state machine for in-app update checks, background
/// scheduling, dirty/mid-edit handoff guards, installation freeze state, and
/// bilingual banner formatting.
#[derive(Debug)]
pub struct UpdateModel {
    config: UpdateConfig,
    recheck: Recheck,
    status: StatusState,
    staged: Option<StagedUpdate>,
    in_flight: Option<CheckKind>,
    downloading: bool,
    installing: bool,
    blocked_install_dir: bool,
    dismissed: bool,
    dismissed_version: Option<String>,
    installed: bool,
    startup_check_pending: bool,
    lang: Lang,
    last_error: Option<UpdateError>,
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
            blocked_install_dir: false,
            dismissed: false,
            dismissed_version: None,
            installed,
            startup_check_pending: installed,
            lang,
            last_error: None,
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

    /// Returns whether the banner is blocked on unsaved/active edits with a staged update ready.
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
        if self.dismissed || self.status == StatusState::Idle {
            return BannerView::hidden(self.installing);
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
        let message = if self.status == StatusState::Blocked && self.blocked_install_dir {
            match self.lang {
                Lang::Ar => "هذا المصنف موجود داخل مجلد التثبيت وسيُحذف عند التحديث. احفظ نسخة في مكان آخر قبل التحديث.".to_owned(),
                Lang::En => "This workbook is inside the installation folder and would be deleted by updating. Save a copy elsewhere before updating.".to_owned(),
            }
        } else {
            self.config.format_status(&self.status, self.lang)
        };
        BannerView {
            phase: status_to_phase(&self.status),
            message,
            version,
            busy,
            installing: self.installing,
        }
    }

    /// Handles an explicit user request to check for updates (from the command
    /// palette, menu, or retry after error).
    ///
    /// - Always rejects while installation handoff is in progress (`installing` / `Closing`).
    /// - Never auto-installs: if a verified update is already staged and the state is
    ///   `Blocked`, `Available`, or `Idle`, restores/keeps `Available` and requires an
    ///   explicit **Update now** click.
    pub fn request_manual_check(&mut self, now: Duration) -> ManualCheckAction {
        if self.installing || self.status == StatusState::Closing {
            tracing::warn!(
                "rejecting manual update check while installation handoff is in progress"
            );
            return ManualCheckAction::RejectedInstalling;
        }

        self.dismissed = false;
        self.dismissed_version = None;
        self.blocked_install_dir = false;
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
        if self.installing || self.status == StatusState::Closing {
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
        self.blocked_install_dir = false;
        self.startup_check_pending = false;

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

    /// Attempts to begin install handoff for the staged update, refusing safely
    /// if the active workbook resides inside the managed installation directory,
    /// has unsaved edits, OR has an active cell/formula-bar/dialog edit.
    pub fn begin_handoff(
        &mut self,
        dirty: bool,
        editing_active: bool,
        workbook_in_install_dir: bool,
    ) -> HandoffDecision {
        if self.in_flight.is_some() || self.installing || self.status == StatusState::Closing {
            return HandoffDecision::Busy;
        }
        let Some(staged) = self.staged.clone() else {
            return HandoffDecision::NoStagedUpdate;
        };
        if workbook_in_install_dir {
            self.dismissed = false;
            self.last_error = None;
            self.blocked_install_dir = true;
            self.status = StatusState::Blocked;
            return HandoffDecision::BlockedInstallDir;
        }
        if dirty {
            self.dismissed = false;
            self.last_error = None;
            self.blocked_install_dir = false;
            self.status = StatusState::Blocked;
            return HandoffDecision::BlockedDirty;
        }
        if editing_active {
            self.dismissed = false;
            self.last_error = None;
            self.blocked_install_dir = false;
            self.status = StatusState::Blocked;
            return HandoffDecision::BlockedEditing;
        }
        self.installing = true;
        self.dismissed = false;
        self.last_error = None;
        self.blocked_install_dir = false;
        self.status = StatusState::Closing;
        HandoffDecision::Proceed(staged)
    }

    /// Aborts exit if UI-thread revalidation detects unsaved changes or an active
    /// edit right before closing, unfreezing editing and showing the blocked notice.
    pub fn abort_handoff_dirty(&mut self) {
        self.installing = false;
        self.dismissed = false;
        self.last_error = None;
        self.blocked_install_dir = false;
        self.status = StatusState::Blocked;
    }

    /// Aborts exit if UI-thread revalidation detects that the active workbook
    /// resides inside the managed installation directory.
    pub fn abort_handoff_install_dir(&mut self) {
        self.installing = false;
        self.dismissed = false;
        self.last_error = None;
        self.blocked_install_dir = true;
        self.status = StatusState::Blocked;
    }

    /// Records a handoff failure, unfreezing editing without losing user state
    /// or the staged update so the user can retry.
    pub fn handoff_failed(&mut self, error: UpdateError) {
        self.installing = false;
        self.dismissed = false;
        self.blocked_install_dir = false;
        match error {
            UpdateError::LaunchFailed(_) => {
                self.last_error = None;
                self.status = StatusState::RelaunchFailed;
            }
            other => {
                self.status = StatusState::Failed(other.message(self.lang));
                self.last_error = Some(other);
            }
        }
    }

    /// Hides the banner cleanly and cancels any active check when dismissed.
    /// Returns `true` if dismissal succeeded (and any active worker should be
    /// signalled to cancel), or `false` if blocked by an in-progress install.
    pub fn dismiss(&mut self) -> bool {
        if self.installing || matches!(self.status, StatusState::Closing | StatusState::Waiting(_))
        {
            return false;
        }
        self.in_flight = None;
        self.downloading = false;
        self.blocked_install_dir = false;
        self.dismissed = true;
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
    fn is_dirty(&self) -> bool;
    fn is_editing_active(&self) -> bool;
    fn workbook_path(&self) -> Option<PathBuf>;
    fn relaunch_args(&self, lang: Lang) -> Vec<&'static str>;
    fn apply_update_banner(&self, view: &BannerView);
    fn on_check_updates_action(&self, f: impl FnMut() + 'static);
    fn on_install_update_action(&self, f: impl FnMut() + 'static);
    fn on_dismiss_update_action(&self, f: impl FnMut() + 'static);
    fn on_ui_rtl_changed_action(&self, f: impl FnMut(bool) + 'static);
}

impl UpdateHost for JadawelWindow {
    fn is_rtl(&self) -> bool {
        self.get_ui_rtl()
    }
    fn is_dirty(&self) -> bool {
        false
    }
    fn is_editing_active(&self) -> bool {
        false
    }
    fn workbook_path(&self) -> Option<PathBuf> {
        let raw = self.get_workbook_path();
        let trimmed = raw.as_str().trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    }
    fn relaunch_args(&self, _lang: Lang) -> Vec<&'static str> {
        Vec::new()
    }
    fn apply_update_banner(&self, view: &BannerView) {
        self.set_update_phase(view.phase);
        self.set_update_message(view.message.as_str().into());
        self.set_update_version(view.version.as_str().into());
        self.set_update_busy(view.busy);
        self.set_update_installing(view.installing);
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
    fn on_ui_rtl_changed_action(&self, f: impl FnMut(bool) + 'static) {
        self.on_ui_rtl_changed(f);
    }
}

impl UpdateHost for JadawelEditor {
    fn is_rtl(&self) -> bool {
        self.get_ui_rtl()
    }
    fn is_dirty(&self) -> bool {
        self.get_dirty()
    }
    fn is_editing_active(&self) -> bool {
        self.get_editing_active()
            || self.get_inline_edit()
            || self.get_draft() != self.get_original()
            || self.get_formula_has_focus()
            || self.get_entry_has_focus()
            || !self.get_dialog().is_empty()
    }
    fn workbook_path(&self) -> Option<PathBuf> {
        let raw = self.get_workbook_path();
        let trimmed = raw.as_str().trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    }
    fn relaunch_args(&self, lang: Lang) -> Vec<&'static str> {
        vec!["edit", if lang.is_rtl() { "--rtl" } else { "--ltr" }]
    }
    fn apply_update_banner(&self, view: &BannerView) {
        self.set_update_phase(view.phase);
        self.set_update_message(view.message.as_str().into());
        self.set_update_version(view.version.as_str().into());
        self.set_update_busy(view.busy);
        self.set_update_installing(view.installing);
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
    fn on_ui_rtl_changed_action(&self, f: impl FnMut(bool) + 'static) {
        self.on_ui_rtl_changed(f);
    }
}

struct UpdateState {
    model: UpdateModel,
    check_generation: u64,
    active_asked: Option<Arc<AtomicBool>>,
    active_cancel: Option<Arc<AtomicBool>>,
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

    fn mark_shutdown(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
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
}

impl<W: UpdateHost> UpdateRuntime<W> {
    fn shutdown(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.mark_shutdown();
        }
        *self.timer.borrow_mut() = None;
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
            if state.shutdown.load(Ordering::Acquire) {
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
            if state.shutdown.load(Ordering::Acquire) {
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
            if state.shutdown.load(Ordering::Acquire) {
                return;
            }
            state.model.request_background_check(clock(), awake())
        };
        if start {
            self.spawn_check(CheckKind::Background);
        }
    }

    fn trigger_install(&self) {
        let Some(ui) = self.window.upgrade() else {
            return;
        };
        let dirty = ui.is_dirty();
        let editing_active = ui.is_editing_active();
        let workbook_path = ui.workbook_path();
        let lang = Lang::from_rtl(ui.is_rtl());
        let relaunch_args = ui.relaunch_args(lang);
        let (decision, protected_dirs) = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if state.shutdown.load(Ordering::Acquire) {
                return;
            }
            let protected_dirs =
                protected_install_dirs(&state.model.config().install_dir, state.model.installed);
            let workbook_in_install_dir = workbook_path
                .as_deref()
                .is_some_and(|p| is_path_in_protected_install_dirs(p, &protected_dirs));
            state.model.set_lang(lang);
            let decision =
                state
                    .model
                    .begin_handoff(dirty, editing_active, workbook_in_install_dir);
            match &decision {
                HandoffDecision::Proceed(staged) => {
                    tracing::info!(
                        version = %staged.version,
                        "freezing workbook edits and starting update installation handoff"
                    );
                }
                HandoffDecision::BlockedInstallDir => {
                    tracing::warn!(
                        workbook = ?workbook_path,
                        "update install handoff blocked: open workbook resides inside managed installation directory"
                    );
                }
                HandoffDecision::BlockedDirty => {
                    tracing::warn!(
                        "update install handoff blocked: active workbook has unsaved changes"
                    );
                }
                HandoffDecision::BlockedEditing => {
                    tracing::warn!(
                        "update install handoff blocked: cell, formula-bar, or dialog edit is active"
                    );
                }
                HandoffDecision::Busy => {
                    tracing::debug!("update install handoff ignored: updater busy");
                }
                HandoffDecision::NoStagedUpdate => {
                    tracing::debug!("update install handoff ignored: no staged update");
                }
            }
            // Applies `update-installing = true` synchronously before spawning worker.
            state.sync_ui(&ui);
            (decision, protected_dirs)
        };

        let HandoffDecision::Proceed(staged) = decision else {
            return;
        };

        let (config, shutdown, weak_win, weak_state) = {
            let Ok(state) = self.state.lock() else {
                return;
            };
            (
                state.model.config().clone(),
                state.shutdown.clone(),
                self.window.clone(),
                Arc::downgrade(&self.state),
            )
        };
        let backend = self.backend.clone();
        let on_exit = self.on_exit.clone();

        std::thread::spawn(move || {
            let _span = tracing::info_span!(
                "jadawel_update_handoff",
                version = %staged.version,
                target = %staged.target
            )
            .entered();
            if shutdown.load(Ordering::Acquire) {
                return;
            }
            let outcome = backend.handoff(&config, &staged, lang, &relaunch_args);
            let _ = weak_win.upgrade_in_event_loop(move |ui| {
                let Some(state_arc) = weak_state.upgrade() else {
                    return;
                };
                match outcome {
                    Ok(()) => {
                        let already_shutdown = state_arc
                            .lock()
                            .ok()
                            .is_some_and(|s| s.shutdown.load(Ordering::Acquire));
                        if already_shutdown {
                            return;
                        }
                        // Defense-in-depth: revalidate workbook path and clean state on
                        // UI thread right before closing so user files can never be lost.
                        let workbook_in_install_dir = ui
                            .workbook_path()
                            .as_deref()
                            .is_some_and(|p| is_path_in_protected_install_dirs(p, &protected_dirs));
                        if workbook_in_install_dir {
                            tracing::warn!(
                                version = %staged.version,
                                "workbook moved inside installation directory before exit; aborting update exit"
                            );
                            if let Ok(mut state) = state_arc.lock() {
                                state.model.abort_handoff_install_dir();
                                state.sync_ui(&ui);
                            }
                            return;
                        }
                        if ui.is_dirty() || ui.is_editing_active() {
                            tracing::warn!(
                                version = %staged.version,
                                dirty = ui.is_dirty(),
                                editing_active = ui.is_editing_active(),
                                "workbook became dirty or active before exit; aborting update exit and unfreezing editor"
                            );
                            if let Ok(mut state) = state_arc.lock() {
                                state.model.abort_handoff_dirty();
                                state.sync_ui(&ui);
                            }
                            return;
                        }
                        tracing::info!(
                            version = %staged.version,
                            "update handoff succeeded and workbook verified clean; closing window"
                        );
                        if let Ok(mut state) = state_arc.lock() {
                            state.mark_shutdown();
                        }
                        on_exit(&ui);
                    }
                    Err(err) => {
                        tracing::warn!(
                            version = %staged.version,
                            error = %err,
                            "update handoff failed; unfreezing editor and preserving user session"
                        );
                        if let Ok(mut state) = state_arc.lock() {
                            if state.shutdown.load(Ordering::Acquire) {
                                return;
                            }
                            state.model.handoff_failed(err);
                            state.sync_ui(&ui);
                        }
                    }
                }
            });
        });
    }

    fn trigger_dismiss(&self) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if !state.model.dismiss() {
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

#[cfg(windows)]
fn run_platform_handoff(
    updater: &Updater,
    staged: &StagedUpdate,
    lang: Lang,
) -> Result<(), UpdateError> {
    let result = updater.handoff_windows_in_app(staged, lang)?;
    tracing::info!(
        version = %staged.version,
        ?result,
        "launched Windows maktab-setup installer for in-app self-update"
    );
    Ok(())
}

#[cfg(not(windows))]
fn run_platform_handoff(
    updater: &Updater,
    staged: &StagedUpdate,
    relaunch_args: &[&str],
) -> Result<(), UpdateError> {
    let installed_dir = updater.handoff_unix_archive(staged, Some(Path::new("jadawel")))?;
    let exe = installed_dir.join("jadawel");
    tracing::info!(
        version = %staged.version,
        exe = %exe.display(),
        args = ?relaunch_args,
        "installed Unix update archive; launching updated executable"
    );
    std::process::Command::new(&exe)
        .args(relaunch_args)
        .spawn()
        .map_err(|e| UpdateError::LaunchFailed(e.to_string()))?;
    Ok(())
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
            shutdown: Arc::new(AtomicBool::new(false)),
        })),
        backend,
        on_exit,
        timer: RefCell::new(None),
    });

    if let Ok(mut state) = shared.state.lock() {
        state.sync_ui(ui);
    }

    if installed {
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

fn attach_host<W: UpdateHost>(ui: &W) -> Option<Rc<UpdateHandle>> {
    let _span = tracing::info_span!("jadawel_update_attach").entered();
    let config = match default_update_config() {
        Ok(cfg) => cfg,
        Err(err) => {
            tracing::warn!(error = %err, "could not initialize in-app updater config");
            return None;
        }
    };
    if let Err(err) = recover_interrupted_install(&config.install_dir, &config.app_name) {
        tracing::warn!(error = %err, "failed to recover interrupted install backup");
    }
    let installed = current_exe_is_installed(&config.install_dir);
    let backend: Arc<dyn UpdateBackend> = Arc::new(ProductionUpdateBackend);
    let on_exit: ExitHook<W> = Arc::new(|ui: &W| {
        let _ = ui.hide();
        let _ = slint::quit_event_loop();
    });
    Some(attach_host_with_backend(
        ui, config, installed, backend, on_exit,
    ))
}

/// Attaches the signed in-app updater to a [`JadawelWindow`].
pub(crate) fn attach_viewer(ui: &JadawelWindow) -> Option<Rc<UpdateHandle>> {
    attach_host(ui)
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
/// an injectable [`UpdateBackend`] and exit hook (for single-lifecycle tests).
pub(crate) fn attach_editor_with_backend(
    ui: &JadawelEditor,
    config: UpdateConfig,
    installed: bool,
    backend: Arc<dyn UpdateBackend>,
    on_exit: ExitHook<JadawelEditor>,
) -> Rc<UpdateHandle> {
    attach_host_with_backend(ui, config, installed, backend, on_exit)
}

/// Attaches the real production update controller to a [`JadawelWindow`] with
/// an injectable [`UpdateBackend`] and exit hook (for single-lifecycle tests).
pub(crate) fn attach_viewer_with_backend(
    ui: &JadawelWindow,
    config: UpdateConfig,
    installed: bool,
    backend: Arc<dyn UpdateBackend>,
    on_exit: ExitHook<JadawelWindow>,
) -> Rc<UpdateHandle> {
    attach_host_with_backend(ui, config, installed, backend, on_exit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_kit::update::{ReleaseAsset, RECHECK_FLOOR};
    use std::path::PathBuf;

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

    #[test]
    fn available_handoff_is_blocked_when_dirty_or_mid_edit_and_freezes_while_installing() {
        let mut model = UpdateModel::new(test_config(), true, Lang::En);
        assert_eq!(
            model.request_manual_check(Duration::from_secs(5)),
            ManualCheckAction::StartWorker
        );
        let staged = sample_staged("0.2.0");
        model.finish_check(Duration::from_secs(6), 0, Ok(Some(staged.clone())));

        let avail = model.banner_view();
        assert_eq!(avail.phase, UpdatePhase::Available);
        assert_eq!(avail.version, "0.2.0");
        assert_eq!(avail.message, "Jadawel 0.2.0 is available.");
        assert!(!avail.installing);

        model.set_lang(Lang::Ar);
        assert_eq!(
            model.banner_view().message,
            "الإصدار 0.2.0 من جداول متاح الآن."
        );
        model.set_lang(Lang::En);

        // Dirty workbook refuses handoff safely and does not freeze.
        assert_eq!(
            model.begin_handoff(true, false, false),
            HandoffDecision::BlockedDirty
        );
        assert!(model.is_blocked_with_staged());
        assert!(!model.is_installing());
        let blocked = model.banner_view();
        assert_eq!(blocked.phase, UpdatePhase::Blocked);
        assert_eq!(blocked.message, "Finish saving before updating.");
        assert!(!blocked.busy);
        assert!(!blocked.installing);

        // Workbook residing inside installation directory refuses handoff with bilingual warning.
        assert_eq!(
            model.begin_handoff(false, false, true),
            HandoffDecision::BlockedInstallDir
        );
        assert!(model.is_blocked_with_staged());
        assert!(!model.is_installing());
        assert!(model
            .banner_view()
            .message
            .contains("inside the installation folder"));
        model.set_lang(Lang::Ar);
        assert!(model.banner_view().message.contains("داخل مجلد التثبيت"));
        model.set_lang(Lang::En);

        // Manual check after Blocked restores Available without auto-installing!
        assert_eq!(
            model.request_manual_check(Duration::from_secs(7)),
            ManualCheckAction::RestoredAvailable
        );
        assert_eq!(model.banner_view().phase, UpdatePhase::Available);
        assert!(!model.is_installing());

        // Active edit blocks handoff safely.
        assert_eq!(
            model.begin_handoff(false, true, false),
            HandoffDecision::BlockedEditing
        );
        assert!(model.is_blocked_with_staged());
        assert!(!model.is_installing());
        model.set_lang(Lang::Ar);
        assert_eq!(model.banner_view().message, "أكمل الحفظ قبل التحديث.");

        // Clean state proceeds and sets installing=true.
        assert_eq!(
            model.begin_handoff(false, false, false),
            HandoffDecision::Proceed(staged)
        );
        assert!(model.is_installing());
        let closing = model.banner_view();
        assert_eq!(closing.phase, UpdatePhase::Closing);
        assert!(closing.busy);
        assert!(closing.installing);

        // Manual checks, background checks, dismiss, and duplicate handoffs are all
        // rejected while installation is in progress.
        assert_eq!(
            model.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::RejectedInstalling
        );
        assert_eq!(model.banner_view().phase, UpdatePhase::Closing);
        assert!(model.is_installing());
        assert!(!model.request_background_check(
            Duration::from_secs(10) + RECHECK_FLOOR + Duration::from_secs(60),
            Duration::from_secs(10) + RECHECK_FLOOR + Duration::from_secs(60)
        ));
        assert!(!model.dismiss());
        assert_eq!(
            model.begin_handoff(false, false, false),
            HandoffDecision::Busy
        );

        // If handoff fails, installing clears (unfreezing edits) and staged is preserved.
        model.handoff_failed(UpdateError::LaunchFailed("spawn failed".into()));
        assert!(!model.is_installing());
        assert_eq!(model.banner_view().phase, UpdatePhase::RelaunchFailed);
        assert!(!model.banner_view().busy);
        assert!(!model.banner_view().installing);
        assert!(model.staged().is_some());
    }

    #[test]
    fn abort_handoff_dirty_unfreezes_and_restores_blocked_notice() {
        let mut model = UpdateModel::new(test_config(), true, Lang::En);
        assert_eq!(
            model.request_manual_check(Duration::from_secs(5)),
            ManualCheckAction::StartWorker
        );
        model.finish_check(Duration::from_secs(6), 0, Ok(Some(sample_staged("0.2.0"))));
        assert!(matches!(
            model.begin_handoff(false, false, false),
            HandoffDecision::Proceed(_)
        ));
        assert!(model.is_installing());

        model.abort_handoff_dirty();
        assert!(!model.is_installing());
        assert_eq!(model.banner_view().phase, UpdatePhase::Blocked);
        assert!(!model.banner_view().installing);
        assert!(model.staged().is_some());

        assert!(matches!(
            model.begin_handoff(false, false, false),
            HandoffDecision::Proceed(_)
        ));
        model.abort_handoff_install_dir();
        assert!(!model.is_installing());
        assert_eq!(model.banner_view().phase, UpdatePhase::Blocked);
        assert!(model
            .banner_view()
            .message
            .contains("inside the installation folder"));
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
        assert!(model.dismiss());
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
        assert!(model.dismiss());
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
}
