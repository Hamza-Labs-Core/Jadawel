// SPDX-License-Identifier: MPL-2.0
//! Updating the app while several of its windows are open. Every window is its
//! own process, as in the app: this program copies itself into a temporary
//! install folder and starts from there, without showing anything. The Kit's
//! agreement and records are real; the network and the installer are not.
use jadawel_core::{model::Sheet, write_xlsx, SourceFormat, Workbook};
use jadawel_slint::{
    reopen::{start_window, Opening},
    update::{parse_release_public_key, UpdateInjection, RELEASE_PUB_HEX},
    EditAction, JadawelEditor, UpdatePhase,
};
use maktab_kit::update::{
    peers::{Handoff, Initiator, Progress, Stopped},
    Lang, ReleaseAsset, StagedUpdate, TransferError, UpdateConfig,
};
use slint::ComponentHandle;
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

const ROOT: &str = "JADAWEL_TEST_ROOT";
const NAME: &str = "JADAWEL_TEST_NAME";
const VERSION: &str = "JADAWEL_TEST_VERSION";
const EXE: &str = if cfg!(windows) {
    "jadawel.exe"
} else {
    "jadawel"
};
const PATIENCE: Duration = Duration::from_secs(90);

fn main() {
    match std::env::var_os(ROOT) {
        Some(root) => window(Path::new(&root)),
        None => {
            every_window_comes_back_once_and_any_cancel_keeps_them_all();
            nothing_closes_while_the_records_cannot_be_written();
            println!("windows: 2 passed");
        }
    }
}

// ---------------------------------------------------------------------------
// A window
// ---------------------------------------------------------------------------

fn config(root: &Path, version: &str) -> UpdateConfig {
    UpdateConfig::with_dirs(
        "Jadawel",
        "جداول",
        version,
        "https://example.invalid/release.json",
        parse_release_public_key(RELEASE_PUB_HEX).unwrap(),
        root.join("install"),
        root.join("staging"),
    )
}

fn append(path: &Path, line: &str) {
    let mut file = fs::File::options()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    file.write_all(format!("{line}\n").as_bytes()).unwrap();
}

/// The installer of the test only says that it ran.
struct Installer {
    root: PathBuf,
}

#[path = "support/installer.rs"]
mod installer;

impl installer::UpdateBackend for Installer {
    fn check_and_stage(
        &self,
        _: &UpdateConfig,
        _: &AtomicBool,
        _: &AtomicBool,
        _: &(dyn Fn() + Send + Sync),
    ) -> Result<Option<StagedUpdate>, TransferError> {
        Ok(Some(StagedUpdate {
            version: "0.2.0".into(),
            target: "test".into(),
            path: "setup".into(),
            asset: ReleaseAsset {
                size: 1,
                sha256: "0".repeat(64),
                url: None,
                filename: None,
            },
        }))
    }

    fn install(
        &self,
        initiator: &Initiator,
        _: &UpdateConfig,
        staged: &StagedUpdate,
        _: Lang,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Handoff<()>, Stopped> {
        initiator.update(
            &staged.version,
            cancel,
            progress,
            || {
                append(&self.root.join("replaced"), "");
                Ok(())
            },
            |()| Ok(()),
        )
    }
}

/// `A` updates, `C` has unsaved work, `D` is empty. The others show a file.
/// `start` is a start of the new version: it says what it opened and ends.
fn window(root: &Path) {
    let name = std::env::var(NAME).unwrap();
    let version = std::env::var(VERSION).unwrap();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    i_slint_backend_testing::init_integration_test_with_system_time();
    let log = root.join(format!("{name}.log"));
    let ended = log.clone();
    let closed = Arc::new(AtomicBool::new(false));
    let closing = closed.clone();
    let updates = UpdateInjection {
        config: config(root, &version),
        installed: true,
        backend: if name == "A" {
            installer::driver(Arc::new(Installer { root: root.into() }))
        } else {
            // Real peer controllers, with scheduled network checks disabled.
            Box::new(|config, _, host| {
                jadawel_slint::update::kit_driver(config, false, host).unwrap()
            })
        },
        on_exit: Arc::new(move |_: &JadawelEditor| {
            append(&ended, "closed for the update");
            closing.store(true, Ordering::SeqCst);
            slint::quit_event_loop().unwrap();
        }),
    };
    let opening = Opening {
        file: args.first().map(PathBuf::from),
        ..Default::default()
    };
    let config = || Ok(config(root, &version));
    jadawel_slint::keep_unsaved_work_in(Some(root.join("recovery")));
    let ui = start_window(&opening, args.is_empty(), config, Some(updates)).unwrap();
    if name == "start" {
        let path = ui.get_workbook_path();
        assert!(!ui.get_offer_open(), "saved before the update");
        // Ctrl+S saves a workbook that came back in its own file.
        assert_eq!(ui.get_can_replace(), !path.is_empty());
        let file = Path::new(path.as_str()).file_name().unwrap_or_default();
        let line = format!(
            "{}|{}|{}|{}|{}",
            file.to_string_lossy(),
            ui.get_active_sheet(),
            ui.get_zoom(),
            ui.get_address(),
            ui.get_message()
        );
        append(&root.join("opened"), &line);
        return;
    }
    ui.set_ui_rtl(false);
    ui.show().unwrap();
    match name.as_str() {
        "A" => {
            assert!(ui.invoke_action(EditAction::SelectSheet, 1));
            assert!(ui.invoke_action(EditAction::Zoom, 150));
            assert!(ui.invoke_navigate(4, 1, false));
        }
        "B" => assert!(ui.invoke_navigate(1, 0, false)),
        "C" => {
            ui.set_draft("42".into());
            assert!(ui.invoke_action(EditAction::Commit, 0));
            assert!(ui.get_dirty());
        }
        _ => {}
    }
    let timer = slint::Timer::default();
    let (weak, root) = (ui.as_weak(), root.to_owned());
    let (last, checked) = (RefCell::new(String::new()), Cell::new(false));
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(20),
        move || {
            // The event loop runs the timers once more before it ends. The
            // window has said its last word by then.
            if closed.load(Ordering::SeqCst) {
                return;
            }
            let ui = weak.unwrap();
            let state = format!(
                "{:?} asking={} frozen={} dirty={} {}",
                ui.get_update_phase(),
                ui.get_update_asking(),
                ui.get_update_installing(),
                ui.get_dirty(),
                ui.get_update_message()
            );
            if last.replace(state.clone()) != state {
                append(&log, &state);
            }
            act(&ui, &root, &name, &checked);
        },
    );
    slint::run_event_loop_until_quit().unwrap();
}

/// What the test asks of the window: a file that is taken away is an order.
fn act(ui: &JadawelEditor, root: &Path, name: &str, checked: &Cell<bool>) {
    let told = |what: &str| fs::remove_file(root.join(format!("{name}.{what}"))).is_ok();
    if name == "A" && !checked.replace(true) {
        ui.invoke_check_updates();
    }
    let ready = matches!(
        ui.get_update_phase(),
        UpdatePhase::Available | UpdatePhase::Blocked
    );
    if ready && told("update") {
        ui.invoke_install_update();
    }
    if ui.get_update_phase() == UpdatePhase::Waiting && told("cancel") {
        ui.invoke_dismiss_update();
    }
    if ui.get_update_asking() {
        if told("refuse") {
            ui.invoke_update_answer(false);
        } else if told("save") {
            let path = root.join("C.xlsx");
            ui.set_parameter(path.to_string_lossy().as_ref().into());
            assert!(ui.invoke_action(EditAction::Save, 0));
            ui.invoke_update_answer(true);
        }
    }
    if told("close") {
        slint::quit_event_loop().unwrap();
    }
}

// ---------------------------------------------------------------------------
// The test
// ---------------------------------------------------------------------------

struct App {
    root: PathBuf,
    windows: Vec<(String, Child)>,
}

impl App {
    fn new(name: &str) -> Self {
        // Windows can name the temporary folder in short, like RUNNER~1. The
        // Kit knows the windows of the app by the real path of the program.
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("jadawel-windows-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("install")).unwrap();
        fs::create_dir_all(root.join("staging")).unwrap();
        fs::copy(
            std::env::current_exe().unwrap(),
            root.join("install").join(EXE),
        )
        .unwrap();
        let mut book = Workbook::new("book.xlsx", SourceFormat::Xlsx);
        for name in ["One", "Two"] {
            book.sheets.push(Sheet::new(name));
        }
        let book = write_xlsx(&book).unwrap();
        for name in ["A", "B", "X"] {
            fs::write(root.join(format!("{name}.xlsx")), &book).unwrap();
        }
        Self {
            root,
            windows: vec![],
        }
    }

    fn start(&mut self, name: &str, version: &str, file: Option<&str>) {
        let mut command = Command::new(self.root.join("install").join(EXE));
        command
            .args(file.map(|f| self.root.join(f)))
            .env(ROOT, &self.root)
            .env(NAME, name)
            .env(VERSION, version)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        // A copy that was just written can be busy for a moment.
        let mut child = None;
        until("the window to start", || {
            child = command.spawn().ok();
            child.is_some()
        });
        self.windows.push((name.into(), child.unwrap()));
    }

    fn open(&mut self, name: &str, file: Option<&str>) {
        self.start(name, "0.1.0", file);
        self.until(name, if name == "A" { "is available" } else { "Idle" });
    }

    fn order(&self, order: &str) {
        fs::write(self.root.join(order), "").unwrap();
    }

    fn log(&self, name: &str) -> Vec<String> {
        lines(&self.root.join(format!("{name}.log")))
    }

    /// Wait until the last thing the window said contains `what`.
    fn until(&self, name: &str, what: &str) {
        let deadline = Instant::now() + PATIENCE;
        while !self.log(name).last().is_some_and(|l| l.contains(what)) {
            assert!(
                Instant::now() < deadline,
                "{name} never said {what:?}: {:#?}",
                self.log(name)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn running(&mut self) -> Vec<String> {
        self.windows
            .retain_mut(|(_, child)| child.try_wait().unwrap().is_none());
        self.windows.iter().map(|(name, _)| name.clone()).collect()
    }

    fn records(&self) -> usize {
        fs::read_dir(self.root.join("staging/reopen"))
            .into_iter()
            .flatten()
            .filter(|f| {
                let path = f.as_ref().unwrap().path();
                path.extension().is_some_and(|e| e == "json")
            })
            .count()
    }

    /// Wait until no window keeps a record. One that was just saving its record
    /// when the update was called off deletes it at its next look, and says
    /// nothing if it does both between two lines of its log.
    fn no_records(&self) {
        until("the records to go", || self.records() == 0);
    }

    /// Everything the starts of the new version opened, sorted.
    fn opened(&self) -> Vec<String> {
        let mut opened = lines(&self.root.join("opened"));
        opened.sort();
        opened
    }

    /// Everything known about the windows, for a test that failed.
    fn report(&mut self) {
        for (name, child) in &mut self.windows {
            let log = lines(&self.root.join(format!("{name}.log")));
            eprintln!("{name}: exit {:?}, said {log:#?}", child.try_wait());
        }
        let staging = self.root.join("staging");
        for folder in [staging.clone(), staging.join("reopen")] {
            let files = fs::read_dir(&folder)
                .map(|files| files.flatten().map(|f| f.file_name()).collect::<Vec<_>>());
            eprintln!("{}: {files:?}", folder.display());
        }
        eprintln!("opened: {:?}", self.opened());
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.report();
        }
        for (_, child) in &mut self.windows {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn lines(path: &Path) -> Vec<String> {
    let text = fs::read_to_string(path).unwrap_or_default();
    text.lines().map(Into::into).collect()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn every_window_comes_back_once_and_any_cancel_keeps_them_all() {
    let mut app = App::new("all");
    app.open("A", Some("A.xlsx"));
    app.open("B", Some("B.xlsx"));
    app.open("C", None);
    app.open("D", None);
    let everyone = ["A", "B", "C", "D"];

    // The user cancels in the window with unsaved work.
    app.order("A.update");
    app.until("C", "asking=true");
    // The others agreed. They take no edits and say why.
    app.until("B", "Another Jadawel window is updating");
    app.until("D", "frozen=true");
    app.order("C.refuse");
    app.until("A", "canceled in another Jadawel window");
    for name in everyone {
        app.until(name, "asking=false frozen=false");
    }
    app.until("C", "dirty=true");
    app.no_records();
    assert_eq!(app.running(), everyone);

    // The user cancels in the window that updates.
    app.order("A.update");
    app.until("C", "asking=true");
    app.until("A", "Checking the other Jadawel windows");
    app.order("A.cancel");
    app.until("A", "is available");
    for name in everyone {
        app.until(name, "asking=false frozen=false");
    }
    app.no_records();
    assert_eq!(app.running(), everyone);
    assert!(!app.root.join("replaced").exists());

    // This time the unsaved work is saved, and every window closes.
    app.order("A.update");
    app.until("C", "asking=true");
    app.order("C.save");
    until("every window to close", || app.running().is_empty());
    for name in everyone {
        assert_eq!(app.log(name).last().unwrap(), "closed for the update");
    }
    assert_eq!(lines(&app.root.join("replaced")).len(), 1);
    let copies = fs::read_dir(app.root.join("recovery")).unwrap().flatten();
    let mut copies = copies.map(|file| file.path());
    let copy = copies.find(|path| path.extension().is_some_and(|e| e == "xlsx"));
    assert_eq!(copy, None, "the work is saved");
    // The empty window has nothing to bring back.
    assert_eq!(app.records(), 3);

    // A file opened by hand brings nothing else with it.
    app.start("start", "0.2.0", Some("X.xlsx"));
    until("X to open", || app.running().is_empty());
    assert_eq!(app.opened(), ["X.xlsx|0|100|A1|"]);
    assert_eq!(app.records(), 3);
    fs::remove_file(app.root.join("opened")).unwrap();

    // The new version brings back the rest. One file is gone meanwhile.
    fs::remove_file(app.root.join("B.xlsx")).unwrap();
    app.start("start", "0.2.0", None);
    let expected = [
        "A.xlsx|1|150|B5|",
        "C.xlsx|0|100|A1|",
        "|0|100|A1|Could not open “\u{2068}B.xlsx\u{2069}”, which was open before the update. Check that the file is still in its place.",
    ];
    until("three windows", || app.opened().len() >= 3);
    assert_eq!(app.opened(), expected);
    until("the first of them to end", || app.running().is_empty());
    until("the records to go", || app.records() == 0);

    // The next start is an ordinary one.
    app.start("start", "0.2.0", None);
    until("the last start", || app.running().is_empty());
    assert_eq!(app.opened().len(), 4);
    assert!(app.opened().contains(&"|0|100|A1|".into()));
}

fn nothing_closes_while_the_records_cannot_be_written() {
    let mut app = App::new("records");
    fs::write(app.root.join("staging/reopen"), "in the way").unwrap();
    app.open("A", Some("A.xlsx"));
    app.open("B", Some("B.xlsx"));
    app.order("A.update");
    app.until("A", "Close the other Jadawel windows");
    app.until("A", "Waiting asking=false frozen=false");
    // B was not closed, and can be used.
    app.until("B", "asking=false frozen=false");
    assert_eq!(app.running(), ["A", "B"]);
    assert!(!app.root.join("replaced").exists());

    // The user closes it, and the update goes on by itself.
    app.order("B.close");
    until("both to end", || app.running().is_empty());
    assert_eq!(app.log("A").last().unwrap(), "closed for the update");
    assert_eq!(lines(&app.root.join("replaced")).len(), 1);
}
