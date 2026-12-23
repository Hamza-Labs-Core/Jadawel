// SPDX-License-Identifier: MPL-2.0
//! The page of the grid in the dark appearance: dark, or white if the user
//! chose so. The choice is kept for the next window.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::JadawelEditor;

/// The same format as the page choice of the other Maktab apps: a palette
/// number, negative for the white page.
const FILE: &str = "page-view";

/// Where Jadawel keeps the user's choices and the list of recent files. "Delete
/// my data" deletes it all: in the uninstaller on Windows, and in Maktab Setup
/// on macOS and Linux.
pub(crate) fn data_folder() -> Option<PathBuf> {
    data_folder_in(|name| std::env::var_os(name))
}

fn data_folder_in(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let var = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let root = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|home| home.join(".local/share")))
    }?;
    Some(root.join("Jadawel"))
}

/// Where versions before 0.1.43 kept the page choice.
fn old_folder() -> Option<PathBuf> {
    let root = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }?;
    Some(root.join("Maktab").join("Jadawel"))
}

/// Open with the page the user chose last, and remember the next choice.
pub fn remember(win: &JadawelEditor) {
    if let Some(folder) = data_folder() {
        remember_in(win, moved(old_folder(), &folder));
    }
}

/// The file of the page choice. One in the old folder moves to the new one,
/// where a newer choice counts. If it cannot move, it stays in use.
fn moved(old: Option<PathBuf>, folder: &Path) -> PathBuf {
    let file = folder.join(FILE);
    let Some(old) = old.filter(|old| old.join(FILE).is_file()) else {
        return file;
    };
    if !file.exists() {
        let copied = std::fs::create_dir_all(folder)
            .and_then(|()| std::fs::copy(old.join(FILE), &file).map(|_| ()));
        if let Err(error) = copied {
            tracing::warn!(kind = ?error.kind(), "could not move the page color");
            return old.join(FILE);
        }
    }
    let _ = std::fs::remove_file(old.join(FILE));
    // Only when nothing else is in it.
    let _ = std::fs::remove_dir(old);
    file
}

fn remember_in(win: &JadawelEditor, file: PathBuf) {
    let white = std::fs::read_to_string(&file)
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .is_some_and(|n| n < 0);
    win.set_white_page(white);
    win.on_page_chosen(move |white| {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(error) = std::fs::write(&file, if white { "-1" } else { "1" }) {
            tracing::warn!(kind = ?error.kind(), "could not remember the page color");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reopen::Opening;

    #[test]
    fn the_data_is_in_the_folder_that_delete_my_data_removes() {
        let home = std::env::temp_dir();
        let only = |name: &'static str| {
            let home = home.clone();
            move |var: &str| (var == name).then(|| home.clone().into_os_string())
        };
        // As in the Kit: `data_folder` of its setup, and `profile` of Maktab
        // Setup.
        let (name, inside) = if cfg!(windows) {
            ("LOCALAPPDATA", "Jadawel")
        } else if cfg!(target_os = "macos") {
            ("HOME", "Library/Application Support/Jadawel")
        } else {
            assert_eq!(
                data_folder_in(only("XDG_DATA_HOME")),
                Some(home.join("Jadawel"))
            );
            ("HOME", ".local/share/Jadawel")
        };
        assert_eq!(data_folder_in(only(name)), Some(home.join(inside)));
        assert_eq!(data_folder_in(|_| Some("relative".into())), None);
        assert_eq!(data_folder_in(|_| None), None);
    }

    #[test]
    fn a_choice_in_the_old_folder_is_not_lost() {
        let dir = std::env::temp_dir().join(format!("jadawel-page-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (old, new) = (dir.join("old"), dir.join("new"));
        let put = |folder: &Path, text: &str| {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join(FILE), text).unwrap();
        };
        let read = |file: PathBuf| std::fs::read_to_string(file).unwrap();
        // Nothing was chosen: nothing is made.
        assert_eq!(moved(Some(old.clone()), &new), new.join(FILE));
        assert_eq!(moved(None, &new), new.join(FILE));
        assert!(!new.exists());
        // The choice moves, and the empty folder goes.
        put(&old, "-1");
        assert_eq!(read(moved(Some(old.clone()), &new)), "-1");
        assert!(!old.exists());
        // A newer choice counts, and other files stay.
        put(&old, "1");
        std::fs::write(old.join("other"), "kept").unwrap();
        assert_eq!(read(moved(Some(old.clone()), &new)), "-1");
        assert!(!old.join(FILE).exists());
        assert_eq!(read(old.join("other")), "kept");
        // A file is where the new folder should be.
        put(&old, "-1");
        let blocked = new.join(FILE);
        assert_eq!(read(moved(Some(old.clone()), &blocked)), "-1");
        assert!(old.join(FILE).is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_white_page_is_remembered() {
        i_slint_backend_testing::init_no_event_loop();
        let open = || Opening::default().window().unwrap();
        let dir = std::env::temp_dir().join(format!("jadawel-page-{}", std::process::id()));
        let file = dir.join("Jadawel").join("page-view");
        let win = open();
        remember_in(&win, file.clone());
        win.set_dark_theme(true);
        assert!(win.get_page_dark(), "dark is the default");
        win.invoke_toggle_page();
        assert!(!win.get_page_dark());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "-1");
        let again = open();
        remember_in(&again, file.clone());
        again.set_dark_theme(true);
        assert!(!again.get_page_dark(), "white is kept");
        again.invoke_toggle_page();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "1");
        // The light appearance is always white, and changes nothing.
        again.set_dark_theme(false);
        again.invoke_toggle_page();
        assert!(!again.get_page_dark() && !again.get_white_page());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
