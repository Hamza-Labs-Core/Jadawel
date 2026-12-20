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
    let mut child = Command::new(EXE)
        .args(args)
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
