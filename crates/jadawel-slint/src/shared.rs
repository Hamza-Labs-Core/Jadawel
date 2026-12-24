// SPDX-License-Identifier: MPL-2.0
//! What Jadawel shares with the other Maktab apps: the Settings window, whose
//! language, theme and dark page are one choice for all of them, and the help
//! window with the guide of `docs/guide`.
use maktab_kit::settings::{self, Look};
use maktab_kit::shared::{Choices, Language, Theme};
use slint::ComponentHandle;

use crate::chrome::APP;
use crate::reopen::Opening;
use crate::JadawelEditor;

/// The user guide, checked and embedded by `build.rs`.
static GUIDE: maktab_kit::guide::Source = include!(concat!(env!("OUT_DIR"), "/guide.rs"));

/// Where "Open online" finds the same guide.
const SITE: &str = "https://jadawel.hamzalabs.dev";

/// Read the shared settings before the first window. What the command line
/// asks for counts for this run only.
pub fn start(opening: &Opening) {
    if !settings::active() {
        settings::start(Choices::default());
    }
    settings::for_this_run(Choices {
        language: opening.rtl.map(|rtl| {
            if rtl {
                Language::Arabic
            } else {
                Language::English
            }
        }),
        theme: opening.dark.then_some(Theme::Dark),
        ..Choices::default()
    });
}

/// A version from before the shared settings closed for the update to this
/// one, in the dark appearance. It counts only where no Maktab app has a
/// choice yet. That version always started light, so someone chose dark. Its
/// language says nothing: it came from the file, or was Arabic without one.
pub(crate) fn hand_over_dark() {
    if settings::active() {
        settings::start(Choices {
            theme: Some(Theme::Dark),
            ..Choices::default()
        });
    }
}

/// Give a window the shared Settings and help. From here on it follows the
/// shared choices.
pub fn install(win: &JadawelEditor) {
    let page = win.as_weak();
    win.on_page_chosen(move |white| {
        if let Some(win) = page.upgrade() {
            let shade = win.get_page_shade();
            settings::choose_page(if white { -shade } else { shade });
        }
    });
    win.on_switch_theme(|| {
        settings::toggle_theme();
    });
    win.on_switch_language(|| {
        settings::toggle_language();
    });
    maktab_kit::install_settings! {
        ui: *win, app: APP, types: crate, window: SettingsWindow,
        applied: |ui: &JadawelEditor, look: &Look| {
            ui.set_page_shade(look.page.abs());
            ui.set_white_page(look.page < 0);
        },
    }
    win.on_open_online(|address| browse(&address));
    let weak = win.as_weak();
    maktab_kit::install_help! {
        ui: *win, app: APP, types: crate, guide: &GUIDE, site: SITE,
        online: move |address: &str| {
            if let Some(win) = weak.upgrade() {
                win.invoke_ask_online(address.into());
                crate::chrome::raise(win.window());
            }
        },
    }
}

/// Show a page of the website in the browser.
fn browse(address: &str) {
    if !address.starts_with(SITE) {
        return;
    }
    let mut command = if cfg!(windows) {
        std::process::Command::new("explorer")
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else {
        std::process::Command::new("xdg-open")
    };
    if let Err(error) = command.arg(address).spawn() {
        tracing::warn!(kind = ?error.kind(), "could not open the browser");
    }
}
