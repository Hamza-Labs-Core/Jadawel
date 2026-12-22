// SPDX-License-Identifier: MPL-2.0
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(crate) struct Document {
    current: Option<Version>,
    confirmed: Option<Version>,
    imported: bool,
}

#[derive(PartialEq)]
struct Version {
    path: PathBuf,
    bytes: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Stop {
    Ask(String),
    Failed,
}

impl Version {
    fn read(path: &Path) -> io::Result<Self> {
        let path = fs::canonicalize(path)?;
        let bytes = fs::read(&path)?;
        Ok(Self { path, bytes })
    }
}

impl Document {
    pub fn imported(&self) -> bool {
        self.imported
    }
    pub fn from_input(path: &Path, bytes: Vec<u8>) -> Self {
        Self {
            current: fs::canonicalize(path)
                .ok()
                .map(|path| Version { path, bytes }),
            imported: true,
            confirmed: None,
        }
    }
    pub fn opened(path: Option<&Path>) -> Self {
        Self {
            current: path.and_then(|p| Version::read(p).ok()),
            imported: true,
            confirmed: None,
        }
    }

    pub fn save(
        &mut self,
        path: &Path,
        bytes: Vec<u8>,
        loss: &str,
        rtl: bool,
        replace: bool,
        verify: impl FnOnce(&[u8]) -> bool,
    ) -> Result<(), Stop> {
        let now = Version::read(path).map_err(|_| Stop::Failed)?;
        let approved = replace && self.confirmed.as_ref() == Some(&now);
        self.confirmed = None;
        if !approved {
            let mut warning = String::new();
            if self.current.as_ref() != Some(&now) {
                warning.push_str(if rtl {"تغيّر الملف على القرص منذ فتحه. سيؤدي استبداله إلى فقدان التغييرات الأخرى. "} else {"The file changed on disk since you opened it. Replacing it will discard the other changes. "});
            }
            warning.push_str(loss);
            if !warning.is_empty() {
                self.confirmed = Some(now);
                return Err(Stop::Ask(warning));
            }
        }
        publish(&now, &bytes, verify, |_| Ok(())).map_err(|_| Stop::Failed)?;
        self.saved(now.path, bytes);
        Ok(())
    }

    pub fn saved(&mut self, path: PathBuf, bytes: Vec<u8>) {
        let path = fs::canonicalize(&path).unwrap_or(path);
        self.current = Some(Version { path, bytes });
        self.imported = false;
        self.confirmed = None;
    }
}

pub fn failure(rtl: bool) -> &'static str {
    if rtl {
        "تعذّر الحفظ. تحقق من أن الملف موجود وقابل للكتابة، وأغلقه في البرامج الأخرى أو احفظ نسخة."
    } else {
        "Could not save. Check that the file is still there and writable. Close it in other programs or save a copy."
    }
}

fn publish(
    old: &Version,
    bytes: &[u8],
    verify: impl FnOnce(&[u8]) -> bool,
    mut step: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    let path = &old.path;
    let permissions = fs::metadata(path)?.permissions();
    if permissions.readonly() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let file = fs::OpenOptions::new().write(true).open(path)?;
    #[cfg(unix)]
    file.try_lock().map_err(io::Error::from)?;
    #[cfg(not(unix))]
    drop(file);
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut tmp = tempfile::NamedTempFile::new_in(folder)?;
    step("write")?;
    tmp.write_all(bytes)?;
    step("flush")?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    step("check")?;
    let disk = fs::read(tmp.path())?;
    if disk != bytes || !verify(&disk) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    tmp.as_file().set_permissions(permissions)?;
    step("replace")?;
    if Version::read(path)? != *old {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    tmp.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    let _ = fs::File::open(folder).and_then(|f| f.sync_all());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn errors_leave_only_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ملف");
        fs::write(&path, b"original").unwrap();
        let old = Version::read(&path).unwrap();
        for fail in ["write", "flush", "check", "replace", "reader"] {
            assert!(publish(
                &old,
                b"new",
                |_| fail != "reader",
                |s| if s == fail {
                    Err(io::Error::other(s.to_owned()))
                } else {
                    Ok(())
                }
            )
            .is_err());
            assert_eq!(fs::read(&path).unwrap(), b"original");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn confirm_only_the_version_shown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ملف");
        fs::write(&path, b"one").unwrap();
        let mut doc = Document::opened(Some(&path));
        let mut save = |yes| {
            let loss = if doc.imported() { "pictures" } else { "" };
            doc.save(&path, b"new".to_vec(), loss, false, yes, |_| true)
        };
        assert!(matches!(save(false),Err(Stop::Ask(s)) if s=="pictures"));
        fs::write(&path, b"two").unwrap();
        assert!(matches!(save(true),Err(Stop::Ask(s)) if s.contains("changed on disk")));
        assert_eq!(fs::read(&path).unwrap(), b"two");
        save(true).unwrap();
        save(false).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn checks_again_after_validation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, b"one").unwrap();
        let old = Version::read(&path).unwrap();
        assert!(publish(
            &old,
            b"new",
            |_| {
                fs::write(&path, b"two").unwrap();
                true
            },
            |_| Ok(())
        )
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), b"two");
    }

    #[test]
    fn long_arabic_path_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir
            .path()
            .join("مجلد".repeat(22))
            .join("بيانات".repeat(16))
            .join("تجربة".repeat(18));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("اختبار");
        fs::write(&path, b"one").unwrap();
        let old = Version::read(&path).unwrap();
        let original = fs::metadata(&path).unwrap().permissions();
        let mut locked = original.clone();
        locked.set_readonly(true);
        fs::set_permissions(&path, locked).unwrap();
        assert!(publish(&old, b"new", |_| true, |_| Ok(())).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"one");
        fs::set_permissions(&path, original.clone()).unwrap();
        publish(&old, b"new", |_| true, |_| Ok(())).unwrap();
        #[cfg(unix)]
        assert_eq!(fs::metadata(path).unwrap().permissions(), original);
    }

    #[cfg(unix)]
    #[test]
    fn save_through_link() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        let link = dir.path().join("link");
        fs::write(&path, b"one").unwrap();
        std::os::unix::fs::symlink(&path, &link).unwrap();
        Document::opened(Some(&link))
            .save(&link, b"new".to_vec(), "", false, false, |_| true)
            .unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read(path).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn sharing_violation_leaves_original() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, b"one").unwrap();
        let old = Version::read(&path).unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        assert!(publish(&old, b"new", |_| true, |_| Ok(())).is_err());
        drop(lock);
        assert_eq!(fs::read(path).unwrap(), b"one");
    }
}
