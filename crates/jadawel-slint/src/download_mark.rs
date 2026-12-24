// SPDX-License-Identifier: MPL-2.0
//! Windows and macOS mark files from the internet. Office on Windows opens
//! them in Protected View and does not run their macros. A file that takes the
//! place of another keeps the marks of that one, so a saved file is given the
//! mark of the document it was made from, and no other.
//!
//! Nosos, Shara2e7 and Jadawel have the same copy of this.
use maktab_kit::store::Refused;
use std::path::Path;

/// Give the saved `file` the download mark of `source`, or none when that has
/// none. A new document and plain text have no source.
pub(crate) fn settle(source: Option<&Path>, file: &Path) {
    #[cfg(any(windows, target_os = "macos"))]
    {
        let done = maktab_kit::store::retry_while_in_use(|| mark::copy(source, file));
        if let Err(error) = done {
            tracing::warn!(kind = ?error.kind(), "the download mark was not set");
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (source, file);
}

/// The same after `bytes` were to replace `file`, wherever they are by then.
pub(crate) fn settle_replaced(
    source: Option<&Path>,
    file: &Path,
    bytes: &[u8],
    done: &Result<(), Refused>,
) {
    match done {
        Ok(()) | Err(Refused::Kept(_)) => settle(source, file),
        Err(Refused::Deleted(ours)) => settle(source, ours),
        // It may be in place all the same.
        Err(Refused::Unverified) if std::fs::read(file).is_ok_and(|now| now == bytes) => {
            settle(source, file)
        }
        Err(_) => {}
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod mark {
    use std::{io, path::Path};

    pub(super) fn copy(source: Option<&Path>, file: &Path) -> io::Result<()> {
        let wanted = match source {
            // Nothing is known of a document that is gone, so nothing changes.
            Some(source) if !source.exists() => return Ok(()),
            Some(source) => read(source)?,
            None => None,
        };
        match (wanted, read(file)?) {
            (wanted, now) if wanted == now => Ok(()),
            (Some(mark), _) => write(file, &mark),
            (None, _) => remove(file),
        }
    }

    /// The mark is a second stream of the file, with a few lines of text.
    #[cfg(windows)]
    fn stream(path: &Path) -> std::ffi::OsString {
        let mut name = path.as_os_str().to_owned();
        name.push(":Zone.Identifier");
        name
    }

    #[cfg(windows)]
    pub(super) fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
        use std::io::Read;
        match std::fs::File::open(stream(path)) {
            Ok(file) => {
                let mut mark = Vec::new();
                file.take(64 * 1024).read_to_end(&mut mark)?;
                Ok(Some(mark))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            // A drive without streams, such as a USB stick with exFAT, has no marks.
            Err(e) if matches!(e.raw_os_error(), Some(1 | 50 | 87 | 123)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    #[cfg(windows)]
    pub(super) fn write(path: &Path, mark: &[u8]) -> io::Result<()> {
        std::fs::write(stream(path), mark)
    }

    #[cfg(windows)]
    fn remove(path: &Path) -> io::Result<()> {
        std::fs::remove_file(stream(path))
    }

    #[cfg(target_os = "macos")]
    const NAME: &str = "com.apple.quarantine";

    #[cfg(target_os = "macos")]
    pub(super) fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
        xattr::get(path, NAME)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn write(path: &Path, mark: &[u8]) -> io::Result<()> {
        xattr::set(path, NAME, mark)
    }

    #[cfg(target_os = "macos")]
    fn remove(path: &Path) -> io::Result<()> {
        xattr::remove(path, NAME)
    }
}

#[cfg(all(test, any(windows, target_os = "macos")))]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    #[cfg(windows)]
    pub(crate) const MARK: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    #[cfg(target_os = "macos")]
    pub(crate) const MARK: &[u8] = b"0083;5f000000;Safari;";

    pub(crate) fn put(path: &Path) {
        mark::write(path, MARK).unwrap();
        assert!(marked(path));
    }

    pub(crate) fn marked(path: &Path) -> bool {
        mark::read(path).unwrap().is_some()
    }

    #[test]
    fn a_file_has_the_mark_of_what_it_was_made_from() {
        let folder = std::env::temp_dir().join(format!("maktab-mark-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let [downloaded, own, file] = ["downloaded", "own", "file"].map(|n| folder.join(n));
        for path in [&downloaded, &own, &file] {
            fs::write(path, "text").unwrap();
        }
        put(&downloaded);
        settle(Some(&downloaded), &file);
        assert!(marked(&file));
        // Again, and over itself.
        settle(Some(&downloaded), &file);
        settle(Some(&downloaded), &downloaded);
        assert!(marked(&file) && marked(&downloaded));
        // Nothing is known of this one.
        settle(Some(&folder.join("gone")), &file);
        assert!(marked(&file));
        settle(Some(&own), &file);
        assert!(!marked(&file));
        put(&file);
        settle(None, &file);
        assert!(!marked(&file));

        // A save that could not be confirmed, with and without the new file.
        let unsure = Err(Refused::Unverified);
        settle_replaced(Some(&downloaded), &file, b"other", &unsure);
        assert!(!marked(&file));
        settle_replaced(Some(&downloaded), &file, b"text", &unsure);
        assert!(marked(&file));
        assert_eq!(fs::read(&file).unwrap(), b"text");
        fs::remove_dir_all(folder).unwrap();
    }
}
