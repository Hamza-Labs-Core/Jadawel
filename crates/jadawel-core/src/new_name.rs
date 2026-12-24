// SPDX-License-Identifier: MPL-2.0
//! Gives a finished file its name, without ever replacing one that is there.
//! USB sticks, memory cards and some network folders have no hard links.
#[cfg(not(windows))]
use std::fs;
use std::io;
use std::path::Path;
#[cfg(windows)]
use std::time::{Duration, Instant};

/// Move `temp` to `target`. When a file is there, even one that came just now,
/// it stays and this is an `AlreadyExists`. After an error `temp` is still there.
pub(crate) fn publish(temp: &Path, target: &Path) -> io::Result<()> {
    #[cfg(test)]
    stick::NAMED.set(stick::NAMED.get() + 1);
    // A virus scanner opens new files, and Windows does not move an open one.
    #[cfg(windows)]
    {
        let start = Instant::now();
        loop {
            match move_once(temp, target) {
                Err(err)
                    if matches!(err.raw_os_error(), Some(5 | 32 | 33))
                        && start.elapsed() < Duration::from_millis(800) =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                done => return done,
            }
        }
    }
    #[cfg(not(windows))]
    move_once(temp, target)
}

/// Take the name with an empty file, which fails when there is one, and then
/// replace that empty file.
#[cfg(not(windows))]
fn take_name(temp: &Path, target: &Path) -> io::Result<()> {
    drop(fs::File::create_new(target)?);
    fs::rename(temp, target).inspect_err(|_| {
        // Only the empty file from above is ours to remove.
        if fs::metadata(target).is_ok_and(|file| file.len() == 0) {
            let _ = fs::remove_file(target);
        }
    })
}

/// The first way fails on a drive without hard links.
#[cfg(not(windows))]
fn move_once(temp: &Path, target: &Path) -> io::Result<()> {
    match link(temp, target) {
        Ok(()) => {
            let _ = fs::remove_file(temp);
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(err),
        Err(_) => take_name(temp, target),
    }
}

#[cfg(not(windows))]
fn link(temp: &Path, target: &Path) -> io::Result<()> {
    #[cfg(test)]
    if stick::PRETEND.get() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    fs::hard_link(temp, target)
}

/// Windows can move without replacing on every drive. A hard link could leave
/// the file with a second name, when a virus scanner holds the first one.
#[cfg(windows)]
fn move_once(temp: &Path, target: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let (temp, target) = (long(temp)?, long(target)?);
    // SAFETY: both names end in a zero and live for the call. Without flags it
    // replaces nothing.
    if unsafe { MoveFileExW(temp.as_ptr(), target.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The path in the form that may be longer than 260 characters.
#[cfg(windows)]
fn long(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};
    let full = std::path::absolute(path)?;
    let mut name: Vec<u16> = full.as_os_str().encode_wide().collect();
    if let Some(Component::Prefix(prefix)) = full.components().next() {
        match prefix.kind() {
            Prefix::Disk(_) => {
                name.splice(..0, r"\\?\".encode_utf16());
            }
            // Of the two slashes before the server, one stays.
            Prefix::UNC(..) => {
                name.splice(..1, r"\\?\UNC".encode_utf16());
            }
            _ => {}
        }
    }
    name.push(0);
    Ok(name)
}

/// For the tests of what writes files.
#[cfg(test)]
pub(crate) mod stick {
    use std::cell::Cell;

    thread_local! {
        pub(super) static PRETEND: Cell<bool> = const { Cell::new(false) };
        pub(super) static NAMED: Cell<u32> = const { Cell::new(0) };
    }

    /// Run `save` as on a drive that refuses hard links. It has to give its
    /// file the name here, and not in a way of its own.
    pub(crate) fn pretend<T>(save: impl FnOnce() -> T) -> T {
        let before = NAMED.get();
        PRETEND.set(true);
        let result = save();
        PRETEND.set(false);
        assert_eq!(NAMED.get(), before + 1);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn names_may_be_long_on_drives_and_servers() {
        let long = |path: &str| {
            let name = long(Path::new(path)).unwrap();
            String::from_utf16(&name[..name.len() - 1]).unwrap()
        };
        assert_eq!(long(r"C:\a\b/c.txt"), r"\\?\C:\a\b\c.txt");
        assert_eq!(long(r"\\server\share\c"), r"\\?\UNC\server\share\c");
        assert_eq!(long(r"\\?\C:\a\c"), r"\\?\C:\a\c");
        assert!(long("c.txt").starts_with(r"\\?\"));
    }

    #[cfg(not(windows))]
    #[test]
    fn a_failed_move_leaves_no_empty_file() {
        let name = format!("jadawel-no-move-{}", std::process::id());
        let target = std::env::temp_dir().join(name);
        assert!(take_name(&target.with_extension("missing"), &target).is_err());
        assert!(!target.exists());
    }
}
