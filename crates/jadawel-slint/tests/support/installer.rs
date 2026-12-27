// SPDX-License-Identifier: MPL-2.0
//! Inject deterministic transfer and installer outcomes while running real Kit
//! peer coordination and Jadawel's production save, freeze and banner callbacks.
use jadawel_slint::update::{Action, Driver, DriverFactory, EditorHost};
use maktab_kit::update::{
    peers::{self, Handoff, Initiator, Progress, Request, Stopped},
    Lang, StagedUpdate, StatusState, TransferError, UpdateConfig, UpdateError, UpdateHost,
    UpdatePhase as Phase, UpdateView,
};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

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

enum Event {
    Downloading,
    Checked(Box<Result<Option<StagedUpdate>, TransferError>>),
    Step(Progress),
    Finished(Box<Result<Handoff<()>, Stopped>>),
}
struct Job {
    cancel: Arc<AtomicBool>,
    events: mpsc::Receiver<Event>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

pub fn driver(backend: Arc<dyn UpdateBackend>) -> DriverFactory {
    Box::new(move |config, installed, host| script(config, installed, host, backend))
}

struct Script {
    config: UpdateConfig,
    host: EditorHost,
    backend: Arc<dyn UpdateBackend>,
    window: Option<peers::Window>,
    job: Option<Job>,
    staged: Option<StagedUpdate>,
    initiating: bool,
    replaced: bool,
}
impl Script {
    fn register(&mut self) {
        if self.window.is_some() {
            return;
        }
        let host = self.host.clone();
        self.window = Some(peers::Window::register(
            &self.config,
            move |request| match request {
                Request::Prepare(answer) => host.prepare(answer),
                Request::Release => host.release(),
                Request::Close => host.exit(),
            },
        ));
    }
    fn show(&self, phase: Phase, message: String) {
        self.host.render(UpdateView {
            phase,
            message,
            version: self
                .staged
                .as_ref()
                .map(|s| s.version.clone())
                .unwrap_or_default(),
            busy: self.initiating || matches!(phase, Phase::Checking | Phase::Downloading),
            installing: self.initiating,
            can_cancel: phase == Phase::Waiting,
        });
    }
    fn status(&self, status: StatusState) {
        self.show(
            Phase::from(&status),
            self.config.format_status(&status, self.host.language()),
        );
    }
    fn poll(&mut self) {
        if let Some(window) = &self.window {
            window.poll();
        }
        while let Some(event) = self.job.as_ref().and_then(|job| job.events.try_recv().ok()) {
            let lang = self.host.language();
            match event {
                Event::Downloading => self.status(StatusState::Downloading),
                Event::Checked(result) => {
                    self.job = None;
                    match *result {
                        Ok(Some(update)) => {
                            let v = update.version.clone();
                            self.staged = Some(update);
                            self.status(StatusState::Available(v));
                        }
                        Ok(None) => self.status(StatusState::Latest),
                        Err(error) => self.show(Phase::Failed, error.error.message(lang)),
                    }
                }
                Event::Step(step) => self.show(
                    if step == Progress::Installing {
                        Phase::Closing
                    } else {
                        Phase::Waiting
                    },
                    step.message(&self.config, lang),
                ),
                Event::Finished(outcome) => {
                    self.job = None;
                    self.initiating = false;
                    match *outcome {
                        Ok(handoff) => {
                            handoff.accepted();
                            self.host.exit();
                        }
                        Err(reason) => {
                            self.window.as_ref().unwrap().poll();
                            let phase = match &reason {
                                Stopped::Failed(UpdateError::LaunchFailed(_))
                                    if self.backend.replaces_in_place() =>
                                {
                                    self.replaced = true;
                                    Phase::RelaunchFailed
                                }
                                Stopped::Failed(_) => Phase::Failed,
                                _ => Phase::Blocked,
                            };
                            self.show(phase, reason.message(&self.config, lang));
                        }
                    }
                }
            }
        }
    }
    fn action(&mut self, action: Action) {
        match action {
            Action::Dismiss if self.initiating => {
                self.job
                    .as_ref()
                    .unwrap()
                    .cancel
                    .store(true, Ordering::Release);
                return;
            }
            Action::Dismiss => {
                self.job = None;
                self.status(StatusState::Idle);
                return;
            }
            Action::Refresh => {
                if self.replaced {
                    self.show(Phase::RelaunchFailed, String::new());
                }
                return;
            }
            _ if self.replaced || self.job.is_some() => return,
            Action::Check if self.staged.is_some() => {
                self.status(StatusState::Available(
                    self.staged.as_ref().unwrap().version.clone(),
                ));
                return;
            }
            _ => {}
        }
        let (tx, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.job = Some(Job {
            cancel: cancel.clone(),
            events,
        });
        let backend = self.backend.clone();
        let config = self.config.clone();
        if matches!(action, Action::Check) {
            self.status(StatusState::Checking);
            std::thread::spawn(move || {
                let result =
                    backend.check_and_stage(&config, &AtomicBool::new(true), &cancel, &|| {
                        let _ = tx.send(Event::Downloading);
                    });
                let _ = tx.send(Event::Checked(Box::new(result)));
            });
        } else {
            self.register();
            let initiator = self.window.as_ref().unwrap().initiator();
            let staged = self.staged.clone().unwrap();
            self.initiating = true;
            let lang = self.host.language();
            self.show(Phase::Waiting, Progress::Asking.message(&config, lang));
            std::thread::spawn(move || {
                let result =
                    backend.install(&initiator, &config, &staged, lang, &cancel, &mut |step| {
                        let _ = tx.send(Event::Step(step));
                    });
                let _ = tx.send(Event::Finished(Box::new(result)));
            });
        }
    }
}

fn script(
    config: UpdateConfig,
    installed: bool,
    host: EditorHost,
    backend: Arc<dyn UpdateBackend>,
) -> Driver {
    let mut script = Script {
        config,
        host,
        backend,
        window: None,
        job: None,
        staged: None,
        initiating: false,
        replaced: false,
    };
    if installed {
        script.register();
    }
    let state = Rc::new(RefCell::new(script));
    let timer = slint::Timer::default();
    let polling = state.clone();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(5),
        move || polling.borrow_mut().poll(),
    );
    Rc::new(move |action| {
        let _keep_alive = &timer;
        state.borrow_mut().action(action);
    })
}
