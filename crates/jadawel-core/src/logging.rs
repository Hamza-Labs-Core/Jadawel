use std::borrow::Cow;
use std::io::{self, Write};
use std::path::Path;
pub use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter};

/// The logs that are kept, one for each day. Each start removes the older ones.
const MOST_LOGS: usize = 14;

/// Initializes structured tracing to both stderr and a rolling log file.
///
/// Keep the returned [`WorkerGuard`] alive for the duration of the process so
/// buffered log records flush cleanly on exit.
///
/// No folder of the user gets into the file, see [`without_folders`].
pub fn init_file_logging(log_dir: &Path, file_prefix: &str) -> io::Result<WorkerGuard> {
    std::fs::create_dir_all(log_dir)?;
    let file_appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(file_prefix)
        .build(log_dir)
        .map_err(io::Error::other)?;
    remove_older(log_dir, file_prefix);
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("jadawel=info,jadawel_core=info,jadawel_render=info,jadawel_slint=info")
    });

    let file_layer = fmt::layer()
        .with_writer(NoFolders(non_blocking))
        .with_ansi(false)
        .with_target(true)
        .with_thread_ids(true);

    let stderr_layer = fmt::layer().with_writer(std::io::stderr).with_target(true);

    let _ = tracing_subscriber::registry()
        .with(env_filter)
        .with(file_layer)
        .with(stderr_layer)
        .try_init();

    Ok(guard)
}

/// A log of one day, such as `jadawel.log.2026-12-23`.
pub fn is_log(name: &str, file_prefix: &str) -> bool {
    let day = name
        .strip_prefix(file_prefix)
        .and_then(|n| n.strip_prefix('.'));
    day.is_some_and(|day| {
        day.len() == 10
            && day.bytes().enumerate().all(|(i, b)| match i {
                4 | 7 => b == b'-',
                _ => b.is_ascii_digit(),
            })
    })
}

/// Keeps the last [`MOST_LOGS`] logs in `folder`. Other files are not counted and stay.
fn remove_older(folder: &Path, file_prefix: &str) {
    let mut logs: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_log(name, file_prefix))
        .collect();
    // The date in the name puts the latest first.
    logs.sort_unstable_by(|a, b| b.cmp(a));
    for name in logs.iter().skip(MOST_LOGS) {
        let _ = std::fs::remove_file(folder.join(name));
    }
}

/// Writes each record without the folders in it.
struct NoFolders<W>(W);

impl<'a, W: MakeWriter<'a>> MakeWriter<'a> for NoFolders<W> {
    type Writer = NoFolders<W::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        NoFolders(self.0.make_writer())
    }
}

/// `tracing_subscriber` writes a record with one call.
impl<W: Write> Write for NoFolders<W> {
    fn write(&mut self, record: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(record);
        self.0.write_all(without_folders(&text).as_bytes())?;
        Ok(record.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// `text` with only the file name of each full path. The other names say who the user is and
/// what they work on, and errors of the system or of a library may bring them along. A last
/// name without an extension may be a folder, so it goes too.
///
/// A folder may have spaces in its name, so nothing marks the end of a path that is not in
/// quotes. Everything up to the last separator in the line goes, which may take a few other
/// words with it, but never leaves a folder.
fn without_folders(text: &str) -> Cow<'_, str> {
    let Some(first) = path_start(text, 0) else {
        return Cow::Borrowed(text);
    };
    let mut out = String::with_capacity(text.len());
    let (mut done, mut next) = (0, Some(first));
    while let Some(start) = next {
        out.push_str(&text[done..start]);
        let end = path_end(text, start);
        // Our own errors say "I/O error" after the path.
        let path = &text[start..end];
        let names = path.find("I/O error").unwrap_or(path.len());
        let last = path[..names].rfind(['/', '\\']).map_or(0, |at| at + 1);
        let name = path[last..]
            .split([':', '('])
            .next()
            .unwrap_or("")
            .trim_end();
        let mut dots = name.split('.').skip(1);
        let file = dots.any(|end| end.starts_with(char::is_alphanumeric));
        done = start + last + if file { 0 } else { name.len() };
        next = path_start(text, end);
    }
    out.push_str(&text[done..]);
    Cow::Owned(out)
}

/// Where the next full path starts: `C:\`, `\\server`, `/home` or `file://`.
fn path_start(text: &str, from: usize) -> Option<usize> {
    let mut before = text[..from].chars().next_back();
    for (at, ch) in text[from..].char_indices() {
        let rest = &text.as_bytes()[from + at..];
        let drive = ch.is_ascii_alphabetic()
            && rest.get(1) == Some(&b':')
            && matches!(rest.get(2), Some(b'/' | b'\\'));
        let word = before.is_none_or(|c| !c.is_alphanumeric());
        let root = ch == '/'
            && rest.get(1).is_some_and(|b| !b.is_ascii_whitespace())
            && before.is_none_or(|c| c.is_whitespace() || "\"'`(<[{=,;".contains(c));
        if (word && (drive || rest.starts_with(b"file:/"))) || root || rest.starts_with(b"\\\\") {
            return Some(from + at);
        }
        before = Some(ch);
    }
    None
}

/// The end of the line, or the quotes that close the text that the path is in.
fn path_end(text: &str, start: usize) -> usize {
    let mut before = ' ';
    for (at, ch) in text[start..].char_indices() {
        if ch == '\n' || (ch == '"' && before != '\\') {
            return start + at;
        }
        before = ch;
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_oldest_logs_go() {
        let dir = std::env::temp_dir().join(format!("jadawel-most-logs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = |day: usize| dir.join(format!("a.log.2026-12-{day:02}"));
        let others = ["a.log.2026-12-01.bak", "a.log", "b.log.2026-12-01"];
        for name in others {
            std::fs::write(dir.join(name), "kept").unwrap();
        }
        for day in 1..=MOST_LOGS + 2 {
            std::fs::write(log(day), "log").unwrap();
        }
        remove_older(&dir, "a.log");
        assert!(!log(1).exists() && !log(2).exists());
        assert!((3..=MOST_LOGS + 2).all(|day| log(day).exists()));
        assert!(others.iter().all(|name| dir.join(name).exists()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn no_folder_is_left_in_a_record() {
        for (text, logged) in [
            (
                r"open C:\Users\Omar Ali\My work\pay.xlsx: denied",
                "open pay.xlsx: denied",
            ),
            (r"open D:/a b/c.xlsx", "open c.xlsx"),
            (r"open \\server\Omar\c.xlsx", "open c.xlsx"),
            (r"open \\?\C:\Omar\c.xlsx", "open c.xlsx"),
            (
                "open /home/عمر/My work/ملف.xlsx: denied",
                "open ملف.xlsx: denied",
            ),
            ("open file:///home/omar/c.xlsx", "open c.xlsx"),
            // As `Debug` writes it.
            (
                r#"error="C:\\Users\\Omar\\c.xlsx" path='/a/b' n=1"#,
                r#"error="c.xlsx" path='"#,
            ),
            (
                r"Error opening C:\Omar\c.xlsx: I/O error: denied",
                "Error opening c.xlsx: I/O error: denied",
            ),
            (r"in C:\Users\Omar: denied", "in : denied"),
            (r#"in "C:\Users\Omar Ali" n=1"#, r#"in "" n=1"#),
            ("in /home/omar (os error 5).", "in  (os error 5)."),
            ("rename /a/x.tmp to /b/y.xlsx", "rename y.xlsx"),
            (
                "first /a/b.xlsx\nsecond /c/d.xlsx\n",
                "first b.xlsx\nsecond d.xlsx\n",
            ),
        ] {
            assert_eq!(without_folders(text), logged);
        }
    }

    #[test]
    fn other_text_stays() {
        for text in [
            "2026-12-23T10:00:00Z  INFO ThreadId(01) jadawel_core::parser: rows=3",
            "I/O error: denied (os error 5)",
            "part=xl/worksheets/sheet1.xml",
            "feed https://github.com/Hamza-Labs-Core/Jadawel/releases",
            "1 / 2, 50%/s and دفتر",
        ] {
            assert_eq!(without_folders(text), text);
        }
    }
}
