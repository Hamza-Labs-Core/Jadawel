// SPDX-License-Identifier: MPL-2.0
//! The page of the grid in the dark appearance: dark, or white if the user
//! chose so. The choice is kept for the next window.
use std::path::PathBuf;

use crate::JadawelEditor;

/// Where Jadawel keeps the user's choices and the list of recent files.
pub(crate) fn settings_folder() -> Option<PathBuf> {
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
    // The same place and format as the page choice of the other Maktab apps: a
    // palette number, negative for the white page.
    if let Some(folder) = settings_folder() {
        remember_in(win, folder.join("page-view"));
    }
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
            tracing::warn!(kind = ?error.kind(), "could not remember the page colour");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reopen::Opening;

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
