// SPDX-License-Identifier: MPL-2.0
//! Gives a finished file its name, without ever replacing one that is there.
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;
#[cfg(windows)]
use std::time::{Duration, Instant};

/// Move `temp` to `target`. When a file is there, even one that came just now,
/// it stays and this is an `AlreadyExists`. After an error `temp` is still there.
pub(crate) fn publish(temp: &Path, target: &Path) -> io::Result<()> {
    publish_by(temp, target, |temp, target| fs::hard_link(temp, target))
}

fn publish_by(
    temp: &Path,
    target: &Path,
    link: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    match link(temp, target) {
        Ok(()) => {
            let _ = fs::remove_file(temp);
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Err(err),
        // USB sticks, memory cards and some network folders have no hard links.
        Err(_) => move_new(temp, target),
    }
}

/// Take the name with an empty file, which fails when there is one, and then
/// replace that empty file.
#[cfg(not(windows))]
fn move_new(temp: &Path, target: &Path) -> io::Result<()> {
    drop(fs::File::create_new(target)?);
    fs::rename(temp, target).inspect_err(|_| {
        // Only the empty file from above is ours to remove.
        if fs::metadata(target).is_ok_and(|file| file.len() == 0) {
            let _ = fs::remove_file(target);
        }
    })
}

/// A virus scanner opens new files, and Windows does not move an open one.
#[cfg(windows)]
fn move_new(temp: &Path, target: &Path) -> io::Result<()> {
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

/// Windows can move without replacing on every drive.
#[cfg(windows)]
fn move_once(temp: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    // SAFETY: both names end in a zero and live for the call. Without flags it
    // replaces nothing.
    if unsafe { MoveFileExW(wide(temp).as_ptr(), wide(target).as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("jadawel-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn names(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(&self.0)
                .unwrap()
                .map(|file| file.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// What a USB stick with exFAT says.
    fn no_links(_: &Path, _: &Path) -> io::Result<()> {
        Err(ErrorKind::Unsupported.into())
    }

    #[test]
    fn a_new_file_is_saved_where_there_are_no_hard_links() {
        let folder = Folder::new("no-links");
        let (temp, target) = (folder.0.join("temp"), folder.0.join("target"));
        fs::write(&temp, b"whole").unwrap();
        publish_by(&temp, &target, no_links).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"whole");
        assert_eq!(folder.names(), ["target"]);
    }

    #[test]
    fn a_file_that_came_meanwhile_stays_there_too() {
        let folder = Folder::new("came");
        let (temp, target) = (folder.0.join("temp"), folder.0.join("target"));
        fs::write(&temp, b"ours").unwrap();
        let error = publish_by(&temp, &target, |_, target| {
            // Another program, just before the name is taken. An empty file counts.
            fs::write(target, b"").unwrap();
            no_links(target, target)
        })
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&target).unwrap(), b"");
        assert_eq!(fs::read(&temp).unwrap(), b"ours");
    }

    #[test]
    fn a_failed_move_leaves_no_empty_file() {
        let folder = Folder::new("failed");
        let (temp, target) = (folder.0.join("missing"), folder.0.join("target"));
        assert!(publish_by(&temp, &target, no_links).is_err());
        assert!(folder.names().is_empty());
    }
}
