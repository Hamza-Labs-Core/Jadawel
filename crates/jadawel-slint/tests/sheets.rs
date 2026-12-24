// SPDX-License-Identifier: MPL-2.0
//! Whole sheets in the sheets pane: duplicate, move, hide and color.
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jadawel_core::EditSession;
use jadawel_slint::{bind_editor, EditAction as A, JadawelEditor, SheetTools};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model};

/// `Jan`, `Feb` and `Mar`, with their number in A1.
fn editor(rtl: bool) -> JadawelEditor {
    thread_local!(static STARTED: () = i_slint_backend_testing::init_no_event_loop());
    STARTED.with(|()| ());
    let mut s = EditSession::new_blank(rtl);
    s.rename_sheet(0, "Jan").unwrap();
    s.add_sheet("Feb", rtl).unwrap();
    s.add_sheet("Mar", rtl).unwrap();
    for (sheet, number) in ["1", "2", "3"].into_iter().enumerate() {
        s.set_cell_input(sheet, 0, 0, number).unwrap();
    }
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, EditSession::from_workbook(s.workbook().clone()), None).unwrap();
    let size = LogicalSize::new(1440., 900.);
    w.window().set_size(size.to_physical(1.));
    w.window().dispatch_event(WindowEvent::Resized { size });
    w.show().unwrap();
    w.set_ui_rtl(rtl);
    w.invoke_focus_grid();
    w
}

fn sheets(w: &JadawelEditor) -> Vec<String> {
    w.get_sheets().iter().map(String::from).collect()
}

/// The open sheet and its first cell.
fn open(w: &JadawelEditor) -> (String, String) {
    (w.get_sheet_name().into(), w.get_draft().into())
}

fn is_open(w: &JadawelEditor, name: &str, first: &str) {
    assert_eq!(open(w), (name.into(), first.into()));
    let active = w.get_active_sheet() as usize;
    assert_eq!(sheets(w)[active], name);
}

/// The middle of a sheet in the list.
fn row(w: &JadawelEditor, name: &str) -> LogicalPosition {
    let mut found = ElementHandle::find_by_accessible_label(w, name)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button));
    let row = found.next().unwrap();
    let (at, size) = (row.absolute_position(), row.size());
    LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.)
}

fn drag(w: &JadawelEditor, from: LogicalPosition, to: LogicalPosition) {
    let button = PointerEventButton::Left;
    for event in [
        WindowEvent::PointerMoved { position: from },
        WindowEvent::PointerPressed {
            position: from,
            button,
        },
        WindowEvent::PointerMoved { position: to },
        WindowEvent::PointerReleased {
            position: to,
            button,
        },
    ] {
        w.window().dispatch_event(event);
    }
}

#[test]
fn commands_work_on_the_open_sheet() {
    for rtl in [false, true] {
        let w = editor(rtl);
        // Duplicate.
        w.invoke_run_command(90);
        assert_eq!(w.get_message(), "");
        assert_eq!(sheets(&w), ["Jan", "Jan (2)", "Feb", "Mar"]);
        is_open(&w, "Jan (2)", "1");
        assert!(w.invoke_action(A::Undo, 0));
        assert_eq!(sheets(&w), ["Jan", "Feb", "Mar"]);
        is_open(&w, "Jan", "1");
        assert!(!w.get_can_undo());

        // Down twice, and then there is nowhere to go.
        for order in [
            ["Feb", "Jan", "Mar"],
            ["Feb", "Mar", "Jan"],
            ["Feb", "Mar", "Jan"],
        ] {
            w.invoke_run_command(92);
            assert_eq!(
                (sheets(&w), &*w.get_message()),
                (order.map(String::from).to_vec(), "")
            );
            is_open(&w, "Jan", "1");
        }
        w.invoke_run_command(91);
        assert_eq!(sheets(&w), ["Feb", "Jan", "Mar"]);
        for _ in 0..3 {
            assert!(w.invoke_action(A::Undo, 0));
            is_open(&w, "Jan", "1");
        }
        assert!(!w.get_can_undo());
        assert_eq!(sheets(&w), ["Jan", "Feb", "Mar"]);
    }
}

#[test]
fn one_sheet_stays_visible_and_hidden_ones_come_back() {
    let w = editor(false);
    assert!(w.invoke_action(A::SelectSheet, 2));
    // After the last sheet comes the one before it.
    w.invoke_run_command(93);
    is_open(&w, "Feb", "2");
    assert!(w.invoke_action(A::SelectSheet, 0));
    w.invoke_run_command(93);
    is_open(&w, "Feb", "2");
    assert_eq!(sheets(&w), ["Feb"]);
    for (rtl, message) in [
        (
            false,
            "Keep at least one sheet visible. Show another sheet before hiding this one.",
        ),
        (
            true,
            "اترك ورقة واحدة ظاهرة على الأقل. أظهر ورقة أخرى قبل إخفاء هذه الورقة.",
        ),
    ] {
        w.set_ui_rtl(rtl);
        w.invoke_run_command(93);
        assert_eq!(w.get_message(), message);
    }
    assert!(w.invoke_action(A::ShowSheet, 1));
    is_open(&w, "Mar", "3");
    // The hidden sheet in front does not count: this one goes before Feb.
    w.invoke_run_command(91);
    assert_eq!(sheets(&w), ["Mar", "Feb"]);
    is_open(&w, "Mar", "3");
}

#[test]
fn a_sheet_is_dragged_to_another_place() {
    for rtl in [false, true] {
        let w = editor(rtl);
        let [jan, mar] = ["Jan", "Mar"].map(|name| row(&w, name));
        // A click opens it.
        drag(&w, mar, mar);
        is_open(&w, "Mar", "3");
        // Below the last one. The open sheet stays open.
        drag(&w, jan, LogicalPosition::new(mar.x, mar.y + 15.));
        assert_eq!(sheets(&w), ["Feb", "Mar", "Jan"]);
        is_open(&w, "Mar", "3");
        // Before the first one.
        drag(&w, mar, LogicalPosition::new(jan.x, jan.y - 15.));
        assert_eq!(sheets(&w), ["Jan", "Feb", "Mar"]);
        is_open(&w, "Mar", "3");
        // Back to where it was: nothing happens, and nothing else opens.
        drag(&w, jan, LogicalPosition::new(jan.x, jan.y + 12.));
        assert_eq!(sheets(&w), ["Jan", "Feb", "Mar"]);
        is_open(&w, "Mar", "3");
        assert!(w.invoke_action(A::Undo, 0) && w.invoke_action(A::Undo, 0));
        assert!(!w.get_can_undo());
    }
}

#[test]
fn a_sheet_gets_a_color() {
    let w = editor(false);
    let tools = w.global::<SheetTools>();
    let shown = || -> Vec<(u8, u8)> {
        let colors = w.global::<SheetTools>().get_colors();
        colors.iter().map(|c| (c.alpha(), c.red())).collect()
    };
    assert_eq!(shown(), [(0, 0); 3]);
    assert!(!tools.get_has_color());
    assert!(w.invoke_action(A::SelectSheet, 1));
    w.invoke_run_command(94);
    assert!(tools.invoke_run("color".into(), "#c81e1e".into()));
    assert_eq!(shown(), [(0, 0), (255, 200), (0, 0)]);
    assert!(tools.get_has_color());
    assert!(!tools.invoke_run("color".into(), "red".into()));
    assert_eq!(w.get_message(), "Type a color such as #1D4ED8.");
    // It goes along when the sheet moves.
    assert!(tools.invoke_run("up".into(), "".into()));
    assert_eq!(shown(), [(255, 200), (0, 0), (0, 0)]);
    assert!(tools.invoke_run("color".into(), "".into()));
    assert_eq!(shown(), [(0, 0); 3]);
    assert!(w.invoke_action(A::Undo, 0));
    assert_eq!(shown(), [(255, 200), (0, 0), (0, 0)]);
}
