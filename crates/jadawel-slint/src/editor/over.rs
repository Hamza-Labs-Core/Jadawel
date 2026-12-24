// SPDX-License-Identifier: MPL-2.0
//! Save as and Export to a file that may be there already. The system's window
//! has asked about the file as it was then, so nothing that another program
//! writes from the start of the save on is replaced.
use std::path::Path;

#[cfg(windows)]
use jadawel_core::write::copy_download_mark;
use jadawel_core::write::{same_file_identity, write_bytes_atomic};
#[cfg(windows)]
use jadawel_core::ExcelKind;
use jadawel_core::{JadawelError, Result};
use maktab_kit::store::{self, Refused};

/// Why nothing was written.
#[derive(Debug)]
pub(super) enum Unwritten {
    /// In the words for the person.
    Told(String),
    Error(JadawelError),
}

/// What the file holds that may be replaced, or nothing when none is there.
/// To be asked before the workbook is packed, which can take a while.
pub(super) fn seen(path: &Path, replace: bool) -> Result<Option<Vec<u8>>> {
    if !replace {
        return Ok(None);
    }
    match store::retry_while_in_use(|| std::fs::read(path)) {
        Ok(now) => Ok(Some(now)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Write the file. Gives what to tell when another version was kept beside it.
/// `source` is the open file, which only a plain save replaces.
pub(super) fn write(
    path: &Path,
    bytes: &[u8],
    seen: Option<Vec<u8>>,
    source: Option<&Path>,
    replace: bool,
    rtl: bool,
) -> std::result::Result<Option<String>, Unwritten> {
    let Some(seen) = seen else {
        return match write_bytes_atomic(bytes, path, source, false) {
            Ok(()) => Ok(None),
            // It came after the look.
            Err(_) if replace && path.exists() => Err(Unwritten::Told(changed(rtl).into())),
            Err(error) => Err(Unwritten::Error(error)),
        };
    };
    if source.is_some_and(|source| same_file_identity(source, path)) {
        return Err(Unwritten::Error(JadawelError::SecurityLimit(
            "refusing to overwrite protected input workbook".into(),
        )));
    }
    // The writer itself compares what it reads back with `bytes`.
    let done = store::replace(path, bytes, |now| now == seen, |_| true, rtl);
    // The replaced file gives its own marks to the new one, but what comes from
    // a downloaded workbook has to stay marked as downloaded.
    #[cfg(windows)]
    if let (Ok(()) | Err(Refused::Kept(_)), Some(source), Some(_)) =
        (&done, source, ExcelKind::of(path))
    {
        copy_download_mark(source, path);
    }
    match done {
        Ok(()) => Ok(None),
        // It was saved, and another version is beside it.
        Err(kept @ Refused::Kept(_)) => Ok(Some(kept.message(rtl))),
        // There is no question here: the system's window asks the next time.
        Err(Refused::Changed | Refused::Busy) => Err(Unwritten::Told(changed(rtl).into())),
        Err(refused) => Err(Unwritten::Told(refused.message(rtl))),
    }
}

fn changed(rtl: bool) -> &'static str {
    if rtl {
        "غيّر برنامج آخر هذا الملف أثناء الحفظ، فلم يُستبدل. احفظ مرة أخرى لاستبداله، أو اختر اسمًا آخر."
    } else {
        "Another program changed that file while you were saving, so it was not replaced. Save again to replace it, or choose another name."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_the_file_that_was_seen_is_replaced() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["book.xlsx", "book.csv"] {
            let path = folder.path().join(name);
            fs::write(&path, "before").unwrap();
            let look = seen(&path, true).unwrap();
            // Another program saves while the workbook is packed.
            fs::write(&path, "theirs").unwrap();
            for rtl in [false, true] {
                let refused = write(&path, b"ours", look.clone(), None, true, rtl);
                assert!(matches!(refused, Err(Unwritten::Told(text)) if text == changed(rtl)));
                assert_eq!(fs::read(&path).unwrap(), b"theirs");
            }
            // Saving again has seen it.
            let look = seen(&path, true).unwrap();
            assert_eq!(
                write(&path, b"ours", look, None, true, false).unwrap(),
                None
            );
            assert_eq!(fs::read(&path).unwrap(), b"ours");
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_file_that_came_meanwhile_is_not_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("book.xlsx");
        let look = seen(&path, true).unwrap();
        assert!(look.is_none());
        fs::write(&path, "theirs").unwrap();
        let refused = write(&path, b"ours", look, None, true, false);
        assert!(matches!(refused, Err(Unwritten::Told(text)) if text == changed(false)));
        // A path that was typed never replaces one, and says so as before.
        let look = seen(&path, false).unwrap();
        let refused = write(&path, b"ours", look, None, false, false);
        assert!(matches!(refused, Err(Unwritten::Error(_))));
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
    }

    /// Excel does not run the macros of a downloaded file, nor may a copy get
    /// around that when it takes the place of another file.
    #[cfg(windows)]
    #[test]
    fn a_downloaded_workbook_stays_marked() {
        let folder = tempfile::tempdir().unwrap();
        let mark = |name: &str| folder.path().join(format!("{name}:Zone.Identifier"));
        let text = "[ZoneTransfer]\r\nZoneId=3\r\n";
        let source = folder.path().join("downloaded.xlsm");
        fs::write(&source, "open").unwrap();
        fs::write(mark("downloaded.xlsm"), text).unwrap();
        let path = folder.path().join("mine.xlsm");
        fs::write(&path, "before").unwrap();
        let look = seen(&path, true).unwrap();
        write(&path, b"ours", look, Some(&source), true, false).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"ours");
        assert_eq!(fs::read_to_string(mark("mine.xlsm")).unwrap(), text);
    }

    #[test]
    fn the_open_file_is_not_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("book.csv");
        fs::write(&path, "open").unwrap();
        let look = seen(&path, true).unwrap();
        let refused = write(&path, b"ours", look, Some(&path), true, false);
        assert!(matches!(refused, Err(Unwritten::Error(_))));
        assert_eq!(fs::read(&path).unwrap(), b"open");
    }
}
