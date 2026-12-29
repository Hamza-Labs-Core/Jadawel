// SPDX-License-Identifier: MPL-2.0
//! Save as and Export to a file that may be there already. The system's window
//! has asked about the file as it was then, so nothing that another program
//! writes from the start of the save on is replaced.
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use jadawel_core::write::{same_file_identity, write_bytes_atomic};
use jadawel_core::{ExcelKind, JadawelError, Result};
use maktab_kit::store::{self, Refused};

use crate::download_mark::Mark;

/// Why nothing was written.
#[derive(Debug)]
pub(super) enum Unwritten {
    /// Another program changed the file since it was seen.
    Changed,
    /// In the words for the person.
    Told(String),
    Error(JadawelError),
}

/// Tells one content of a file from another.
fn stamp(bytes: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{:x}-{:x}", bytes.len(), hasher.finish())
}

/// What the file holds that the person agreed to replace, or nothing when none
/// is there. To be asked right after the answer: questions about what gets
/// lost, and packing the workbook, can take a while.
pub(crate) fn seen(path: &Path) -> Result<Option<String>> {
    match store::retry_while_in_use(|| std::fs::read(path)) {
        Ok(now) => Ok(Some(stamp(&now))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Write the file. Gives what to tell when another version was kept beside it.
/// `source` is the open file, which only a plain save replaces, and `mark` its
/// download mark.
pub(super) fn write(
    path: &Path,
    bytes: &[u8],
    seen: Option<&str>,
    source: Option<&Path>,
    mark: &Mark,
    replace: bool,
    rtl: bool,
) -> std::result::Result<Option<String>, Unwritten> {
    if seen.is_some() && source.is_some_and(|source| same_file_identity(source, path)) {
        return Err(Unwritten::Error(JadawelError::SecurityLimit(
            "refusing to overwrite protected input workbook".into(),
        )));
    }
    // Workbook packages can carry active parts. Preserve their download mark.
    let none = Mark::default();
    let mark = if ExcelKind::of(path).is_some() || super::is_odf(path) {
        mark
    } else {
        &none
    };
    let done = seen.map(|seen| {
        // The writer itself compares what it reads back with `bytes`.
        let done = store::replace(path, bytes, |now| stamp(now) == seen, |_| true, rtl);
        mark.settle_replaced(path, bytes, &done);
        #[cfg(test)]
        let done = match tests::KEPT.take() {
            true => Err(Refused::Kept(path.with_extension("kept"))),
            false => done,
        };
        done
    });
    match done {
        // It is a new file, also when the old one went away since.
        None | Some(Err(Refused::Gone)) => match write_bytes_atomic(bytes, path, source, false) {
            Ok(()) => {
                mark.settle(path, bytes);
                Ok(None)
            }
            // One came after the look.
            Err(_) if replace && path.exists() => Err(Unwritten::Changed),
            Err(error) => Err(Unwritten::Error(error)),
        },
        Some(Ok(())) => Ok(None),
        // It was saved, and another version is beside it.
        Some(Err(kept @ Refused::Kept(_))) => Ok(Some(kept.message(rtl))),
        Some(Err(Refused::Changed | Refused::Busy)) => Err(Unwritten::Changed),
        Some(Err(refused)) => Err(Unwritten::Told(why(&refused, rtl))),
    }
}

/// There is no question here: the system's window asks the next time.
pub(crate) fn changed(rtl: bool) -> &'static str {
    if rtl {
        "غيّر برنامج آخر هذا الملف أثناء الحفظ، فلم يُستبدل. احفظ مرة أخرى لاستبداله، أو اختر اسمًا آخر."
    } else {
        "Another program changed that file while you were saving, so it was not replaced. Save again to replace it, or choose another name."
    }
}

/// Why the chosen file was not replaced. The words of the kit are for the open
/// file and offer a copy, which this is already.
fn why(refused: &Refused, rtl: bool) -> String {
    let (en, ar) = match refused {
        Refused::ReadOnly => (
            "The file or its folder is read-only. Choose another name or folder.",
            "الملف أو مجلده للقراءة فقط. اختر اسمًا أو مجلدًا آخر.",
        ),
        Refused::InUse => (
            "Close the file in the other program, or choose another name.",
            "أغلق الملف في البرنامج الآخر، أو اختر اسمًا آخر.",
        ),
        Refused::Full => (
            "There is not enough space to save here. Free some space, or choose another drive.",
            "لا توجد مساحة كافية للحفظ هنا. وفّر مساحة، أو اختر قرصًا آخر.",
        ),
        Refused::Linked => (
            "This file has more than one name on the disk, another owner, or properties that cannot be kept. Choose another name.",
            "لهذا الملف أكثر من اسم على القرص، أو مالك آخر، أو خصائص لا يمكن الاحتفاظ بها. اختر اسمًا آخر.",
        ),
        Refused::Unverified => (
            "Could not confirm the save. Choose another name to keep your work.",
            "تعذّر التحقق من الحفظ. اختر اسمًا آخر للاحتفاظ بعملك.",
        ),
        Refused::Failed => (
            "Could not save there. Close the file in other programs, or choose another name or folder.",
            "تعذّر الحفظ هنا. أغلق الملف في البرامج الأخرى، أو اختر اسمًا أو مجلدًا آخر.",
        ),
        // The others name the file that they are about.
        _ => return refused.message(rtl),
    };
    if rtl { ar } else { en }.into()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{cell::Cell, fs};

    thread_local! {
        /// The next replacement says that another version was kept.
        pub(crate) static KEPT: Cell<bool> = const { Cell::new(false) };
    }

    #[test]
    fn only_the_file_that_was_seen_is_replaced() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["book.xlsx", "book.csv"] {
            let path = folder.path().join(name);
            fs::write(&path, "before").unwrap();
            let look = seen(&path).unwrap();
            // Another program saves while the workbook is packed.
            fs::write(&path, "theirs").unwrap();
            let refused = write(
                &path,
                b"ours",
                look.as_deref(),
                None,
                &Mark::default(),
                true,
                false,
            );
            assert!(matches!(refused, Err(Unwritten::Changed)));
            assert_eq!(fs::read(&path).unwrap(), b"theirs");
            // Saving again has seen it.
            let look = seen(&path).unwrap();
            let done = write(
                &path,
                b"ours",
                look.as_deref(),
                None,
                &Mark::default(),
                true,
                false,
            );
            assert_eq!(done.unwrap(), None);
            assert_eq!(fs::read(&path).unwrap(), b"ours");
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_file_that_came_meanwhile_is_not_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("book.xlsx");
        assert_eq!(seen(&path).unwrap(), None);
        fs::write(&path, "theirs").unwrap();
        let refused = write(&path, b"ours", None, None, &Mark::default(), true, false);
        assert!(matches!(refused, Err(Unwritten::Changed)));
        // A path that was typed never replaces one, and says so as before.
        let refused = write(&path, b"ours", None, None, &Mark::default(), false, false);
        assert!(matches!(refused, Err(Unwritten::Error(_))));
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
        // One that went away since is a new file.
        let look = seen(&path).unwrap();
        fs::remove_file(&path).unwrap();
        write(
            &path,
            b"ours",
            look.as_deref(),
            None,
            &Mark::default(),
            true,
            false,
        )
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"ours");
    }

    #[test]
    fn a_file_with_two_names_stays_and_another_name_is_asked_for() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("book.xlsx");
        fs::write(&path, "theirs").unwrap();
        fs::hard_link(&path, folder.path().join("second.xlsx")).unwrap();
        let look = seen(&path).unwrap();
        for (rtl, end) in [(false, "Choose another name."), (true, "اختر اسمًا آخر.")] {
            let refused = write(
                &path,
                b"ours",
                look.as_deref(),
                None,
                &Mark::default(),
                true,
                rtl,
            );
            assert!(matches!(refused, Err(Unwritten::Told(text)) if text.ends_with(end)));
        }
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
    }

    /// Excel does not run the macros of a downloaded file, nor may a copy get
    /// around that when it takes the place of another file. And a workbook of
    /// one's own does not get the mark of the file it replaces. The opened file
    /// may be gone by then.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn only_a_downloaded_workbook_is_marked() {
        use crate::download_mark::tests::{marked, put};
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source.xlsm");
        for downloaded in [true, false] {
            for gone in [false, true] {
                fs::write(&source, "before").unwrap();
                if downloaded {
                    put(&source);
                }
                let mark = Mark::of(&source);
                if gone {
                    fs::remove_file(&source).unwrap();
                }
                // Over a file that is marked or not, and under a new name.
                for (name, old) in [
                    ("old.xlsm", Some(false)),
                    ("marked.xlsm", Some(true)),
                    ("new.xlsm", None),
                    ("old.csv", Some(false)),
                    ("marked.csv", Some(true)),
                    ("new.csv", None),
                ] {
                    let path = folder.path().join(name);
                    if let Some(old) = old {
                        fs::write(&path, "before").unwrap();
                        if old {
                            put(&path);
                        }
                    }
                    let look = seen(&path).unwrap();
                    let look = look.as_deref();
                    write(&path, b"ours", look, Some(&source), &mark, true, false).unwrap();
                    assert_eq!(fs::read(&path).unwrap(), b"ours");
                    let wanted = downloaded && name.ends_with("xlsm");
                    assert_eq!(marked(&path), wanted, "{name} {downloaded} {gone}");
                    fs::remove_file(&path).unwrap();
                }
                let _ = fs::remove_file(&source);
            }
        }
    }

    #[test]
    fn the_open_file_is_not_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("book.csv");
        fs::write(&path, "open").unwrap();
        let look = seen(&path).unwrap();
        let refused = write(
            &path,
            b"ours",
            look.as_deref(),
            Some(&path),
            &Mark::default(),
            true,
            false,
        );
        assert!(matches!(refused, Err(Unwritten::Error(_))));
        assert_eq!(fs::read(&path).unwrap(), b"open");
    }
}
