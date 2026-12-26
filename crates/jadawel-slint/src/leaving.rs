// SPDX-License-Identifier: MPL-2.0
//! What the system hears when it wants to end the app: at a shutdown, when the user signs
//! out, for an installer, and with Quit from the Dock.
use crate::JadawelEditor;
use maktab_kit::session::{self, Unsaved};

/// None of these close the window the usual way. With unsaved work it asks as its close
/// button does, and the session waits for the answer.
pub fn hear_the_end(win: &JadawelEditor) {
    session::install(
        win,
        |win, left| win.invoke_keep_now(left.as_millis() as i64),
        unsaved,
        is_closing,
    );
}

/// What closing the window now would lose or cut off. `keep-now` comes right before it, and
/// has brought in what was typed and not applied.
pub fn unsaved(win: &JadawelEditor) -> Unsaved {
    // It has asked already, before it agreed to the update.
    if win.get_update_installing() {
        return Unsaved::NOTHING;
    }
    let is_saving = win.get_choosing_place() || win.get_closing();
    Unsaved::of(
        win.invoke_has_unsaved(),
        crate::print::busy(win) || is_saving,
    )
}

/// The question is open, for closing or for an update, or its save, with everything that is
/// asked on the way, or a print job is not done.
pub fn is_closing(win: &JadawelEditor) -> bool {
    win.get_unsaved_open()
        || win.get_closing()
        || win.get_update_asking()
        || crate::print::busy(win)
}
