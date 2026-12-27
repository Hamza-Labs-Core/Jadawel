// SPDX-License-Identifier: MPL-2.0
//! Copy, cut and paste through the clipboard of the operating system.
//!
//! These replace whatever is on the clipboard, so they are for machines that nobody
//! uses: they need both `--ignored` and `JADAWEL_TEST_SYSTEM_CLIPBOARD=1`, which only
//! the CI workflow sets.
#[path = "support/platform.rs"]
mod test_platform;

use jadawel_core::{model::MergedRange, EditSession, StylePatch};
use jadawel_slint::{
    bind_editor_with_clipboard, ClipboardProvider, EditAction as A, JadawelEditor, SystemClipboard,
};
use slint::{ComponentHandle, LogicalSize};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ALLOWED: &str = "JADAWEL_TEST_SYSTEM_CLIPBOARD";
#[cfg(not(target_os = "macos"))]
const BUSY: &str = "Could not paste. The clipboard is not available right now.";

fn allowed() {
    assert!(
        std::env::var(ALLOWED).as_deref() == Ok("1"),
        "this test replaces what is on the clipboard, so it runs only where {ALLOWED}=1"
    );
}

fn window(session: EditSession) -> JadawelEditor {
    let w = JadawelEditor::new().unwrap();
    bind_editor_with_clipboard(&w, session, None, Arc::new(SystemClipboard)).unwrap();
    w.window().set_size(LogicalSize::new(1360., 840.));
    w.set_ui_rtl(false);
    w
}

fn session(cells: &[(u32, u32, &str)]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for &(r, c, raw) in cells {
        s.set_cell_input(0, r, c, raw).unwrap();
    }
    s
}

#[track_caller]
fn select(w: &JadawelEditor, from: (i32, i32), to: (i32, i32)) {
    w.invoke_jump("first".into(), false);
    if from != (0, 0) {
        assert!(w.invoke_navigate(from.0, from.1, false));
    }
    if from != to {
        assert!(w.invoke_navigate(to.0 - from.0, to.1 - from.1, true));
    }
}

#[track_caller]
fn cell(w: &JadawelEditor, row: i32, col: i32) -> String {
    select(w, (row, col), (row, col));
    w.get_draft().to_string()
}

/// Paste, which has to end in reasonable time whatever the clipboard does.
#[track_caller]
fn paste(w: &JadawelEditor, at: (i32, i32)) -> (bool, String) {
    select(w, at, at);
    let started = Instant::now();
    let done = w.invoke_action(A::Paste, 0);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(20), "pasting took {took:?}");
    (done, w.get_message().to_string())
}

#[track_caller]
fn pasted(w: &JadawelEditor, at: (i32, i32)) {
    let got = paste(w, at);
    if got != (true, String::new()) {
        panic!("paste gave {got:?}; {}", clipboard_now());
    }
}

/// What the clipboard holds, for the message of a failed test.
fn clipboard_now() -> String {
    #[cfg(all(unix, not(target_os = "macos")))]
    let types = std::process::Command::new("timeout")
        .args([
            "5",
            "xclip",
            "-selection",
            "clipboard",
            "-o",
            "-t",
            "TARGETS",
        ])
        .output();
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let types = "";
    format!("then: {:?}, offered: {types:?}", SystemClipboard.read())
}

fn put_text(text: &str) {
    SystemClipboard.set_text(text).unwrap();
}

/// One test, because the clipboard is one for the whole machine.
#[test]
#[ignore = "replaces what is on the clipboard"]
fn the_system_clipboard() {
    allowed();
    test_platform::init_platform(false);
    cells_go_to_another_window();
    large_ranges_go_through();
    cut_cells_move_once();
    other_apps_read_the_text();
    a_copy_after_its_window_and_its_program_are_gone();
    an_empty_clipboard_gives_a_message();
    #[cfg(windows)]
    {
        excel_for_windows();
        another_app_holds_the_clipboard();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        a_table_of_another_app();
        plain_text_of_another_app();
        another_app_does_not_answer();
    }
}

fn cells_go_to_another_window() {
    let mut s = session(&[
        (0, 0, "4"),
        (0, 1, "=A1*2"),
        (1, 0, "المبيعات \"الشهرية\" <٢>"),
        (1, 1, "00123x"),
        (2, 0, "merged"),
    ]);
    let bold = StylePatch {
        bold: Some(true),
        num_fmt_code: Some(Some("#,##0.0 \"ر.س\"".into())),
        ..Default::default()
    };
    s.set_range_style(0, 0, 0, 0, 1, &bold).unwrap();
    s.merge_cells(0, 2, 0, 3, 1).unwrap();
    let from = window(s);
    select(&from, (0, 0), (3, 1));
    from.invoke_copy_selection();
    assert_eq!(from.get_message(), "");

    let content = SystemClipboard.read().unwrap();
    let text = content.text.expect("text for other apps");
    assert!(text.contains("المبيعات"), "{text}");
    let html = content.html.expect("a table for other apps");
    assert!(jadawel_core::clipboard::marker_of(&html).is_some());

    // The window that it was copied in, and one that only has the clipboard.
    let other = window(session(&[]));
    for w in [&from, &other] {
        pasted(w, (5, 2));
        assert_eq!(cell(w, 5, 2), "4");
        assert_eq!(cell(w, 5, 3), "=C6*2");
        assert_eq!(cell(w, 6, 2), "المبيعات \"الشهرية\" <٢>");
        assert_eq!(cell(w, 6, 3), "00123x");
        assert_eq!(cell(w, 7, 2), "merged");
        assert!(w.get_merged());
        assert!(!cell(w, 5, 3).is_empty() && w.get_bold());
    }
    // Text alone takes the place of the table.
    put_text("7\t=1+1\nنص\t");
    pasted(&other, (20, 0));
    assert_eq!(cell(&other, 20, 0), "7");
    assert_eq!(cell(&other, 21, 0), "نص");
}

fn large_ranges_go_through() {
    // As a table with formats, and as text alone.
    for (rows, cols) in [(2_000u32, 20u32), (24_000, 10)] {
        let mut text = String::new();
        for r in 0..rows {
            let line: Vec<_> = (0..cols)
                .map(|c| format!("خلية {}", r * cols + c))
                .collect();
            text.push_str(&line.join("\t"));
            text.push('\n');
        }
        let mut s = session(&[]);
        let clip = jadawel_core::Clip::from_text(&text).unwrap();
        s.paste(
            0,
            MergedRange::clamped(0, 0, 0, 0),
            &clip,
            jadawel_core::PasteMode::All,
        )
        .unwrap();
        let from = window(s);
        let last = (rows as i32 - 1, cols as i32 - 1);
        select(&from, (0, 0), last);
        from.invoke_copy_selection();
        assert_eq!(from.get_message(), "");
        let to = window(session(&[]));
        pasted(&to, (0, 0));
        assert_eq!(
            cell(&to, last.0, last.1),
            format!("خلية {}", rows * cols - 1)
        );
        assert_eq!(cell(&to, last.0, 0), format!("خلية {}", (rows - 1) * cols));
    }
}

fn cut_cells_move_once() {
    let w = window(session(&[(0, 0, "4"), (0, 1, "=A1*2")]));
    select(&w, (0, 0), (0, 0));
    assert!(w.invoke_action(A::Cut, 0));
    pasted(&w, (3, 3));
    assert_eq!(cell(&w, 0, 0), "");
    assert_eq!(cell(&w, 0, 1), "=D4*2");
    assert_eq!(paste(&w, (5, 5)), (false, "Nothing to paste.".into()));
}

/// What a program that knows nothing of Jadawel gets.
fn other_apps_read_the_text() {
    let (program, args): (&str, &[&str]) = if cfg!(windows) {
        (
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-Clipboard -Raw",
            ],
        )
    } else if cfg!(target_os = "macos") {
        ("pbpaste", &[])
    } else {
        ("xclip", &["-selection", "clipboard", "-o"])
    };
    let w = window(session(&[(0, 0, "4"), (0, 1, "=A1*2"), (1, 0, "دفتر")]));
    select(&w, (0, 0), (1, 1));
    w.invoke_copy_selection();
    let output = std::process::Command::new(program)
        .args(args)
        .env("LC_ALL", "en_US.UTF-8")
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap().replace('\r', "");
    assert!(
        text.starts_with("4\t8\nدفتر"),
        "{text:?} {:?}",
        output.stderr
    );
}

fn a_copy_after_its_window_and_its_program_are_gone() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let mut program = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "copies_and_leaves", "--nocapture"])
        .env("JADAWEL_COPY_AND_LEAVE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(program.stdout.take().unwrap()).lines();
    assert!(lines.any(|line| line.unwrap().contains("copied")));
    // Only the window is closed.
    let w = window(session(&[]));
    pasted(&w, (0, 0));
    assert_eq!(cell(&w, 0, 1), "=A1*2");
    drop(program.stdin.take());
    lines.for_each(drop);
    assert!(program.wait().unwrap().success());
    if cfg!(any(windows, target_os = "macos")) {
        pasted(&w, (4, 0));
        assert_eq!(cell(&w, 4, 1), "=A5*2");
    } else {
        // Without a clipboard manager, X11 has nothing left.
        assert_eq!(paste(&w, (4, 0)), (false, "Nothing to paste.".into()));
    }
}

/// The other program of [`a_copy_after_its_window_and_its_program_are_gone`].
#[test]
#[ignore = "started by another test"]
fn copies_and_leaves() {
    if std::env::var_os("JADAWEL_COPY_AND_LEAVE").is_none() {
        return;
    }
    allowed();
    test_platform::init_platform(false);
    let w = window(session(&[(0, 0, "4"), (0, 1, "=A1*2")]));
    select(&w, (0, 0), (0, 1));
    w.invoke_copy_selection();
    assert_eq!(w.get_message(), "");
    drop(w);
    println!("copied");
    let _ = std::io::stdin().read_line(&mut String::new());
}

fn an_empty_clipboard_gives_a_message() {
    let w = window(session(&[(0, 0, "4")]));
    select(&w, (0, 0), (0, 0));
    w.invoke_copy_selection();
    arboard::Clipboard::new().unwrap().clear().unwrap();
    assert_eq!(paste(&w, (2, 2)), (false, "Nothing to paste.".into()));
    // Copying again is all it takes.
    select(&w, (0, 0), (0, 0));
    w.invoke_copy_selection();
    pasted(&w, (2, 2));
    assert_eq!(cell(&w, 2, 2), "4");
}

/// The formats that Excel offers, as recorded from it.
#[cfg(windows)]
fn excel_for_windows() {
    use clipboard_win::{raw, register_format, Clipboard};
    const XML: &str = include_str!("../../jadawel-core/tests/fixtures/excel-spreadsheet.xml");
    const HTML: &str = include_str!("../../jadawel-core/tests/fixtures/excel-table.html");
    let header = |a: usize, b: usize| {
        format!("Version:1.0\r\nStartHTML:{a:010}\r\nEndHTML:{b:010}\r\nStartFragment:{a:010}\r\nEndFragment:{b:010}\r\n")
    };
    let start = header(0, 0).len();
    let html = format!("{}{HTML}\0", header(start, start + HTML.len()));
    let xml = format!("{XML}\0");
    // Larger than what is read of one form.
    let large = " ".repeat(33 * 1024 * 1024);
    for (with_xml, xml) in [(true, xml.as_str()), (false, ""), (true, large.as_str())] {
        let read = with_xml && xml.len() < large.len();
        {
            let _open = Clipboard::new_attempts(10).unwrap();
            raw::empty().unwrap();
            let put = |name: &str, bytes: &[u8]| {
                raw::set_without_clear(register_format(name).unwrap().get(), bytes).unwrap();
            };
            // Binary formats come first, and are not for us.
            put("Biff12", &[0x50, 0x4b, 3, 4, 0, 0]);
            if with_xml {
                put("XML Spreadsheet", xml.as_bytes());
            }
            put("HTML Format", html.as_bytes());
            let text = "4,018\r\n".repeat(10);
            raw::set_string_with(&text, clipboard_win::options::NoClear).unwrap();
        }
        let w = window(session(&[]));
        select(&w, (0, 0), (0, 0));
        assert!(w.invoke_action(A::Paste, 0), "{}", w.get_message());
        let unread = w
            .get_message()
            .starts_with("The full copy could not be read");
        assert_eq!(unread, with_xml && !read, "{}", w.get_message());
        // The value is 4018, and the format that came with it is a percentage.
        let total = if read { "=C4*D4+$G$1" } else { "401800%" };
        assert_eq!(cell(&w, 3, 4), total);
        assert_eq!(cell(&w, 2, 1), "فرع <A> & \"B\"");
        assert!(w.get_bold());
        assert_eq!(cell(&w, 4, 1), "00123");
        assert_eq!(cell(&w, 7, 1), "merged");
        assert!(w.get_merged());
    }
}

/// Another program has the clipboard open and does not let go of it.
#[cfg(windows)]
fn another_app_holds_the_clipboard() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let w = window(session(&[(0, 0, "4")]));
    put_text("5");
    let mut holder = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "holder", "--nocapture"])
        .env("JADAWEL_HOLD_CLIPBOARD", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(holder.stdout.take().unwrap()).lines();
    assert!(lines.any(|line| line.unwrap().contains("holding")));
    assert_eq!(paste(&w, (2, 2)), (false, BUSY.into()));
    select(&w, (0, 0), (0, 0));
    w.invoke_copy_selection();
    assert_eq!(
        w.get_message(),
        "Could not copy. The clipboard is not available right now."
    );
    assert!(!w.invoke_action(A::Paste, 0));
    drop(holder.stdin.take());
    lines.for_each(drop);
    assert!(holder.wait().unwrap().success());
    pasted(&w, (2, 2));
    assert_eq!(cell(&w, 2, 2), "5");
}

/// The other program of [`another_app_holds_the_clipboard`].
#[cfg(windows)]
#[test]
#[ignore = "started by another test"]
fn holder() {
    if std::env::var_os("JADAWEL_HOLD_CLIPBOARD").is_none() {
        return;
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetDesktopWindow() -> clipboard_win::types::HWND;
    }
    allowed();
    // With a window, as other programs do. Windows lets two programs in at once if
    // neither names one.
    // SAFETY: it takes nothing and only returns a handle.
    let desktop = unsafe { GetDesktopWindow() };
    let _open = clipboard_win::Clipboard::new_attempts_for(desktop, 100).unwrap();
    println!("holding");
    let _ = std::io::stdin().read_line(&mut String::new());
}

/// A table of Excel's size and style, sent by another program through the X server.
#[cfg(all(unix, not(target_os = "macos")))]
fn a_table_of_another_app() {
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../jadawel-core/tests/fixtures/excel-table.html"
    );
    let mut owner = std::process::Command::new("xclip")
        .args([
            "-selection",
            "clipboard",
            "-t",
            "text/html",
            "-quiet",
            "-i",
            file,
        ])
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !matches!(SystemClipboard.read().unwrap().html, Some(html) if html.contains("00123")) {
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(50));
    }
    let w = window(session(&[]));
    pasted(&w, (0, 0));
    assert_eq!(cell(&w, 2, 1), "فرع <A> & \"B\"");
    assert!(w.get_bold());
    assert_eq!(cell(&w, 4, 1), "00123");
    assert_eq!(cell(&w, 7, 1), "merged");
    assert!(w.get_merged());
    owner.kill().unwrap();
    owner.wait().unwrap();
}

/// `xclip` answers every request with the one type it has, also when asked for a table, and
/// may take the clipboard in the middle of a read.
#[cfg(all(unix, not(target_os = "macos")))]
fn plain_text_of_another_app() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let copy = |kind: &[&str], what: &[u8]| {
        let mut owner = Command::new("xclip")
            .args(["-selection", "clipboard", "-quiet", "-i"])
            .args(kind)
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        owner.stdin.take().unwrap().write_all(what).unwrap();
        owner
    };
    let w = window(session(&[]));
    for round in 0..20 {
        let copied = format!("دفتر\t{round}\n00123\tx");
        let mut owner = copy(&[], copied.as_bytes());
        // No read fails while the clipboard changes hands.
        let started = Instant::now();
        loop {
            let content = SystemClipboard.read();
            match &content {
                Ok(content) if content.text.as_deref() == Some(&copied) => break,
                Ok(_) => {}
                Err(error) => panic!("round {round}: {error}; {}", clipboard_now()),
            }
            let waited = started.elapsed();
            assert!(
                waited < Duration::from_secs(20),
                "round {round}: {content:?}"
            );
        }
        let got = paste(&w, (0, 0));
        let ok = got == (true, String::new());
        assert!(ok, "round {round}: {got:?}; {}", clipboard_now());
        let cells = [(0, 0), (0, 1), (1, 1)].map(|(row, col)| cell(&w, row, col));
        assert_eq!(cells, ["دفتر", &round.to_string(), "x"], "round {round}");
        owner.kill().unwrap();
        owner.wait().unwrap();
    }
    // An image is nothing to paste here, and not a clipboard that is busy.
    let mut owner = copy(&["-t", "image/png"], &[0x89, b'P', b'N', b'G']);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(owner.try_wait().unwrap(), None);
    assert_eq!(paste(&w, (5, 5)), (false, "Nothing to paste.".into()));
    owner.kill().unwrap();
    owner.wait().unwrap();
}

/// On X11 a copy stays with the app it was made in, which may be stuck or gone.
#[cfg(all(unix, not(target_os = "macos")))]
fn another_app_does_not_answer() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    // Not `xclip`: it ends when it answers a program that has stopped waiting.
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "copies_and_leaves", "--nocapture"])
        .env("JADAWEL_COPY_AND_LEAVE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(owner.stdout.take().unwrap()).lines();
    assert!(lines.any(|line| line.unwrap().contains("copied")));
    let w = window(session(&[]));
    pasted(&w, (0, 0));
    let signal = |name: &str| {
        let id = owner.id().to_string();
        assert!(Command::new("kill")
            .args([name, &id])
            .status()
            .unwrap()
            .success());
    };
    signal("-STOP");
    assert_eq!(paste(&w, (2, 2)), (false, BUSY.into()));
    // A second try does not wait behind the first.
    assert_eq!(paste(&w, (2, 2)), (false, BUSY.into()));
    signal("-CONT");
    let started = Instant::now();
    while SystemClipboard.read().is_err() {
        assert!(started.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(100));
    }
    pasted(&w, (2, 2));
    assert_eq!(cell(&w, 2, 3), "=C3*2");
    owner.kill().unwrap();
    owner.wait().unwrap();
    assert_eq!(paste(&w, (3, 3)), (false, "Nothing to paste.".into()));
}
