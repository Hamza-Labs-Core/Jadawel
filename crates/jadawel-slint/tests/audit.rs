// SPDX-License-Identifier: MPL-2.0
use i_slint_backend_testing::ElementHandle;
use jadawel_core::{Cell, CellValue, EditSession, Sheet, SourceFormat, Workbook};
use jadawel_slint::{bind_editor, Audit, EditAction, JadawelEditor};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, SharedString};

fn book(rtl: bool) -> EditSession {
    let mut wb = Workbook::new("Budget", SourceFormat::Xlsx);
    let mut first = Sheet::new("Total");
    first.right_to_left = rtl;
    first.set_cell(
        0,
        0,
        Cell {
            formula: Some("Costs!B2+2*3".into()),
            value: CellValue::Number(10.),
            ..Default::default()
        },
    );
    let mut second = Sheet::new("Costs");
    second.right_to_left = rtl;
    second.set_cell(
        1,
        1,
        Cell {
            value: CellValue::Number(4.),
            ..Default::default()
        },
    );
    wb.sheets = vec![first, second];
    wb.defined_names.insert("Rate".into(), "Costs!$B$2".into());
    EditSession::from_workbook(wb)
}

fn window(session: EditSession, rtl: bool) -> JadawelEditor {
    // Once for each test, however many windows it opens.
    thread_local!(static STARTED: () = i_slint_backend_testing::init_no_event_loop());
    STARTED.with(|()| ());
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, session, None).unwrap();
    let size = LogicalSize::new(1440., 900.);
    w.window().set_size(size.to_physical(1.));
    w.window().dispatch_event(WindowEvent::Resized { size });
    w.show().unwrap();
    w.set_ui_rtl(rtl);
    w.invoke_focus_grid();
    w
}

fn press(w: &JadawelEditor, keys: &[SharedString]) {
    for text in keys.iter().cloned() {
        w.window().dispatch_event(WindowEvent::KeyPressed { text });
    }
    for text in keys.iter().rev().cloned() {
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
}

#[test]
fn toggle_steps_trace_and_watch_in_both_languages() {
    for rtl in [false, true] {
        let w = window(book(rtl), rtl);
        let pane = w.global::<Audit>();
        let chord = [Key::Control.into(), "`".into()];
        press(&w, &chord);
        assert!(pane.get_showing());
        assert_eq!(w.get_view_flags().row_data(3), Some(true));
        assert_eq!(w.get_original(), "=Costs!B2+2*3");
        press(&w, &chord);
        assert!(!pane.get_showing());
        assert_eq!(w.get_view_flags().row_data(3), Some(false));
        w.invoke_run_command(223);
        assert_eq!(pane.get_count(), 3);
        assert_eq!(pane.get_start(), 0);
        press(&w, &[Key::Return.into()]);
        assert_eq!(pane.get_start(), 1);
        assert!(pane.get_rows().row_data(0).unwrap().detail.contains("→ 6"));
        press(&w, &[Key::DownArrow.into()]);
        assert!(pane.get_rows().row_data(0).unwrap().detail.contains("→ 10"));
        w.invoke_run_command(227);
        w.invoke_run_command(227);
        assert_eq!(pane.get_count(), 1);
        let row = pane.get_rows().row_data(0).unwrap();
        assert!(row.detail.contains("Budget") && row.detail.contains("=Costs!B2+2*3"));
        w.invoke_run_command(220);
        let row = pane.get_rows().row_data(0).unwrap();
        assert!(row.cell.contains("Costs!B2"));
        assert_eq!(
            row.detail,
            if rtl {
                "ورقة أخرى"
            } else {
                "Other sheet"
            }
        );
        slint::platform::update_timers_and_animations();
        let label = format!("{}  {}\n{}", row.cell, row.value, row.detail);
        assert!(ElementHandle::find_by_accessible_label(&w, &label)
            .next()
            .is_some());
        press(&w, &[Key::Return.into()]);
        assert_eq!((w.get_active_sheet(), w.get_address().as_str()), (1, "B2"));
        w.invoke_run_command(221);
        assert!(pane
            .get_rows()
            .row_data(0)
            .unwrap()
            .cell
            .contains("Total!A1"));
        w.invoke_run_command(222);
        assert!(!pane.get_open());
        w.invoke_run_command(227);
        assert_eq!(pane.get_count(), 2);
        assert!(pane.get_rows().row_data(1).unwrap().detail.contains("Rate"));
        w.set_draft("7".into());
        assert!(w.invoke_action(EditAction::Commit, 0));
        assert_eq!(pane.get_rows().row_data(0).unwrap().value, "13");
        assert_eq!(pane.get_rows().row_data(1).unwrap().value, "7");
        w.invoke_run_command(226);
        press(&w, &[Key::Delete.into()]);
        assert_eq!(pane.get_count(), 1);
        assert!(pane
            .get_rows()
            .row_data(0)
            .unwrap()
            .cell
            .contains("Costs!B2"));
    }
}
