// SPDX-License-Identifier: MPL-2.0
//! The editor's frameless Maktab title bar, wired to the shared Maktab kit:
//! window actions (move, resize, minimize, maximize, close), the command
//! field's filter, the suite switcher, Snap Layouts on the maximize button, and
//! F6 into the title bar.
use std::time::Duration;

use maktab_kit::{commands, snap, suite, window, App};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, SharedString, Timer};

use crate::{JadawelEditor, JadawelWindow, PaletteItem, UpdatePhase};

/// This app in the suite switcher.
pub const APP: App = App::Jadawel;

/// Connect the editor's title bar: window actions, the command filter, the
/// suite switcher, Snap Layouts and F6.
pub fn bind_chrome(win: &JadawelEditor) {
    win.set_installed(suite::installed_model(APP));
    let weak = win.as_weak();
    win.on_chrome(move |action| {
        if let Some(w) = weak.upgrade() {
            window::act(&w, action.as_str());
        }
    });
    win.on_launch(|index| suite::launch(APP, index));
    win.on_filter(|items, query| {
        commands::filter(&items, &query, |c: &PaletteItem| {
            [c.ar.clone(), c.en.clone(), c.keys.clone()]
        })
    });
    let weak = win.as_weak();
    win.on_focus_title_bar(move || {
        if let Some(w) = weak.upgrade() {
            focus_title_bar(&w);
        }
    });
    let weak = win.as_weak();
    win.on_focus_update_banner(move || {
        if let Some(w) = weak.upgrade() {
            focus_update_banner(&w);
        }
    });
    snap::install(
        win,
        snap::Hooks {
            rect: |ui: &JadawelEditor| snap::ButtonRect {
                x: ui.get_maximize_x(),
                y: ui.get_maximize_y(),
                width: ui.get_maximize_width(),
                height: ui.get_maximize_height(),
            },
            state: |ui: &JadawelEditor, hovered, pressed| {
                ui.set_maximize_hovered(hovered);
                ui.set_maximize_pressed(pressed);
            },
            toggle: |ui: &JadawelEditor| ui.invoke_chrome("maximize".into()),
            // The editor's dialogs open below the title bar and never cover it.
            covered: |_| false,
        },
    );
}

/// Put the keyboard focus on the title bar's first button (the suite
/// switcher). The grid keeps Tab for moving between cells, so F6 is the way
/// in. The kit's title bar has no call for this, so the editor focuses the
/// stop just before it and, once the key handler has returned, moves the focus
/// one step on, as Tab would.
/// Put the keyboard focus on the title bar's first button (the suite
/// switcher). The grid keeps Tab for moving between cells, so F6 is the way
/// in. The kit's title bar has no call for this, so the editor focuses the
/// stop just before it and, once the key handler has returned, moves the focus
/// one step on, as Tab would.
pub fn focus_title_bar(ui: &JadawelEditor) {
    ui.invoke_enter_title_bar();
    let weak = ui.as_weak();
    Timer::single_shot(Duration::ZERO, move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        // Only if nothing took the focus in the meantime.
        if ui.get_title_bar_entry_has_focus() {
            let tab: SharedString = Key::Tab.into();
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: tab.clone() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text: tab });
        }
    });
}

/// Put the keyboard focus on the update banner's first actionable button
/// without stealing spreadsheet Tab navigation.
pub fn focus_update_banner(ui: &JadawelEditor) {
    if ui.get_update_phase() == UpdatePhase::Idle {
        return;
    }
    ui.invoke_enter_update_banner();
    let weak = ui.as_weak();
    Timer::single_shot(Duration::ZERO, move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if ui.get_update_banner_entry_has_focus() {
            let tab: SharedString = Key::Tab.into();
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: tab.clone() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text: tab });
        }
    });
}

/// Put the keyboard focus on the viewer window's update banner without
/// stealing spreadsheet Tab navigation.
pub fn focus_update_banner_window(ui: &JadawelWindow) {
    if ui.get_update_phase() == UpdatePhase::Idle {
        return;
    }
    ui.invoke_cancel_focus_recovery();
    ui.invoke_enter_update_banner();
    let weak = ui.as_weak();
    Timer::single_shot(Duration::ZERO, move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if ui.get_update_banner_entry_has_focus() {
            let tab: SharedString = Key::Tab.into();
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: tab.clone() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text: tab });
        }
    });
}
