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
    awake, clock, decode_hex, path_is_inside_dir, random_sample, recover_interrupted_install,
    scan_install_dir_safety, verifying_key_from_bytes, AuthenticodePolicy, Gate, InstallDirSafety,
    Lang, Recheck, StagedUpdate, StatusState, TransferCause, TransferError, UpdateConfig,
    UpdateError, Updater, INSTALL_MARKER, RECHECK_JITTER, RECHECK_TICK,
};
use slint::ComponentHandle;
use std::{
    cell::RefCell,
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

    /// Returns `true` when [`Self::handoff`] replaces the installation directory
    /// in place and launches the updated executable before returning (Unix/macOS),
    /// vs. spawning an external `--wait-pid` installer that waits for this
    /// process to exit first (Windows / mock backends).
    fn handoff_replaces_in_place(&self) -> bool {
        false
    }
}

struct ProductionUpdateBackend {
    #[cfg(windows)]
    active_setup: Mutex<Option<(String, std::process::Child)>>,
}

impl ProductionUpdateBackend {
    fn new() -> Self {
        Self {
            #[cfg(windows)]
            active_setup: Mutex::new(None),
        }
    }
}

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
        let installed = current_exe_is_installed(&config.install_dir);
        let protected_dirs = protected_install_dirs(&config.install_dir, installed);
        match scan_protected_install_dirs(&protected_dirs) {
            InstallDirSafety::Clean => {}
            InstallDirSafety::ContainsUserFiles(paths) => {
                tracing::warn!(
                    count = paths.len(),
                    first = ?paths.first(),
                    "aborting update handoff before replacement: user files found inside managed installation directory"
                );
                return Err(install_dir_blocked_error(format!(
                    "{} user file(s) found inside managed installation directory",
                    paths.len()
                )));
            }
            InstallDirSafety::Incomplete(reason) => {
                tracing::warn!(
                    %reason,
                    "aborting update handoff before replacement: fail-closed installation directory scan incomplete"
                );
                return Err(install_dir_blocked_error(reason));
            }
        }
        let updater = Updater::new(config.clone());
        #[cfg(windows)]
        {
            let _ = relaunch_args;
            self.handoff_windows(&updater, staged, lang)
        }
        #[cfg(not(windows))]
        {
            let _ = lang;
            run_platform_handoff(&updater, staged, relaunch_args)
        }
    }

    fn handoff_replaces_in_place(&self) -> bool {
        cfg!(not(windows))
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
    replaced_in_place: bool,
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
            replaced_in_place: false,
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

    /// Returns whether this process's installation directory was already
    /// replaced in place (Unix/macOS archive swap), superseding this process.
    pub fn is_replaced_in_place(&self) -> bool {
        self.replaced_in_place
    }

    /// Returns the planned timestamp of the next scheduled background check, if any.
    pub fn next_check_at(&self) -> Option<Duration> {
        self.recheck.next_check()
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
        if self.replaced_in_place && self.status == StatusState::RelaunchFailed {
            return BannerView {
                phase: UpdatePhase::Latest,
                message: format_manual_reopen_after_update(self.lang),
                version: String::new(),
                busy: false,
                installing: false,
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
        let message = if self.status == StatusState::Blocked && self.blocked_install_dir {
            match self.lang {
                Lang::Ar => "توجد مصنفات داخل مجلد التثبيت أو تعذّر التحقق من خلوّه، وستُحذف عند التحديث. انقلها خارج مجلد التثبيت قبل التحديث.".to_owned(),
                Lang::En => "Spreadsheet files are inside the installation folder (or could not be verified) and would be deleted by updating. Move them out before updating.".to_owned(),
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
        if self.installing || self.status == StatusState::Closing || self.replaced_in_place {
            tracing::warn!(
                replaced_in_place = self.replaced_in_place,
                "rejecting manual update check while installation handoff is in progress or superseded"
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
        if self.installing || self.status == StatusState::Closing || self.replaced_in_place {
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
        self.blocked_install_dir = false;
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

    /// Attempts to begin install handoff for the staged update, refusing safely
    /// if the active workbook resides inside the managed installation directory,
    /// has unsaved edits, OR has an active cell/formula-bar/dialog edit.
    pub fn begin_handoff(
        &mut self,
        dirty: bool,
        editing_active: bool,
        workbook_in_install_dir: bool,
    ) -> HandoffDecision {
        if self.replaced_in_place {
            return HandoffDecision::NoStagedUpdate;
        }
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

    /// Marks an in-place replacement handoff as completed, clearing the staged
    /// update and disabling further checks, retries, and installs in this
    /// superseded process.
    pub fn handoff_completed(&mut self) {
        self.installing = false;
        self.in_flight = None;
        self.downloading = false;
        self.startup_check_pending = false;
        self.staged = None;
        self.replaced_in_place = true;
        self.dismissed = true;
        self.dismissed_version = None;
        self.blocked_install_dir = false;
        self.last_error = None;
        self.status = StatusState::Idle;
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
        if is_install_dir_blocked_error(&error) {
            self.abort_handoff_install_dir();
            return;
        }
        self.installing = false;
        self.dismissed = false;
        self.blocked_install_dir = false;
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
        self.blocked_install_dir = false;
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
    fn is_dirty(&self) -> bool;
    fn is_editing_active(&self) -> bool;
    fn restart_view(&self) -> String;
    fn workbook_path(&self) -> Option<PathBuf>;
    fn relaunch_args(&self, lang: Lang) -> Vec<&'static str>;
    fn apply_update_banner(&self, view: &BannerView);
    fn on_check_updates_action(&self, f: impl FnMut() + 'static);
    fn on_install_update_action(&self, f: impl FnMut() + 'static);
    fn on_dismiss_update_action(&self, f: impl FnMut() + 'static);
    fn on_ui_rtl_changed_action(&self, f: impl FnMut(bool) + 'static);
}

impl UpdateHost for JadawelWindow {
    fn restart_view(&self) -> String {
        self.get_restart_view().to_string()
    }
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
    fn restart_view(&self) -> String {
        self.get_restart_view().to_string()
    }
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
            if state.shutdown.load(Ordering::Acquire) || state.model.is_replaced_in_place() {
                return;
            }
            let protected_dirs =
                protected_install_dirs(&state.model.config().install_dir, state.model.installed);
            let workbook_path_in_install_dir = workbook_path
                .as_deref()
                .is_some_and(|p| is_path_in_protected_install_dirs(p, &protected_dirs));
            let install_dir_scan = scan_protected_install_dirs(&protected_dirs);
            match &install_dir_scan {
                InstallDirSafety::Clean => {}
                InstallDirSafety::ContainsUserFiles(paths) => {
                    tracing::warn!(
                        count = paths.len(),
                        first = ?paths.first(),
                        "update install handoff blocked: user files exist inside managed installation directory"
                    );
                }
                InstallDirSafety::Incomplete(reason) => {
                    tracing::warn!(
                        %reason,
                        "update install handoff blocked: fail-closed installation directory scan incomplete"
                    );
                }
            }
            let workbook_in_install_dir =
                workbook_path_in_install_dir || install_dir_scan != InstallDirSafety::Clean;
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
        let window = ui.workbook_path().map(|p| (p, ui.restart_view()));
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
            let replaces_in_place = backend.handoff_replaces_in_place();
            let outcome =
                maktab_kit::update::reopen::handoff(&config, &staged.version, window, || {
                    backend.handoff(&config, &staged, lang, &relaunch_args)
                });
            let outcome = outcome.map(|pending| pending.after_launch(replaces_in_place));
            let _ = weak_win.upgrade_in_event_loop(move |ui| {
                let Some(state_arc) = weak_state.upgrade() else {
                    return;
                };
                match outcome {
                    Ok(pending) => {
                        let already_shutdown = state_arc
                            .lock()
                            .ok()
                            .is_some_and(|s| s.shutdown.load(Ordering::Acquire));
                        if already_shutdown {
                            return;
                        }
                        if replaces_in_place {
                            if let Ok(mut state) = state_arc.lock() {
                                state.cancel_active_check();
                                state.model.handoff_completed();
                                if ui.is_dirty() || ui.is_editing_active() {
                                    tracing::warn!(
                                        version = %staged.version,
                                        dirty = ui.is_dirty(),
                                        editing_active = ui.is_editing_active(),
                                        "in-place replacement completed while workbook became dirty or active; keeping window open without retryable update"
                                    );
                                    state.sync_ui(&ui);
                                    return;
                                }
                                tracing::info!(
                                    version = %staged.version,
                                    "in-place update handoff succeeded and workbook verified clean; closing window"
                                );
                                state.mark_shutdown();
                            }
                            pending.accepted();
                        on_exit(&ui);
                            return;
                        }
                        // Defense-in-depth (Windows `--wait-pid` / pre-exit handoff):
                        // revalidate workbook path, install-dir scan, and clean
                        // state on UI thread right before closing so user files can never be lost.
                        let workbook_in_install_dir = ui
                            .workbook_path()
                            .as_deref()
                            .is_some_and(|p| is_path_in_protected_install_dirs(p, &protected_dirs))
                            || scan_protected_install_dirs(&protected_dirs)
                                != InstallDirSafety::Clean;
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
                        pending.accepted();
                        on_exit(&ui);
                    }
                    Err(err) => {
                        let post_replacement =
                            replaces_in_place && matches!(err, UpdateError::LaunchFailed(_));
                        tracing::warn!(
                            version = %staged.version,
                            replaced_in_place = post_replacement,
                            error = %err,
                            "update handoff failed; unfreezing editor and preserving user session"
                        );
                        if let Ok(mut state) = state_arc.lock() {
                            if state.shutdown.load(Ordering::Acquire) {
                                return;
                            }
                            if post_replacement {
                                state.cancel_active_check();
                            }
                            state
                                .model
                                .handoff_failed_with_replacement(err, replaces_in_place);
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

#[cfg(windows)]
trait SetupChild {
    fn poll_exit(&mut self) -> std::io::Result<Option<std::process::ExitStatus>>;
}

#[cfg(windows)]
impl SetupChild for std::process::Child {
    fn poll_exit(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.try_wait()
    }
}

#[cfg(windows)]
fn check_or_spawn_windows_setup_with<C: SetupChild>(
    slot: &mut Option<(String, C)>,
    version: &str,
    spawn: impl FnOnce() -> Result<Option<C>, UpdateError>,
) -> Result<(), UpdateError> {
    if let Some((active_version, child)) = slot.as_mut() {
        match child.poll_exit() {
            Ok(None) => {
                if active_version == version {
                    tracing::info!(
                        version = %version,
                        "existing Windows --wait-pid installer is still waiting for Jadawel to exit; skipping duplicate launch"
                    );
                    return Ok(());
                }
                return Err(UpdateError::LaunchFailed(format!(
                    "an installer for version {active_version} is already waiting for Jadawel to exit"
                )));
            }
            Ok(Some(status)) => {
                tracing::info!(
                    version = %active_version,
                    %status,
                    "previous Windows maktab-setup installer exited"
                );
                *slot = None;
            }
            Err(err) => {
                return Err(UpdateError::LaunchFailed(format!(
                    "failed to inspect active installer process: {err}"
                )));
            }
        }
    }

    if let Some(child) = spawn()? {
        *slot = Some((version.to_owned(), child));
    }
    Ok(())
}

#[cfg(windows)]
fn check_or_spawn_windows_setup(
    slot: &mut Option<(String, std::process::Child)>,
    version: &str,
    spawn: impl FnOnce() -> Result<maktab_kit::update::WindowsHandoffResult, UpdateError>,
) -> Result<(), UpdateError> {
    check_or_spawn_windows_setup_with(slot, version, || {
        let result = spawn()?;
        tracing::info!(
            version = %version,
            ?result,
            "launched Windows maktab-setup installer for in-app self-update"
        );
        match result {
            maktab_kit::update::WindowsHandoffResult::Launched(child) => Ok(Some(child)),
            _ => Ok(None),
        }
    })
}

#[cfg(windows)]
impl ProductionUpdateBackend {
    fn handoff_windows(
        &self,
        updater: &Updater,
        staged: &StagedUpdate,
        lang: Lang,
    ) -> Result<(), UpdateError> {
        let mut slot = self
            .active_setup
            .lock()
            .map_err(|_| UpdateError::LaunchFailed("active setup tracker poisoned".into()))?;
        check_or_spawn_windows_setup(&mut slot, &staged.version, || {
            updater.handoff_windows_in_app(staged, lang)
        })
    }
}

#[cfg(not(windows))]
fn run_platform_handoff(
    updater: &Updater,
    staged: &StagedUpdate,
    _relaunch_args: &[&str],
) -> Result<(), UpdateError> {
    let installed_dir = updater.handoff_unix_archive(staged, Some(Path::new("jadawel")))?;
    let exe = installed_dir.join("jadawel");
    tracing::info!(
        version = %staged.version,
        exe = %exe.display(),
        "installed Unix update archive; launching updated executable"
    );
    std::process::Command::new(&exe)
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
    let backend: Arc<dyn UpdateBackend> = Arc::new(ProductionUpdateBackend::new());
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
    let backend: Arc<dyn UpdateBackend> = Arc::new(ProductionUpdateBackend::new());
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
    use maktab_kit::update::{ReleaseAsset, RECHECK_FLOOR, RECHECK_INTERVAL};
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
            "الإصدار 0.2.0 من «جداول» متاح الآن."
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
        assert!(!model.dismiss(Duration::from_secs(11)));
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
            let output = std::process::Command::new("cmd")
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
        std::fs::write(install.join("jadawel.exe"), b"bin").unwrap();
        std::fs::write(install.join(".maktab-install"), b"marker").unwrap();
        std::fs::write(install.join("helper.dll"), b"dll").unwrap();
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
        let staging = base.join("Staging");
        std::fs::create_dir_all(install.join("nested")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(install.join("jadawel.exe"), b"bin").unwrap();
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

        let key = parse_release_public_key(RELEASE_PUB_HEX).unwrap();
        let staged = sample_staged("0.2.0");
        let root_link_cfg = UpdateConfig::with_dirs(
            "Jadawel",
            "جداول",
            "0.1.7",
            "https://github.com/Hamza-Labs-Core/Jadawel/releases/latest/download/release.json",
            key,
            with_trailing_dot,
            staging.clone(),
        );
        let root_err = ProductionUpdateBackend::new()
            .handoff(&root_link_cfg, &staged, Lang::En, &[])
            .expect_err("handoff must fail closed when install_dir is a symlink/junction");
        assert!(is_install_dir_blocked_error(&root_err));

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
        let nested_cfg = UpdateConfig::with_dirs(
            "Jadawel",
            "جداول",
            "0.1.7",
            "https://github.com/Hamza-Labs-Core/Jadawel/releases/latest/download/release.json",
            key,
            install.clone(),
            staging,
        );
        let nested_err = ProductionUpdateBackend::new()
            .handoff(&nested_cfg, &staged, Lang::En, &[])
            .expect_err("handoff must fail closed on nested non-workbook symlink/junction");
        assert!(is_install_dir_blocked_error(&nested_err));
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
        let staging = base.join("Staging");
        std::fs::create_dir_all(install.join("nested")).unwrap();
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(install.join("nested").join("budget.XLSX"), b"sheet").unwrap();

        let key = parse_release_public_key(RELEASE_PUB_HEX).unwrap();
        let cfg = UpdateConfig::with_dirs(
            "Jadawel",
            "جداول",
            "0.1.7",
            "https://github.com/Hamza-Labs-Core/Jadawel/releases/latest/download/release.json",
            key,
            install.clone(),
            staging,
        );
        let staged = sample_staged("0.2.0");

        let err = ProductionUpdateBackend::new()
            .handoff(&cfg, &staged, Lang::En, &[])
            .expect_err("handoff must abort before destructive replacement when workbooks exist");
        assert!(
            is_install_dir_blocked_error(&err),
            "expected install_dir_blocked error, got {err:?}"
        );

        // Feeding the replacement-boundary abort into UpdateModel unfreezes cleanly to Blocked.
        let mut model = UpdateModel::new(cfg.clone(), false, Lang::En);
        assert_eq!(
            model.request_manual_check(Duration::from_secs(5)),
            ManualCheckAction::StartWorker
        );
        model.finish_check(Duration::from_secs(6), 0, Ok(Some(staged.clone())));
        assert!(matches!(
            model.begin_handoff(false, false, false),
            HandoffDecision::Proceed(_)
        ));
        assert!(model.is_installing());

        model.handoff_failed(err);
        assert!(!model.is_installing());
        assert_eq!(model.banner_view().phase, UpdatePhase::Blocked);
        assert!(model
            .banner_view()
            .message
            .contains("inside the installation folder"));
        assert!(model.staged().is_some());

        // Also fail closed when install_dir cannot be scanned (non-directory file).
        let file_install = base.join("not-a-dir");
        std::fs::write(&file_install, b"x").unwrap();
        let mut bad_cfg = cfg;
        bad_cfg.install_dir = file_install;
        let err2 = ProductionUpdateBackend::new()
            .handoff(&bad_cfg, &staged, Lang::En, &[])
            .expect_err("handoff must fail closed on Incomplete install-dir scan");
        assert!(is_install_dir_blocked_error(&err2));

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

        // 1. Unix handoff_completed clears staged and disables further checks/installs.
        let mut unix_done = UpdateModel::new(test_config(), true, Lang::En);
        assert_eq!(
            unix_done.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::StartWorker
        );
        unix_done.finish_check(Duration::from_secs(11), 0, Ok(Some(staged.clone())));
        assert!(matches!(
            unix_done.begin_handoff(false, false, false),
            HandoffDecision::Proceed(_)
        ));
        unix_done.handoff_completed();
        assert!(unix_done.is_replaced_in_place());
        assert!(!unix_done.is_installing());
        assert!(unix_done.staged().is_none());
        assert_eq!(*unix_done.status(), StatusState::Idle);
        assert_eq!(
            unix_done.request_manual_check(Duration::from_secs(20)),
            ManualCheckAction::RejectedInstalling
        );
        assert!(!unix_done.request_background_check(far_future, far_future));
        assert_eq!(
            unix_done.begin_handoff(false, false, false),
            HandoffDecision::NoStagedUpdate
        );
        // Late check completion is discarded in the superseded process.
        unix_done.finish_check(Duration::from_secs(21), 0, Ok(Some(sample_staged("0.3.0"))));
        assert!(unix_done.staged().is_none());

        // 2. Unix post-replacement LaunchFailed clears staged, disables further checks/installs,
        //    and projects a dismiss-only notice (UpdatePhase::Latest) in EN & AR.
        let mut unix_relaunch_err = UpdateModel::new(test_config(), true, Lang::En);
        assert_eq!(
            unix_relaunch_err.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::StartWorker
        );
        unix_relaunch_err.finish_check(Duration::from_secs(11), 0, Ok(Some(staged.clone())));
        assert!(matches!(
            unix_relaunch_err.begin_handoff(false, false, false),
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
            unix_relaunch_err.begin_handoff(false, false, false),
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

        // 3. Unix pre-replacement error (non-LaunchFailed) preserves staged and keeps Retry.
        let mut unix_pre_err = UpdateModel::new(test_config(), true, Lang::En);
        assert_eq!(
            unix_pre_err.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::StartWorker
        );
        unix_pre_err.finish_check(Duration::from_secs(11), 0, Ok(Some(staged.clone())));
        assert!(matches!(
            unix_pre_err.begin_handoff(false, false, false),
            HandoffDecision::Proceed(_)
        ));
        unix_pre_err
            .handoff_failed_with_replacement(UpdateError::Io("extract failed".to_owned()), true);
        assert!(!unix_pre_err.is_replaced_in_place());
        assert!(unix_pre_err.staged().is_some());
        assert_eq!(unix_pre_err.banner_view().phase, UpdatePhase::Failed);

        // 4. Windows LaunchFailed (pre-replacement) preserves staged and keeps Retry.
        let mut win_err = UpdateModel::new(test_config(), true, Lang::En);
        assert_eq!(
            win_err.request_manual_check(Duration::from_secs(10)),
            ManualCheckAction::StartWorker
        );
        win_err.finish_check(Duration::from_secs(11), 0, Ok(Some(staged)));
        assert!(matches!(
            win_err.begin_handoff(false, false, false),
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
            win_err.begin_handoff(false, false, false),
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

    #[cfg(windows)]
    #[test]
    fn windows_setup_tracker_never_spawns_duplicate_while_wait_pid_child_is_alive() {
        use maktab_kit::update::WindowsHandoffResult;
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let spawn_waiting_child = || {
            Command::new("findstr.exe")
                .arg("^$")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .expect("failed to spawn silent waiting child process")
        };

        let mut slot = None;
        let mut spawn_count = 0usize;

        // First handoff spawns installer and stores Child handle.
        check_or_spawn_windows_setup(&mut slot, "0.2.0", || {
            spawn_count += 1;
            Ok(WindowsHandoffResult::Launched(spawn_waiting_child()))
        })
        .unwrap();
        assert_eq!(spawn_count, 1);
        assert!(slot.is_some());

        // Retry while child is still alive reuses the waiting installer without spawning again.
        check_or_spawn_windows_setup(&mut slot, "0.2.0", || {
            spawn_count += 1;
            Ok(WindowsHandoffResult::Launched(spawn_waiting_child()))
        })
        .unwrap();
        assert_eq!(
            spawn_count, 1,
            "still-running --wait-pid installer must never be spawned twice"
        );

        // Different version while original installer is still alive is rejected fail-closed.
        let conflict = check_or_spawn_windows_setup(&mut slot, "0.3.0", || {
            spawn_count += 1;
            Ok(WindowsHandoffResult::Launched(spawn_waiting_child()))
        });
        assert!(matches!(conflict, Err(UpdateError::LaunchFailed(_))));
        assert_eq!(spawn_count, 1);
        assert!(slot.is_some());

        // Once the previous child exits, a new handoff spawns cleanly.
        if let Some((_, child)) = slot.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        check_or_spawn_windows_setup(&mut slot, "0.2.0", || {
            spawn_count += 1;
            Ok(WindowsHandoffResult::Launched(spawn_waiting_child()))
        })
        .unwrap();
        assert_eq!(spawn_count, 2);

        if let Some((_, mut child)) = slot.take() {
            let _ = child.kill();
            let _ = child.wait();
        }

        // If try_wait() returns an error, keep the child and return an error without spawning.
        struct ErrorChild;
        impl SetupChild for ErrorChild {
            fn poll_exit(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
                Err(std::io::Error::other("poll failed"))
            }
        }
        let mut err_slot: Option<(String, ErrorChild)> = Some(("0.2.0".to_owned(), ErrorChild));
        let mut err_spawns = 0usize;
        let err_res = check_or_spawn_windows_setup_with(&mut err_slot, "0.2.0", || {
            err_spawns += 1;
            Ok(Some(ErrorChild))
        });
        assert!(matches!(err_res, Err(UpdateError::LaunchFailed(_))));
        assert_eq!(err_spawns, 0, "must not spawn when try_wait errors");
        assert!(
            err_slot.is_some(),
            "must keep the tracked child when try_wait errors"
        );
    }
}
