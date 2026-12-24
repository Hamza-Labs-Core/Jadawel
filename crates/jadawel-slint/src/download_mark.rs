// SPDX-License-Identifier: MPL-2.0
//! Windows and macOS mark files from the internet. Office on Windows opens
//! them in Protected View and does not run their macros. A file that takes the
//! place of another keeps the marks of that one, so a saved file is given the
//! mark of the document it was made from, and no other. The mark is remembered
//! when the document opens: its file may be gone by the time of the save.
//!
//! Nosos, Shara2e7 and Jadawel have the same copy of this.
use maktab_kit::store;
use std::path::Path;

/// The mark of the open document. A new one and plain text have none.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Mark(Option<Vec<u8>>);

impl Mark {
    /// The mark that the file at `path` has now.
    pub(crate) fn of(path: &Path) -> Self {
        #[cfg(any(windows, target_os = "macos"))]
        match store::retry_while_in_use(|| system::read(path)) {
            Ok(mark) => return Self(mark),
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), "the download mark was not read");
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = path;
        Self::default()
    }

    /// Give this mark to the `file` that was saved with `bytes`, or take the
    /// one it has away when this is none. A file that holds anything else by
    /// now is not ours, and stays as it is.
    pub(crate) fn settle(&self, file: &Path, bytes: &[u8]) {
        #[cfg(any(windows, target_os = "macos"))]
        {
            let wanted = self.0.as_deref();
            let done = store::retry_while_in_use(|| system::settle(wanted, file, bytes));
            if let Err(error) = done {
                tracing::warn!(kind = ?error.kind(), "the download mark was not set");
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = (&self.0, file, bytes);
    }

    /// The same after `bytes` were to replace `file`, wherever they are by then.
    pub(crate) fn settle_replaced(
        &self,
        file: &Path,
        bytes: &[u8],
        done: &Result<(), store::Refused>,
    ) {
        match done {
            // One that could not be confirmed may be in place all the same.
            Ok(()) | Err(store::Refused::Kept(_) | store::Refused::Unverified) => {
                self.settle(file, bytes)
            }
            Err(store::Refused::Deleted(ours)) => self.settle(ours, bytes),
            Err(_) => {}
        }
    }

    /// Mark the version of the document that an interrupted save left at
    /// `file`, when the document has a mark.
    pub(crate) fn add_to(&self, file: &Path) {
        if self.0.is_none() {
            return;
        }
        if let Ok(bytes) = std::fs::read(file) {
            self.settle(file, &bytes);
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod system {
    use std::{
        fs::File,
        io::{self, Read},
        path::Path,
    };

    /// Whether the open `file` holds `bytes` and nothing else.
    fn holds(file: &File, bytes: &[u8]) -> io::Result<bool> {
        let length = bytes.len() as u64;
        if file.metadata()?.len() != length {
            return Ok(false);
        }
        let mut now = Vec::with_capacity(bytes.len());
        file.take(length + 1).read_to_end(&mut now)?;
        Ok(now == bytes)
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
        match File::open(stream(path)) {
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

    /// Writing the stream of a file that is gone would make an empty file. So
    /// the file is held open meanwhile, and nobody else moves or writes it.
    #[cfg(windows)]
    pub(super) fn settle(wanted: Option<&[u8]>, path: &Path, bytes: &[u8]) -> io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        const IN_USE: i32 = 32;
        const READ: u32 = 1;
        const WRITE: u32 = 2;
        const DELETE: u32 = 4;
        let mut refused = Ok(());
        // A drive that takes the hold for one on the stream too gets a looser one.
        for share in [READ, READ | DELETE, READ | WRITE | DELETE] {
            let held = match File::options().read(true).share_mode(share).open(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                held => held?,
            };
            if !holds(&held, bytes)? || read(path)?.as_deref() == wanted {
                return Ok(());
            }
            let done = match wanted {
                Some(mark) => std::fs::write(stream(path), mark),
                None => std::fs::remove_file(stream(path)),
            };
            match done {
                Err(e) if e.raw_os_error() == Some(IN_USE) => refused = Err(e),
                done => return done,
            }
        }
        refused
    }

    #[cfg(target_os = "macos")]
    const NAME: &str = "com.apple.quarantine";

    #[cfg(target_os = "macos")]
    pub(super) fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
        use xattr::FileExt;
        match File::open(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            file => file?.get_xattr(NAME),
        }
    }

    /// All of it goes to the file that was compared, whatever its name is by then.
    #[cfg(target_os = "macos")]
    pub(super) fn settle(wanted: Option<&[u8]>, path: &Path, bytes: &[u8]) -> io::Result<()> {
        use xattr::FileExt;
        let file = match File::open(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            file => file?,
        };
        if !holds(&file, bytes)? || file.get_xattr(NAME)?.as_deref() == wanted {
            return Ok(());
        }
        match wanted {
            Some(mark) => file.set_xattr(NAME, mark),
            None => file.remove_xattr(NAME),
        }
    }
}

#[cfg(all(test, any(windows, target_os = "macos")))]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    #[cfg(windows)]
    const MARK: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    #[cfg(target_os = "macos")]
    const MARK: &[u8] = b"0083;5f000000;Safari;";

    /// Mark the file as one from the internet.
    pub(crate) fn put(path: &Path) {
        Mark(Some(MARK.to_vec())).settle(path, &fs::read(path).unwrap());
        assert!(marked(path));
    }

    pub(crate) fn marked(path: &Path) -> bool {
        Mark::of(path) != Mark::default()
    }

    #[test]
    fn a_file_has_the_mark_of_what_it_was_made_from() {
        let folder = std::env::temp_dir().join(format!("maktab-mark-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let [source, file, gone] = ["source", "file", "gone"].map(|n| folder.join(n));
        for path in [&source, &file] {
            fs::write(path, "text").unwrap();
        }
        let own = Mark::of(&source);
        assert_eq!(own, Mark::default());
        put(&source);
        let downloaded = Mark::of(&source);
        // It is known of a file that is gone too.
        fs::remove_file(&source).unwrap();
        for _ in 0..2 {
            downloaded.settle(&file, b"text");
            assert!(marked(&file));
        }
        for _ in 0..2 {
            own.settle(&file, b"text");
            assert!(!marked(&file));
        }

        // What another program put there keeps what it has.
        downloaded.settle(&file, b"ours");
        assert!(!marked(&file));
        downloaded.settle(&file, b"text and more");
        assert!(!marked(&file));
        put(&file);
        own.settle(&file, b"ours");
        assert!(marked(&file));
        // And a file that was moved away does not come back as an empty one.
        for mark in [&downloaded, &own] {
            mark.settle(&gone, b"text");
            mark.settle(&gone, b"");
            mark.add_to(&gone);
        }
        assert_eq!(Mark::of(&gone), own);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);

        // Where a save left the bytes, and only there.
        let changed = Err(store::Refused::Changed);
        own.settle_replaced(&file, b"text", &changed);
        assert!(marked(&file));
        own.settle_replaced(&file, b"text", &Err(store::Refused::Unverified));
        assert!(!marked(&file));
        let deleted = Err(store::Refused::Deleted(file.clone()));
        downloaded.settle_replaced(&gone, b"text", &deleted);
        assert!(marked(&file));
        // The version of an interrupted save only ever gets one.
        own.add_to(&file);
        assert!(marked(&file));
        own.settle(&file, b"text");
        downloaded.add_to(&file);
        assert!(marked(&file));
        assert_eq!(fs::read(&file).unwrap(), b"text");
        fs::remove_dir_all(folder).unwrap();
    }
}
