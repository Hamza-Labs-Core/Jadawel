// SPDX-License-Identifier: MPL-2.0
//! The computer shuts down while a workbook is open. With unsaved work the window asks and
//! stays, with none it holds nothing up. Real windows on Windows and macOS, with the messages
//! of the system.
mod system;

use jadawel_slint::{
    keep_unsaved_work_in, leaving::hear_the_end, open_editor_file, EditAction, JadawelEditor,
    PrintState,
};
use slint::ComponentHandle;
use std::path::{Path, PathBuf};
use system::{end, has_copy, later, log};

fn copies(folder: &Path) -> PathBuf {
    folder.join("recovery")
}

fn child(case: &str, folder: &Path) {
    // No display there. The signal needs none.
    #[cfg(target_os = "linux")]
    i_slint_backend_testing::init_integration_test_with_system_time();
    let file = folder.join("plan.csv");
    std::fs::write(&file, "a,1\n").unwrap();
    let copies = copies(folder);
    keep_unsaved_work_in(Some(copies.clone()));
    let ui = JadawelEditor::new().unwrap();
    open_editor_file(&ui, file).unwrap();
    ui.set_ui_rtl(false);
    // As the app does it.
    hear_the_end(&ui);
    ui.show().unwrap();
    ui.invoke_focus_grid();

    let (weak, case) = (ui.as_weak(), case.to_owned());
    later(3000, move || {
        let ui = weak.unwrap();
        match case.as_str() {
            "changed" => {
                ui.set_draft("typed".into());
                assert!(ui.invoke_action(EditAction::Commit, 0));
            }
            // No sheet can have this name.
            "refused" => {
                ui.invoke_open_dialog("rename".into(), ui.get_sheet_name());
                ui.set_parameter("a/b".into());
            }
            // On its way to the printer, for as long as this program runs.
            "job" => {
                ui.global::<PrintState>().set_open(true);
                ui.global::<PrintState>().set_printing(true);
            }
            _ => {}
        }
        assert_eq!(ui.get_dirty(), case == "changed");
        log("ready");
        let weak = ui.as_weak();
        later(2500, move || see(&weak.unwrap(), &copies));
        let reason = if case == "job" {
            "being printed"
        } else {
            "unsaved changes"
        };
        end(ui.window(), reason);
    });
    slint::run_event_loop().unwrap();
    log("left");
}

/// What is on screen some time later, for a program that is still there.
fn see(ui: &JadawelEditor, copies: &Path) {
    assert!(ui.window().is_visible());
    if ui.get_unsaved_open() {
        assert!(has_copy(copies, "xlsx"), "no recovery copy");
        log("asks");
        // Closed by the answer, the last window ends the loop.
        return ui.invoke_discard();
    }
    log(if ui.global::<PrintState>().get_asking() {
        "asks about the print job"
    } else if ui.get_dialog() == "rename" && !ui.get_message().is_empty() {
        "says what is wrong"
    } else {
        "goes on"
    });
    slint::quit_event_loop().unwrap();
}

fn main() {
    if let Some((case, folder)) = system::case() {
        return child(&case, &folder);
    }
    let cases: &[(&str, &[&str])] = if cfg!(windows) {
        &[
            ("clean", &["ready", "may end", "goes on", "left"]),
            ("changed", &["ready", "not yet", "asks", "left"]),
            (
                "refused",
                &["ready", "not yet", "says what is wrong", "left"],
            ),
            (
                "job",
                &["ready", "not yet", "asks about the print job", "left"],
            ),
        ]
    } else if cfg!(target_os = "macos") {
        // Without a question the system ends the program at once.
        &[
            ("clean", &["ready"]),
            ("changed", &["ready", "asks", "left"]),
            ("refused", &["ready", "says what is wrong", "left"]),
            ("job", &["ready", "asks about the print job", "left"]),
        ]
    } else {
        &[("clean", &["ready"]), ("changed", &["ready"])]
    };
    system::check(cases, |case, folder| {
        // On Linux the copy is all there is.
        if cfg!(target_os = "linux") {
            let copies = copies(folder);
            assert_eq!(has_copy(&copies, "xlsx"), case == "changed", "{case}");
        }
    });
}
