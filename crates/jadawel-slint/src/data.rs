// SPDX-License-Identifier: MPL-2.0
//! The folder of what Jadawel keeps for itself.
use std::ffi::OsString;
use std::path::PathBuf;

/// Where Jadawel keeps the list of recent files, its logs and the copies of
/// unsaved work. "Delete my data" deletes it all: in the uninstaller on Windows, and in Maktab Setup on macOS
/// and Linux. Language, theme and dark page are not here: they belong to all
/// Maktab apps, and the Kit keeps them. It takes over the page choice that
/// versions before the shared settings kept in this folder.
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
