// SPDX-License-Identifier: MPL-2.0
//! Type where to go in the name box.
use i_slint_backend_testing::{AccessibleLiveness, ElementHandle};
use jadawel_core::{EditSession, TableCreateOptions};
use jadawel_slint::{bind_editor, CellFormat, EditAction as A, JadawelEditor, Places};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};
use std::time::Duration;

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
fn go_to_a_relative_name_starts_over_at_each_selection() {
    for rtl in [false, true] {
        let mut wb = book(rtl).workbook().clone();
        wb.defined_names.insert("NextValue".into(), "B2".into());
        wb.defined_names
            .insert("Previous".into(), "XFD1048576".into());
        let w = window(EditSession::from_workbook(wb), rtl);
        go(&w, "D5");
        press(
            &w,
            &[
                Key::Control.into(),
                if rtl { "ل".into() } else { "g".into() },
            ],
        );
        write(&w, "NextValue");
        press(&w, &[Key::Return.into()]);
        assert_eq!(w.get_address(), "E6");
        assert_eq!(w.get_place_name(), "");
        go(&w, "NextValue");
        assert_eq!(w.get_address(), "F7");
        go(&w, "Previous");
        assert_eq!(w.get_address(), "E6");
        go(&w, "Rates");
        assert_eq!(w.get_address(), "B3");
        go(&w, "Items");
        assert_eq!(w.get_place_name(), "Items");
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
        // Without the heading.
        ("items", 1, "B3"),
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

#[test]
fn hidden_cells_at_the_edge_do_not_select_the_ones_next_to_them() {
    for (hidden, left) in [(4..=4, "B6"), (1..=2, "B1")] {
        let mut s = EditSession::new_blank(false);
        for row in 0..6 {
            s.set_cell_input(0, row, 1, "7").unwrap();
        }
        s.hide_rows(0, hidden.clone()).unwrap();
        let mut wb = s.workbook().clone();
        let sheet = wb.sheets[0].name.clone();
        let value = format!("'{sheet}'!$B$2:$B$5");
        wb.defined_names.insert("Part".into(), value);
        let hidden_row = hidden.start() + 1;
        for typed in ["B2:B5", "Part"] {
            let w = window(EditSession::from_workbook(wb.clone()), false);
            go(&w, typed);
            assert_eq!(w.get_message(), "", "{typed}");
            assert!(w.invoke_action(A::Clear, 0));
            go(&w, left);
            assert_eq!(w.get_draft(), "7", "{left} is not in {typed}");
            go(&w, "B4");
            assert_eq!(w.get_draft(), "", "{typed}");
            // Nothing of these is seen, so nothing gets selected.
            for all_hidden in [format!("B{hidden_row}"), format!("{0}:{0}", hidden_row)] {
                go(&w, &all_hidden);
                assert_eq!(w.get_message(), "This is in hidden rows or columns.");
                assert_eq!(w.get_address(), "B4");
                press(&w, &[Key::Escape.into()]);
            }
        }
    }
}

#[test]
fn thousands_of_names_are_listed_at_once() {
    let mut wb = book(false).workbook().clone();
    for number in 0..5000 {
        let (name, value) = (format!("Name_{number:04}"), format!("$C${}", number + 1));
        wb.defined_names.insert(name, value);
    }
    let w = window(EditSession::from_workbook(wb), false);
    let start = std::time::Instant::now();
    press(&w, &[Key::F5.into()]);
    let took = start.elapsed();
    assert_eq!(names(&w).len(), 5004);
    // A build for tests is many times slower.
    if !cfg!(debug_assertions) {
        assert!(took < Duration::from_millis(200), "{took:?}");
    }
    write(&w, "name_٤٩٩");
    assert_eq!(names(&w).len(), 10);
    press(&w, &[Key::UpArrow.into()]);
    press(&w, &[Key::Return.into()]);
    assert_eq!(w.get_address(), "C5000");
}

#[test]
fn the_box_shows_the_name_of_the_selected_cells() {
    let w = window(book(false), false);
    go(&w, "rates");
    assert_eq!(
        (w.get_place_name(), w.get_address()),
        ("Rates".into(), "B3".into())
    );
    press(&w, &[Key::DownArrow.into()]);
    assert_eq!(w.get_place_name(), "");
    go(&w, "Items");
    assert_eq!(w.get_place_name(), "Items");
    // Two areas are more than the name stands for.
    go(&w, "Items,D9");
    assert_eq!(w.get_message(), "");
    assert_eq!(
        (w.get_place_name(), w.get_address()),
        ("".into(), "B3".into())
    );
}

#[test]
fn f5_works_in_the_font_field() {
    let w = window(book(false), false);
    let label = "Font size";
    let field = ElementHandle::find_by_accessible_label(&w, label);
    let field = field.into_iter().next().unwrap();
    let (at, size) = (field.absolute_position(), field.size());
    let position = LogicalPosition::new(at.x + 6., at.y + size.height / 2.);
    let button = PointerEventButton::Left;
    let window = w.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    assert!(w.global::<CellFormat>().get_typing());
    go(&w, "D4");
    assert_eq!(w.get_address(), "D4");
}

#[test]
fn recent_destinations_are_qualified_deduplicated_and_local_to_the_window() {
    for rtl in [false, true] {
        let w = window(book(rtl), rtl);
        go(&w, "الأسعار!C٥");
        go(&w, "C5");
        assert!(w.invoke_action(A::SelectSheet, 0));
        press(&w, &[Key::F5.into()]);
        let recent = w.global::<Places>().get_recent();
        assert_eq!(recent.row_count(), 1);
        assert_eq!(recent.row_data(0).unwrap(), "'الأسعار'!C5");
        press(&w, &[Key::Tab.into()]);
        press(&w, &[Key::Tab.into()]);
        press(&w, &[Key::Return.into()]);
        assert_eq!((w.get_active_sheet(), w.get_address()), (1, "C5".into()));
        assert!(!w.get_dirty());
        let other = window(book(rtl), rtl);
        press(&other, &[Key::F5.into()]);
        assert_eq!(other.global::<Places>().get_recent().row_count(), 0);
    }
}

#[test]
fn special_is_announced_and_uses_the_active_region() {
    for rtl in [false, true] {
        let w = window(book(rtl), rtl);
        go(&w, "الأسعار!B4");
        press(&w, &[Key::F5.into()]);
        press(&w, &[Key::Tab.into()]);
        press(&w, &[Key::UpArrow.into()]);
        let label = if rtl {
            "المنطقة الحالية"
        } else {
            "Current region"
        };
        assert!(ElementHandle::find_by_accessible_label(&w, label)
            .any(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite)));
        press(&w, &[Key::Return.into()]);
        assert_eq!(w.get_address(), "B2");
        assert!(!w.get_dirty());
        assert!(!w.global::<Places>().invoke_special("comments".into()));
        assert_eq!(w.get_address(), "B2");
    }
}

#[test]
fn manage_names_with_the_keyboard_in_both_languages() {
    use jadawel_slint::NameForm;
    for rtl in [false, true] {
        let mut s = EditSession::new_blank(rtl);
        s.set_name(None, None, "Rate", "=2", "tax").unwrap();
        s.set_name(Some(0), None, "Wrong", "=#REF!", "").unwrap();
        let w = window(s, rtl);
        press(&w, &[Key::Control.into(), Key::F3.into()]);
        assert_eq!(w.get_dialog(), "names");
        let form = w.global::<NameForm>();
        let title = if rtl {
            "إدارة الأسماء"
        } else {
            "Name Manager"
        };
        assert!(ElementHandle::find_by_accessible_label(&w, title)
            .next()
            .is_some());
        assert_eq!(form.get_items().row_count(), 2);
        assert_eq!(form.get_note(), "tax");
        press(&w, &[Key::Return.into()]);
        form.set_title("سعر".into());
        press(&w, &[Key::Return.into()]);
        assert!(form.get_items().iter().any(|n| n.title == "سعر"));
        press(&w, &[Key::Delete.into()]);
        assert_eq!(form.get_items().row_count(), 1);
        press(&w, &[Key::Escape.into()]);
        assert_eq!(w.get_dialog(), "");
        assert!(w.get_dirty());
    }
}

#[test]
fn manager_filters_error_values_and_scope() {
    let mut s = EditSession::new_blank(false);
    s.set_name(None, None, "Amount", "=2", "").unwrap();
    s.set_name(Some(0), None, "Wrong", "=#REF!", "").unwrap();
    let w = window(s, false);
    w.invoke_run_command(165);
    assert!(ElementHandle::find_by_accessible_label(&w, "Name Manager")
        .next()
        .is_some());
    let form = w.global::<jadawel_slint::NameForm>();
    for (filter, expected) in [(1, "Wrong"), (2, "Amount"), (3, "Wrong")] {
        form.invoke_refresh(filter);
        assert_eq!(form.get_items().row_count(), 1);
        assert_eq!(form.get_items().row_data(0).unwrap().title, expected);
    }
}

#[test]
fn heading_picker_is_created_on_demand_and_reopens_as_manager() {
    let w = window(book(false), false);
    let shown = |label: &str| {
        ElementHandle::find_by_accessible_label(&w, label)
            .next()
            .is_some()
    };
    assert!(!shown("Name Manager"));
    w.invoke_run_command(166);
    assert!(shown("Create Names from Selection"));
    assert!(w.global::<jadawel_slint::NameForm>().get_top_edge());
    press(&w, &[Key::Escape.into()]);
    assert!(!shown("Create Names from Selection"));
    w.invoke_run_command(165);
    assert!(shown("Name Manager"));
    assert_eq!(
        w.global::<jadawel_slint::NameForm>()
            .get_items()
            .row_count(),
        2
    );
    press(&w, &[Key::Escape.into()]);
    assert_eq!(w.get_dialog(), "");
}
