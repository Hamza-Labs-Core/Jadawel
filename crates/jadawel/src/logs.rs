//! Where the log is. It can hold names of files and sheets, so it is in the
//! folder that "Delete my data" deletes.
use std::path::{Path, PathBuf};

pub const FILE: &str = "jadawel.log";

pub fn folder() -> Option<PathBuf> {
    Some(jadawel_slint::page::data_folder()?.join("logs"))
}

/// Removes the logs that versions before 0.1.43 left in the temporary folder.
pub fn remove_old() {
    remove_in(&std::env::temp_dir().join("jadawel-logs"));
}

/// Removes only our own logs in `folder`, and then the folder if it is empty.
/// Follows no links.
fn remove_in(folder: &Path) {
    // Not a folder if it is a link or a junction to one.
    if !std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_str().is_some_and(is_log);
        if ours && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let _ = std::fs::remove_dir(folder);
}

/// A log of one day, such as `jadawel.log.2026-12-23`.
fn is_log(name: &str) -> bool {
    let day = name.strip_prefix(FILE).and_then(|n| n.strip_prefix('.'));
    day.is_some_and(|day| {
        day.len() == 10
            && day.bytes().enumerate().all(|(i, b)| match i {
                4 | 7 => b == b'-',
                _ => b.is_ascii_digit(),
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "jadawel.log.2026-12-20";

    fn link(to: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).unwrap();
        // A junction needs no rights, unlike a symbolic link.
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([at, to])
            .output()
            .unwrap()
            .status
            .success());
    }

    #[test]
    fn only_our_own_old_logs_go() {
        let root = std::env::temp_dir().join(format!("jadawel-old-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (old, away) = (root.join("old"), root.join("away"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&away).unwrap();
        std::fs::write(away.join(LOG), "kept").unwrap();
        remove_in(&root.join("none"));

        // What is not a log of ours stays, and a link with the name of one too.
        let others = [
            "jadawel.log.2026-12-20.bak",
            "jadawel.log.my-notes-1",
            "a.xlsx",
        ];
        for name in others {
            std::fs::write(old.join(name), "kept").unwrap();
        }
        std::fs::write(old.join(LOG), "log").unwrap();
        link(&away, &old.join("jadawel.log.2026-12-21"));
        remove_in(&old);
        assert!(!old.join(LOG).exists());
        assert!(others.iter().all(|name| old.join(name).is_file()));
        assert!(away.join(LOG).is_file());

        // The folder itself is a link.
        let linked = root.join("linked");
        link(&away, &linked);
        remove_in(&linked);
        assert!(away.join(LOG).is_file() && linked.exists());

        // With only logs in it, the folder goes too.
        let full = root.join("full");
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join(LOG), "log").unwrap();
        remove_in(&full);
        assert!(!full.exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
