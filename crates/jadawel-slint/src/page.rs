// SPDX-License-Identifier: MPL-2.0
//! The page of the grid in the dark appearance: dark, or white if the user
//! chose so. The choice is kept for the next window.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use jadawel_core::write::write_bytes_atomic;

use crate::JadawelEditor;

/// The same format as the page choice of the other Maktab apps: a palette
/// number, negative for the white page.
const FILE: &str = "page-view";

/// Where Jadawel keeps the user's choices, the list of recent files and its logs. "Delete
/// my data" deletes it all: in the uninstaller on Windows, and in Maktab Setup
/// on macOS and Linux.
pub fn data_folder() -> Option<PathBuf> {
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

/// Where versions before 0.1.45 kept the page choice.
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
        remember_in(win, old_folder().as_deref(), folder.join(FILE));
    }
}

/// The page choice kept last. One in the old folder moves to the new one, which always wins. No
/// window writes to the old folder again, also when several start together. If the move fails,
/// the old one stays for the next start.
fn kept(old: Option<&Path>, file: &Path) -> Option<String> {
    let read = |file: &Path| std::fs::read_to_string(file).ok();
    let before = old.map(|old| old.join(FILE));
    let Some(before) = before.filter(|before| before.is_file()) else {
        return read(file);
    };
    let choice = |text: &String| text.trim().parse::<i32>().is_ok();
    if let Some(now) = read(file).filter(choice) {
        clear(&before);
        return Some(now);
    }
    // Without a text, another window has just moved it.
    let text = read(&before);
    if let Some(text) = text.as_ref().filter(|_| !file.exists()) {
        // Another window may be first. Its file stays, as a newer choice may be in it.
        if let Err(error) = put(file, text, false) {
            if !file.exists() {
                tracing::warn!(%error, "could not move the page color");
            }
        }
    }
    // A damaged file is no choice, so the old one still counts.
    let now = read(file).filter(choice);
    if now.is_some() {
        clear(&before);
    }
    now.or(text)
}

/// Removes the old file, and its folder when nothing else is in it.
fn clear(before: &Path) {
    let _ = std::fs::remove_file(before);
    let _ = before.parent().map(std::fs::remove_dir);
}

/// Writes the whole file or nothing, so a full disk loses no choice.
fn put(file: &Path, text: &str, replace: bool) -> jadawel_core::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    write_bytes_atomic(text.as_bytes(), file, None, replace)
}

fn remember_in(win: &JadawelEditor, old: Option<&Path>, file: PathBuf) {
    let white = kept(old, &file)
        .and_then(|s| s.trim().parse::<i32>().ok())
        .is_some_and(|n| n < 0);
    win.set_white_page(white);
    win.on_page_chosen(move |white| {
        if let Err(error) = put(&file, if white { "-1" } else { "1" }, true) {
            tracing::warn!(%error, "could not remember the page color");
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
        let (old, file) = (dir.join("old"), dir.join("new").join(FILE));
        let before = |text: &str| {
            std::fs::create_dir_all(&old).unwrap();
            std::fs::write(old.join(FILE), text).unwrap();
        };
        let read = |file: &Path| std::fs::read_to_string(file).unwrap();
        // Nothing was chosen: nothing is made.
        assert_eq!(kept(Some(&old), &file), None);
        assert_eq!(kept(None, &file), None);
        assert!(!dir.exists());
        // The choice moves, and the empty folder goes.
        before("-1");
        assert_eq!(kept(Some(&old), &file).as_deref(), Some("-1"));
        assert_eq!(read(&file), "-1");
        assert!(!old.exists());
        // The new folder wins, and other files stay.
        before("1");
        std::fs::write(old.join("other"), "kept").unwrap();
        assert_eq!(kept(Some(&old), &file).as_deref(), Some("-1"));
        assert!(!old.join(FILE).exists());
        assert_eq!(read(&old.join("other")), "kept");
        // A damaged file in the new folder is no choice: the old one counts and stays.
        let damaged = dir.join("damaged").join(FILE);
        std::fs::create_dir_all(dir.join("damaged")).unwrap();
        std::fs::write(&damaged, "").unwrap();
        before("-1");
        assert_eq!(kept(Some(&old), &damaged).as_deref(), Some("-1"));
        assert_eq!(read(&old.join(FILE)), "-1");
        // A file is where the new folder should be: the old choice counts and stays.
        before("-1");
        let blocked = file.join(FILE);
        assert_eq!(kept(Some(&old), &blocked).as_deref(), Some("-1"));
        assert_eq!(read(&old.join(FILE)), "-1");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn windows_that_start_together_all_get_the_old_choice() {
        let dir = std::env::temp_dir().join(format!("jadawel-page-many-{}", std::process::id()));
        for round in 0..20 {
            let (old, new) = (dir.join("old"), dir.join(round.to_string()));
            let file = new.join(FILE);
            std::fs::create_dir_all(&old).unwrap();
            std::fs::write(old.join(FILE), "-1").unwrap();
            let start = std::sync::Barrier::new(8);
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| {
                        start.wait();
                        assert_eq!(kept(Some(&old), &file).as_deref(), Some("-1"));
                    });
                }
            });
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "-1");
            assert!(!old.join(FILE).exists());
            assert_eq!(
                std::fs::read_dir(&new).unwrap().count(),
                1,
                "nothing is left over"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_white_page_is_remembered() {
        i_slint_backend_testing::init_no_event_loop();
        let open = || Opening::default().window().unwrap();
        let dir = std::env::temp_dir().join(format!("jadawel-page-{}", std::process::id()));
        let file = dir.join("Jadawel").join("page-view");
        let win = open();
        remember_in(&win, None, file.clone());
        win.set_dark_theme(true);
        assert!(win.get_page_dark(), "dark is the default");
        win.invoke_toggle_page();
        assert!(!win.get_page_dark());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "-1");
        let again = open();
        remember_in(&again, None, file.clone());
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
