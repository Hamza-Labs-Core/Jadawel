//! The app as it is started. On Windows it is a GUI program, with no console
//! window of its own; the command line still writes to its streams, and an
//! error still reaches standard error and ends the app.
use std::{
    ffi::OsStr,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

const EXE: &str = env!("CARGO_BIN_EXE_jadawel");

/// Runs the app with its three streams redirected, as a script does, and
/// waits for it to end. A window or a message box left open fails the test.
fn run<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    finish(Command::new(EXE).args(args))
}

fn finish(command: &mut Command) -> Output {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            panic!("the app did not end: it waits on a window or a message box");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

/// The app is a GUI program on Windows: started from the Start menu, it
/// opens no console window. The subsystem is a field of the PE header.
#[cfg(windows)]
#[test]
fn the_app_is_a_gui_program_on_windows() {
    let exe = std::fs::read(EXE).unwrap();
    let word = |at: usize| u16::from_le_bytes([exe[at], exe[at + 1]]);
    // The PE header is where the DOS header says, at 0x3c.
    let pe = u32::from_le_bytes(exe[0x3c..0x40].try_into().unwrap()) as usize;
    assert_eq!(&exe[pe..pe + 4], b"PE\0\0");
    // After the signature (4 bytes) and the COFF header (20), the optional
    // header holds the subsystem at 68: 2 is GUI, 3 is the console.
    assert_eq!(word(pe + 4 + 20 + 68), 2, "{EXE} opens a console window");
}

#[test]
fn hub_flags_with_more_arguments_still_use_the_normal_cli() {
    for flag in ["--hub-select", "--hub-request", "--hub-recent"] {
        let help = run([flag, "--help"]);
        assert!(help.status.success());
        assert!(String::from_utf8_lossy(&help.stdout).contains("USAGE:"));
        let edit = run(["edit", flag]);
        assert!(!edit.status.success());
        assert!(String::from_utf8_lossy(&edit.stderr).contains("usage: jadawel edit"));
    }
}

#[test]
fn the_command_line_writes_to_its_streams() {
    let help = run(["new", "--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("usage: jadawel new"));

    let dir = std::env::temp_dir().join(format!("jadawel-launch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (xlsx, csv) = (dir.join("arabic.xlsx"), dir.join("arabic.csv"));
    let _ = std::fs::remove_file(&xlsx);
    let _ = std::fs::remove_file(&csv);
    let made = run([OsStr::new("new"), OsStr::new("--rtl"), xlsx.as_os_str()]);
    assert!(made.status.success(), "{made:?}");
    let exported = run([
        OsStr::new("export"),
        OsStr::new("--format=csv"),
        xlsx.as_os_str(),
        OsStr::new("-o"),
        csv.as_os_str(),
    ]);
    assert!(exported.status.success(), "{exported:?}");
    assert!(csv.exists());
    let _ = std::fs::remove_file(&xlsx);
    let _ = std::fs::remove_file(&csv);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn an_error_reaches_standard_error_and_ends_the_app() {
    // A command of the terminal.
    let usage = run(["export"]);
    assert!(!usage.status.success());
    assert!(String::from_utf8_lossy(&usage.stderr).contains("usage: jadawel export"));
    // Starts of the window: with standard error redirected there is no
    // message box to wait on.
    let missing = std::env::temp_dir().join(format!("jadawel-none-{}.xlsx", std::process::id()));
    let _ = std::fs::remove_file(&missing);
    let failed = run([missing.as_os_str()]);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("Error opening"));
    let editor = run(["edit", "--no-such-option"]);
    assert!(!editor.status.success());
    assert!(String::from_utf8_lossy(&editor.stderr).contains("usage: jadawel edit"));
}

/// The log says what happened to a file, but not where it is.
#[test]
fn the_log_has_no_folders() {
    let root = std::env::temp_dir().join(format!("jadawel-no-folders-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let temp = root.join("temp");
    // One without a space and one with, as both are common.
    let folder = root.join("Zubayda").join("Secret plan خاص");
    let data = root.join("data");
    let logs = if cfg!(target_os = "macos") {
        data.join("Library/Application Support/Jadawel/logs")
    } else {
        data.join("Jadawel").join("logs")
    };
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    // The log of an earlier version.
    let old = temp.join("jadawel-logs");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("jadawel.log.2026-12-20"), "pay.xlsx").unwrap();
    let run = |args: &[&OsStr], level: &str| {
        let mut app = Command::new(EXE);
        app.args(args).env("RUST_LOG", level);
        for name in ["TMPDIR", "TEMP", "TMP"] {
            app.env(name, &temp);
        }
        for name in [
            "LOCALAPPDATA",
            "APPDATA",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "HOME",
        ] {
            app.env(name, &data);
        }
        finish(&mut app)
    };
    let logged = || -> String {
        let files = std::fs::read_dir(&logs).unwrap();
        files
            .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
            .collect()
    };
    let (sheet, csv, png) = (
        folder.join("pay.xlsx"),
        folder.join("pay.csv"),
        folder.join("pay.png"),
    );
    let not_a_sheet = folder.join("broken.xlsx");
    std::fs::write(&not_a_sheet, "no").unwrap();
    let missing = folder.join("missing.xlsx");
    let word = OsStr::new;
    for level in ["info", "trace"] {
        // Save, open and export.
        let new = [word("new"), word("--force"), sheet.as_os_str()];
        assert!(run(&new, level).status.success());
        let render = [sheet.as_os_str(), word("--render-png"), png.as_os_str()];
        assert!(run(&render, level).status.success());
        let export = [
            word("export"),
            word("--force"),
            sheet.as_os_str(),
            word("-o"),
            csv.as_os_str(),
        ];
        assert!(run(&export, level).status.success());
        // Saving over a file, and opening what is not there or not a sheet.
        assert!(!run(&[word("new"), sheet.as_os_str()], level)
            .status
            .success());
        for file in [&missing, &not_a_sheet] {
            let failed = run(&[file.as_os_str()], level);
            assert!(!failed.status.success());
            // The person who opened it still sees where it is.
            let shown = String::from_utf8_lossy(&failed.stderr).into_owned();
            assert!(shown.contains("Zubayda"), "{shown}");
        }
    }
    assert!(!old.exists(), "the old log stays behind");
    let log = logged();
    assert!(log.contains("opening spreadsheet file"), "{log}");
    assert!(log.contains("could not open the window"), "{log}");
    for name in ["Zubayda", "Secret", "خاص", "jadawel-no-folders"] {
        assert!(!log.contains(name), "{name} is in the log: {log}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// The steps of the CI workflow, each with its own lines.
fn ci_steps(workflow: &str) -> Vec<String> {
    let mut steps = vec![String::new()];
    for line in workflow.lines() {
        if line.starts_with("      - ") {
            steps.push(String::new());
        }
        let step = steps.last_mut().unwrap();
        step.push_str(line);
        step.push('\n');
    }
    steps
}

/// The lines of one job of the CI workflow.
fn ci_job(workflow: &str, name: &str) -> String {
    let start = format!("  {name}:");
    let lines: Vec<&str> = workflow
        .lines()
        .skip_while(|line| *line != start)
        .skip(1)
        .take_while(|line| !line.starts_with("  ") || line.starts_with("   ") || line.is_empty())
        .collect();
    assert!(!lines.is_empty(), "no job {name} in ci.yml");
    lines.join("\n")
}

const CI: &str = include_str!("../../../.github/workflows/ci.yml");
const WORKSPACE: &str = include_str!("../../../Cargo.toml");

/// A pull request reads the cache of main and saves none of its own: those
/// push the cache of main out of the space that GitHub gives.
#[test]
fn only_main_saves_the_ci_cache() {
    let caches: Vec<String> = ci_steps(CI)
        .into_iter()
        .filter(|step| step.contains("uses: Swatinem/rust-cache@"))
        .collect();
    assert!(!caches.is_empty());
    for step in caches {
        assert!(
            step.contains("save-if: ${{ github.ref == 'refs/heads/main' }}"),
            "{step}"
        );
    }
}

/// With one package alone, cargo chooses other features and compiles the
/// windows again for a single test.
#[test]
fn ci_runs_single_release_tests_with_the_features_of_the_workspace() {
    let single: Vec<&str> = CI
        .lines()
        .filter(|line| line.contains("cargo test --release") && line.contains(" --test "))
        .collect();
    assert!(!single.is_empty());
    for line in single {
        assert!(
            line.contains(" --workspace ") && !line.contains(" -p "),
            "{line}"
        );
    }
}

/// Libraries of others are optimized in debug builds. Our own code is not, and
/// nothing turns off its assertions and overflow checks.
#[test]
fn debug_builds_optimize_only_the_libraries_of_others() {
    let workspace = WORKSPACE.replace('\r', "");
    let (_, profile) = workspace
        .split_once("[profile.dev.package.\"*\"]\n")
        .expect("a profile for the libraries of others");
    let profile = profile.split("\n[").next().unwrap();
    assert!(
        profile.lines().any(|line| line == "opt-level = 2"),
        "{profile}"
    );
    assert!(!workspace.contains("[profile.dev]"));
    assert!(!workspace.contains("[profile.test"));
    assert!(!workspace.contains("debug-assertions"));
    assert!(!workspace.contains("overflow-checks"));
}

#[test]
fn ci_builds_are_quick_to_compile() {
    let release = ci_job(CI, "build-and-test");
    for setting in [
        "CARGO_PROFILE_RELEASE_OPT_LEVEL: \"2\"",
        "CARGO_PROFILE_RELEASE_LTO: \"false\"",
        "CARGO_PROFILE_RELEASE_CODEGEN_UNITS: \"16\"",
    ] {
        assert!(release.contains(setting), "{setting}");
    }
    let debug = ci_job(CI, "debug-tests");
    for setting in [
        "CARGO_PROFILE_DEV_DEBUG: \"0\"",
        "CARGO_PROFILE_TEST_DEBUG: \"0\"",
        "CARGO_INCREMENTAL: \"0\"",
    ] {
        assert!(debug.contains(setting), "{setting}");
    }
}

/// The jobs of the platforms build for debugging only for the crash and memory
/// check. To optimize all libraries for it takes longer than it saves; the
/// debug-tests job, which runs every test, has them optimized.
#[test]
fn the_debug_crash_check_does_not_optimize_the_libraries() {
    let setting = "--config 'profile.dev.package.\"*\".opt-level=0'";
    let steps = ci_steps(CI);
    let step = steps
        .iter()
        .find(|step| step.contains("- name: Build and run debug crash & memory check"))
        .expect("the debug crash and memory check");
    // Other shells may take the inner quotes away.
    assert!(step.contains("shell: bash"), "{step}");
    let commands: Vec<&str> = step
        .lines()
        .filter(|line| line.trim_start().starts_with("cargo "))
        .collect();
    assert!(!commands.is_empty(), "{step}");
    // All of them: with other settings, cargo compiles everything again.
    for command in commands {
        assert!(command.contains(setting), "{command}");
    }
    assert!(!ci_job(CI, "debug-tests").contains("opt-level"));
}
