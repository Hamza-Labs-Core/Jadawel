// SPDX-License-Identifier: MPL-2.0
//! Windows and macOS mark files from the internet. Office on Windows opens
//! them in Protected View and does not run their macros. A file that takes the
//! place of another keeps the marks of that one, so a saved file is given the
//! mark of the document it was made from, and no other. The mark is remembered
//! when the document opens: its file may be gone by the time of the save.
//!
//! Nosos, Shara2e7 and Jadawel have the same copy of this. Only the last two
//! write the mark in the note of a recovery copy: Nosos marks the copy itself.
use maktab_kit::store;
use std::path::Path;

/// The mark of the open document. A new one and plain text have none.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Mark {
    text: Option<Vec<u8>>,
    /// The file has not told, so nothing is given or taken away.
    unknown: bool,
}

impl Mark {
    /// The mark that the file at `path` has now.
    pub(crate) fn of(path: &Path) -> Self {
        #[cfg(any(windows, target_os = "macos"))]
        {
            match store::retry_while_in_use(|| system::read(path)) {
                Ok(text) => Self {
                    text,
                    unknown: false,
                },
                Err(error) => {
                    tracing::warn!(kind = ?error.kind(), "the download mark was not read");
                    Self {
                        text: None,
                        unknown: true,
                    }
                }
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = path;
            Self::default()
        }
    }

    /// Give this mark to the `file` that was saved with `bytes`, or take the
    /// one it has away when this is none. A file that holds anything else by
    /// now is not ours, and stays as it is.
    pub(crate) fn settle(&self, file: &Path, bytes: &[u8]) {
        if self.unknown {
            return;
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            let wanted = self.text.as_deref();
            let done = store::retry_while_in_use(|| system::settle(wanted, file, bytes));
            if let Err(error) = done {
                tracing::warn!(kind = ?error.kind(), "the download mark was not set");
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = (&self.text, file, bytes);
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

    /// The first save of restored work over its own file. That one may have lost
    /// the mark, or be another one by now. The mark of the document comes back,
    /// and nothing is taken away. Later saves leave the file as the user has it.
    pub(crate) fn give_back(&self, file: &Path, bytes: &[u8], done: &Result<(), store::Refused>) {
        if self.text.is_some() {
            self.settle_replaced(file, bytes, done);
        }
    }

    /// The mark for a recovery copy of a document that was saved to `file`: the
    /// one that the file has now, as the user may have taken it away. This one
    /// when the file does not tell, or is gone.
    pub(crate) fn now(&self, file: &Path) -> Self {
        let now = Self::of(file);
        if now.unknown || !file.exists() {
            return self.clone();
        }
        now
    }

    /// Mark the version of the document that an interrupted save left at
    /// `file`, when the document has a mark.
    pub(crate) fn add_to(&self, file: &Path) {
        if self.text.is_none() {
            return;
        }
        if let Ok(bytes) = std::fs::read(file) {
            self.settle(file, &bytes);
        }
    }

    /// The mark in letters and digits, for the note beside a recovery copy.
    /// Nothing when there is none.
    pub(crate) fn noted(&self) -> String {
        let bytes = self.text.iter().flatten();
        bytes.map(|byte| format!("{byte:02x}")).collect()
    }

    /// The mark of a document from a recovery copy, as it was `noted`. A note
    /// without one leaves the mark that the file of the document has now.
    pub(crate) fn recovered(noted: &str, path: Option<&Path>) -> Self {
        let byte = |two: &[u8]| u8::from_str_radix(std::str::from_utf8(two).ok()?, 16).ok();
        let text: Option<Vec<u8>> = noted.as_bytes().chunks(2).map(byte).collect();
        match text.filter(|text| !text.is_empty()) {
            Some(text) => Self {
                text: Some(text),
                unknown: false,
            },
            None => path.map(Self::of).unwrap_or_default(),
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
    /// the file is held open meanwhile, and nobody else moves or writes it. Most
    /// files are as wanted already, and are not opened.
    #[cfg(windows)]
    pub(super) fn settle(wanted: Option<&[u8]>, path: &Path, bytes: &[u8]) -> io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        const IN_USE: i32 = 32;
        const READ: u32 = 1;
        const WRITE: u32 = 2;
        const DELETE: u32 = 4;
        if read(path)?.as_deref() == wanted {
            return Ok(());
        }
        let mut refused = Ok(());
        // A drive that takes the hold for one on the stream too gets a looser
        // one, for this action only: while a mark is written, nobody moves the file.
        let loose = if wanted.is_some() { WRITE } else { DELETE };
        for share in [READ, READ | loose] {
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
        const NOT_SUPPORTED: i32 = 45;
        match xattr::get_deref(path, NAME) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            // A drive without attributes has no marks.
            Err(e) if e.raw_os_error() == Some(NOT_SUPPORTED) => Ok(None),
            mark => mark,
        }
    }

    /// All of it goes to the file that was compared, whatever its name is by
    /// then. Most files are as wanted already, and are not opened.
    #[cfg(target_os = "macos")]
    pub(super) fn settle(wanted: Option<&[u8]>, path: &Path, bytes: &[u8]) -> io::Result<()> {
        use xattr::FileExt;
        if read(path)?.as_deref() == wanted {
            return Ok(());
        }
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
        let mark = Mark {
            text: Some(MARK.to_vec()),
            unknown: false,
        };
        mark.settle(path, &fs::read(path).unwrap());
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
        // A note without a mark that can be read leaves that of the file.
        for noted in ["", "not a mark"] {
            assert_eq!(Mark::recovered(noted, Some(&source)), downloaded);
            assert_eq!(Mark::recovered(noted, None), own);
        }
        // It is known of a file that is gone too.
        fs::remove_file(&source).unwrap();
        assert_eq!(
            Mark::recovered(&downloaded.noted(), Some(&source)),
            downloaded
        );
        assert_eq!(own.noted(), "");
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
        // A copy has the mark that the file has now, if there is a file.
        assert_eq!(own.now(&file), downloaded);
        own.settle(&file, b"text");
        assert_eq!(downloaded.now(&file), own);
        assert_eq!(downloaded.now(&gone), downloaded);
        put(&file);
        // And a file that was moved away does not come back as an empty one.
        for mark in [&downloaded, &own] {
            mark.settle(&gone, b"text");
            mark.settle(&gone, b"");
            mark.add_to(&gone);
        }
        assert_eq!(Mark::of(&gone), own);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);

        // Nothing is known of a mark that could not be read.
        let unknown = Mark {
            text: None,
            unknown: true,
        };
        unknown.settle(&file, b"text");
        unknown.add_to(&file);
        assert!(marked(&file));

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
        // What restored work gives back to its file, and never takes away.
        own.give_back(&file, b"text", &Ok(()));
        assert!(marked(&file));
        own.settle(&file, b"text");
        downloaded.give_back(&file, b"text", &changed);
        assert!(!marked(&file));
        downloaded.give_back(&file, b"text", &Err(store::Refused::Unverified));
        assert!(marked(&file));
        assert_eq!(fs::read(&file).unwrap(), b"text");
        fs::remove_dir_all(folder).unwrap();
    }

    /// Reading a large file again takes long on a slow drive.
    #[cfg(windows)]
    #[test]
    fn a_file_that_is_as_wanted_is_not_opened() {
        use std::os::windows::fs::OpenOptionsExt;
        let file = std::env::temp_dir().join(format!("maktab-held-{}", std::process::id()));
        for mark in [None, Some(MARK)] {
            fs::write(&file, "text").unwrap();
            if mark.is_some() {
                put(&file);
            }
            let other = if mark.is_some() { None } else { Some(MARK) };
            let mut options = fs::File::options();
            let held = options.read(true).share_mode(0).open(&file).unwrap();
            system::settle(mark, &file, b"text").unwrap();
            // To change it, the file has to be opened.
            assert!(system::settle(other, &file, b"text").is_err());
            drop(held);
            system::settle(other, &file, b"text").unwrap();
            assert_eq!(marked(&file), other.is_some());
            fs::remove_file(&file).unwrap();
        }
    }
}
