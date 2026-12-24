// SPDX-License-Identifier: MPL-2.0
//! Type where to go in the name box.
use i_slint_backend_testing::{AccessibleLiveness, ElementHandle};
use jadawel_core::{EditSession, TableCreateOptions};
use jadawel_slint::{bind_editor, EditAction as A, JadawelEditor, Places};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};

/// A name and a table on the second sheet.
fn book(rtl: bool) -> EditSession {
    let mut s = EditSession::new_blank(rtl);
    s.set_cell_input(0, 0, 0, "1").unwrap();
    let second = s.add_sheet("الأسعار", !rtl).unwrap();
    for (row, value) in ["Item", "a", "b"].into_iter().enumerate() {
        s.set_cell_input(second, row as u32 + 1, 1, value).unwrap();
    }
    let options = TableCreateOptions {
        name: Some("Items".into()),
        ..TableCreateOptions::default()
    };
    s.create_table(second, 1, 1, 3, 1, options).unwrap();
    let mut wb = s.workbook().clone();
    let source = wb.sheets[second].name.clone();
    wb.defined_names
        .insert("Rates".into(), format!("'{source}'!$B$3:$C$4"));
    wb.defined_names.insert("Tax".into(), "0.15".into());
    EditSession::from_workbook(wb)
}

fn window(session: EditSession, rtl: bool) -> JadawelEditor {
    i_slint_backend_testing::init_no_event_loop();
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

fn write(w: &JadawelEditor, text: &str) {
    for c in text.chars() {
        press(w, &[c.into()]);
    }
}

fn go(w: &JadawelEditor, to: &str) {
    press(w, &[Key::F5.into()]);
    write(w, to);
    press(w, &[Key::Return.into()]);
}

fn names(w: &JadawelEditor) -> Vec<String> {
    let names = w.global::<Places>().get_names();
    names.iter().map(Into::into).collect()
}

#[test]
fn an_address_leads_to_the_cell() {
    for rtl in [false, true] {
        let w = window(book(rtl), rtl);
        let letter = if rtl { "ل" } else { "g" };
        press(&w, &[Key::Control.into(), letter.into()]);
        write(&w, "az4000");
        press(&w, &[Key::Return.into()]);
        assert_eq!(
            (w.get_address(), w.get_message()),
            ("AZ4000".into(), "".into())
        );
        // The cell is in view, and typing goes to it.
        assert!(w.get_cell_x() >= 0. && w.get_cell_x() < w.get_grid_width());
        assert!(w.get_cell_y() >= 0. && w.get_cell_y() < w.get_grid_height());
        write(&w, "7");
        press(&w, &[Key::Return.into()]);
        assert_eq!(w.get_address(), "AZ4001");
        go(&w, "AZ٤٠٠٠");
        assert_eq!(
            (w.get_address(), w.get_draft()),
            ("AZ4000".into(), "7".into())
        );
        // A range is selected from its first cell.
        go(&w, "A1:B3");
        assert_eq!((w.get_address(), w.get_count()), ("A1".into(), "1".into()));
        assert!(!w.get_can_redo());
    }
}

#[test]
fn names_tables_and_sheets_work_too() {
    let w = window(book(false), false);
    press(&w, &[Key::F5.into()]);
    let first = w.get_sheets().row_data(0).unwrap();
    // A name that stands for a number is not there.
    assert_eq!(names(&w), ["Items", "Rates", first.as_str(), "الأسعار"]);
    press(&w, &[Key::Escape.into()]);
    for (typed, sheet, address) in [
        ("rates", 1, "B3"),
        ("الأسعار!C5", 1, "C5"),
        ("items", 1, "B2"),
    ] {
        assert!(w.invoke_action(A::SelectSheet, 0));
        go(&w, typed);
        assert_eq!(
            (w.get_active_sheet(), w.get_address()),
            (sheet, address.into())
        );
        assert_eq!(w.get_message(), "", "{typed}");
    }
    let rtl = w.get_sheet_rtl();
    go(&w, &first);
    assert_eq!(w.get_active_sheet(), 0);
    assert_ne!(w.get_sheet_rtl(), rtl, "each sheet keeps its direction");
}

#[test]
fn the_list_is_used_with_the_arrows() {
    let w = window(book(false), false);
    press(&w, &[Key::F5.into()]);
    write(&w, "الأ");
    assert_eq!(names(&w), ["الأسعار"]);
    press(&w, &[Key::DownArrow.into()]);
    let said = ElementHandle::find_by_accessible_label(&w, "الأسعار")
        .any(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite));
    assert!(said, "a screen reader says the name");
    press(&w, &[Key::Return.into()]);
    assert_eq!(w.get_active_sheet(), 1);
    assert_eq!(w.get_dialog(), "");
}

#[test]
fn what_leads_nowhere_is_said_and_can_be_corrected() {
    for (rtl, unknown, no_cells) in [
        (
            false,
            "There is no cell, name, table or sheet called that.",
            "This name does not stand for cells.",
        ),
        (
            true,
            "لا توجد خلية ولا اسم ولا جدول ولا ورقة بهذا الاسم.",
            "هذا الاسم لا يدل على خلايا.",
        ),
    ] {
        let w = window(book(rtl), rtl);
        for (typed, message) in [("XFE1", unknown), ("Tax", no_cells)] {
            go(&w, typed);
            assert_eq!(w.get_message(), message, "{typed}");
            assert_eq!((w.get_active_sheet(), w.get_address()), (0, "A1".into()));
            // The text is still there, and what is typed goes on in it.
            press(&w, &[Key::Control.into(), "a".into()]);
            write(&w, "B2");
            press(&w, &[Key::Return.into()]);
            assert_eq!((w.get_address(), w.get_message()), ("B2".into(), "".into()));
            go(&w, "A1");
        }
        press(&w, &[Key::F5.into()]);
        write(&w, "C9");
        press(&w, &[Key::Escape.into()]);
        assert_eq!(w.get_address(), "A1");
        press(&w, &[Key::DownArrow.into()]);
        assert_eq!(w.get_address(), "A2");
    }
}

#[test]
fn what_is_typed_in_a_cell_is_stored_first() {
    let w = window(book(false), false);
    write(&w, "42");
    go(&w, "C3");
    assert_eq!(w.get_address(), "C3");
    go(&w, "A1");
    assert_eq!(w.get_draft(), "42");
    // An unfinished formula keeps its cell open.
    write(&w, "=SUM(");
    press(&w, &[Key::F5.into()]);
    write(&w, "5)");
    press(&w, &[Key::Return.into()]);
    assert_eq!(w.get_address(), "A2");
    go(&w, "A1");
    assert_eq!(w.get_draft(), "=SUM(5)");
}

#[test]
fn a_click_opens_the_box() {
    for rtl in [false, true] {
        let w = window(book(rtl), rtl);
        let label = if rtl {
            "مربع الاسم"
        } else {
            "Name box"
        };
        let field = ElementHandle::find_by_accessible_label(&w, label);
        let field = field.into_iter().next().unwrap();
        let (at, size) = (field.absolute_position(), field.size());
        let position = LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
        let button = PointerEventButton::Left;
        let window = w.window();
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
        write(&w, "D4");
        press(&w, &[Key::Return.into()]);
        assert_eq!(w.get_address(), "D4");
    }
}
