// SPDX-License-Identifier: MPL-2.0
//! Window behavior behind the frameless Maktab title bar (move, resize,
//! maximize, close), the command-field filter and the suite switcher.
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Model, ModelRc, Timer, VecModel};

use crate::{JadawelEditor, PaletteItem};

/// Suite apps in switcher order: (install folder name, executable stem).
pub const SUITE: [(&str, &str); 7] = [
    ("Maktab", "maktab"),
    ("Nosos", "nosos"),
    ("Jadawel", "jadawel"),
    ("Shara2e7", "shara2e7"),
    ("Wathaeq", "wathaeq"),
    ("Rosoom", "rosoom"),
    ("Bareed", "bareed"),
];
/// This app's row in [`SUITE`].
pub const CURRENT: usize = 2;
const WEBSITE: &str = "https://maktab.hamzalabs.dev";

/// Connect the editor's title bar: window actions, the command filter and the
/// suite switcher.
pub fn bind_chrome(win: &JadawelEditor) {
    win.set_installed(ModelRc::from(Rc::new(VecModel::from(installed()))));
    let weak = win.as_weak();
    win.on_chrome(move |action| {
        if let Some(w) = weak.upgrade() {
            act(&w, action.as_str());
        }
    });
    win.on_launch(|index| {
        if let Ok(index) = usize::try_from(index) {
            launch(index);
        }
    });
    win.on_filter(|items, query| {
        let kept: Vec<PaletteItem> = items
            .iter()
            .filter(|item| {
                matches(
                    query.as_str(),
                    &[item.ar.as_str(), item.en.as_str(), item.keys.as_str()],
                )
            })
            .collect();
        ModelRc::from(Rc::new(VecModel::from(kept)))
    });
}

/// Run one title-bar action: `drag`, `minimize`, `maximize`, `close`, `sync`
/// or `resize0`..`resize7` (N, S, W, E, NW, NE, SW, SE).
pub fn act(ui: &JadawelEditor, action: &str) {
    let window = ui.window();
    match action {
        "minimize" => window.set_minimized(true),
        "maximize" => {
            window.set_maximized(!window.is_maximized());
            ui.set_window_maximized(window.is_maximized());
        }
        "sync" => {
            if ui.get_window_maximized() != window.is_maximized() {
                ui.set_window_maximized(window.is_maximized());
            }
        }
        "close" => {
            // Leave the pointer handler first; the close guard may open a dialog.
            let weak = ui.as_weak();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.window()
                        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
                }
            });
        }
        _ => native::drag(ui, action),
    }
}

#[cfg(feature = "winit")]
mod native {
    use std::time::Duration;

    use slint::platform::{PointerEventButton, WindowEvent};
    use slint::winit_030::{winit::window::ResizeDirection, WinitWindowAccessor};
    use slint::{ComponentHandle, LogicalPosition, Timer};

    use crate::JadawelEditor;

    /// Hand a move or an edge resize to the OS, which keeps Aero Snap working.
    pub fn drag(ui: &JadawelEditor, action: &str) {
        use ResizeDirection::*;
        let edge = action
            .strip_prefix("resize")
            .and_then(|n| n.parse::<usize>().ok());
        let started = ui.window().with_winit_window(|w| match edge {
            None if action == "drag" => w.drag_window().is_ok(),
            Some(i) => [
                North, South, West, East, NorthWest, NorthEast, SouthWest, SouthEast,
            ]
            .get(i)
            .is_some_and(|&d| w.drag_resize_window(d).is_ok()),
            None => false,
        });
        if started == Some(true) {
            // The OS move/size loop consumes the button release. End the press
            // here, or the title bar keeps the pointer grab.
            let weak = ui.as_weak();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.window().dispatch_event(WindowEvent::PointerReleased {
                        position: LogicalPosition::new(-1., -1.),
                        button: PointerEventButton::Left,
                    });
                }
            });
        }
    }
}

#[cfg(not(feature = "winit"))]
mod native {
    /// Without the native window backend there is no OS move or resize loop.
    pub fn drag(_ui: &crate::JadawelEditor, _action: &str) {}
}

fn executable(stem: &str) -> String {
    format!("{stem}{}", std::env::consts::EXE_SUFFIX)
}

/// Where a sibling app may be: next to this executable, then the per-user
/// install folder the suite installers use.
fn candidates(title: &str, stem: &str) -> Vec<PathBuf> {
    let exe = executable(stem);
    let mut paths = vec![];
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
    {
        paths.push(dir.join(&exe));
    }
    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            let programs = local.join("Programs").join(title);
            paths.push(programs.join("current").join(&exe));
            paths.push(programs.join(&exe));
        }
    }
    paths
}

fn locate(index: usize) -> Option<PathBuf> {
    let (title, stem) = SUITE.get(index)?;
    candidates(title, stem).into_iter().find(|p| p.is_file())
}

/// Which suite apps are on this device, in switcher order. This app always is.
pub fn installed() -> Vec<bool> {
    (0..SUITE.len())
        .map(|i| i == CURRENT || locate(i).is_some())
        .collect()
}

/// Start a sibling app, or open the suite website when it is not installed.
pub fn launch(index: usize) {
    if index == CURRENT || index >= SUITE.len() {
        return;
    }
    if let Some(path) = locate(index) {
        let _ = std::process::Command::new(path).spawn();
        return;
    }
    let opener = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener).arg(WEBSITE).spawn();
}

/// Case-insensitive match of a command-field query against an entry's texts.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty() || texts.iter().any(|t| t.to_lowercase().contains(&query))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_query_matches_either_language_and_shortcut() {
        assert!(matches("", &["حفظ", "Save"]));
        assert!(matches("  save ", &["حفظ نسخة", "Save a new copy"]));
        assert!(matches("دمج", &["دمج الخلايا", "Merge cells"]));
        assert!(matches("ctrl+b", &["", "", "Ctrl+B"]));
        assert!(!matches("chart", &["حفظ", "Save"]));
    }

    #[test]
    fn suite_lists_seven_apps_and_this_one_is_installed() {
        let found = installed();
        assert_eq!(found.len(), 7);
        assert!(found[CURRENT]);
        assert_eq!(SUITE[CURRENT].1, "jadawel");
        for (title, stem) in SUITE {
            let paths = candidates(title, stem);
            assert!(!paths.is_empty());
            assert!(paths.iter().all(|p| p.ends_with(executable(stem))));
        }
    }
}
