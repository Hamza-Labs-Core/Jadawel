// SPDX-License-Identifier: MPL-2.0
//! Whole sheets in the sheets pane: duplicate, move, hide and color.
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jadawel_core::EditSession;
use jadawel_slint::{bind_editor, EditAction as A, JadawelEditor, SheetTools};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model};

/// `Jan`, `Feb` and `Mar`, with their number in A1.
fn editor(rtl: bool) -> JadawelEditor {
    editor_with(&["Jan", "Feb", "Mar"], rtl)
}

fn editor_with(names: &[&str], rtl: bool) -> JadawelEditor {
    thread_local!(static STARTED: () = i_slint_backend_testing::init_no_event_loop());
    STARTED.with(|()| ());
    let mut s = EditSession::new_blank(rtl);
    s.rename_sheet(0, names[0]).unwrap();
    for name in &names[1..] {
        s.add_sheet(name, rtl).unwrap();
    }
    for sheet in 0..names.len() {
        let number = (sheet + 1).to_string();
        s.set_cell_input(sheet, 0, 0, &number).unwrap();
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
fn typing_on_nonadjacent_sheets_is_one_edit_in_both_languages() {
    for rtl in [false, true] {
        let w = editor(rtl);
        w.invoke_run_command(123);
        assert!(w.invoke_action(A::SelectSheet, 2));
        w.invoke_run_command(123);
        let tools = w.global::<SheetTools>();
        assert_eq!(
            tools.get_marked().iter().collect::<Vec<_>>(),
            [true, false, true]
        );
        assert!(tools.get_group_status().contains('2'));
        w.set_draft("42".into());
        assert!(w.invoke_action(A::SelectSheet, 1));
        is_open(&w, "Feb", "2");
        assert!(w.invoke_action(A::SelectSheet, 0));
        is_open(&w, "Jan", "42");
        w.invoke_run_command(124);
        assert_eq!(tools.get_group_status(), "");
        assert!(w.invoke_action(A::Undo, 0));
        is_open(&w, "Mar", "3");
        assert!(w.invoke_action(A::SelectSheet, 0));
        is_open(&w, "Jan", "1");
        assert!(w.invoke_action(A::Redo, 0));
        is_open(&w, "Mar", "42");
    }
}

#[test]
fn transfer_between_windows_validates_the_clipboard_before_editing() {
    use jadawel_slint::{bind_editor_with_clipboard, ClipboardContent, ClipboardProvider};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Clipboard(Mutex<String>);
    impl ClipboardProvider for Clipboard {
        fn set_text(&self, text: &str) -> Result<(), String> {
            *self.0.lock().unwrap() = text.into();
            Ok(())
        }
        fn read(&self) -> Result<ClipboardContent, String> {
            Ok(ClipboardContent {
                text: Some(self.0.lock().unwrap().clone()),
                ..Default::default()
            })
        }
    }
    i_slint_backend_testing::init_no_event_loop();
    let clipboard = Arc::new(Clipboard::default());
    let window = |rtl| {
        let w = JadawelEditor::new().unwrap();
        let mut book = EditSession::new_blank(rtl);
        book.rename_sheet(0, "Jan").unwrap();
        if rtl {
            book.set_cell_input(0, 0, 0, "17").unwrap();
        }
        bind_editor_with_clipboard(&w, book, None, clipboard.clone()).unwrap();
        w.set_ui_rtl(rtl);
        w.show().unwrap();
        w
    };
    let source = window(true);
    let destination = window(false);
    clipboard.set_text("Jadawel-sheet-v1:invalid").unwrap();
    destination.invoke_run_command(126);
    assert_eq!(sheets(&destination), ["Jan"]);
    assert!(!destination.get_message().is_empty());
    source.invoke_run_command(125);
    destination.invoke_run_command(126);
    is_open(&destination, "Jan (2)", "17");
    assert!(destination.invoke_action(A::Undo, 0));
    assert_eq!(sheets(&destination), ["Jan"]);
    is_open(&source, "Jan", "17");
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

fn send(w: &JadawelEditor, event: WindowEvent) {
    w.window().dispatch_event(event);
}

#[test]
fn escape_ends_a_drag_and_the_sheet_stays() {
    let w = editor(false);
    let [jan, mar] = ["Jan", "Mar"].map(|name| row(&w, name));
    let button = PointerEventButton::Left;
    let position = LogicalPosition::new(mar.x, mar.y + 15.);
    send(&w, WindowEvent::PointerMoved { position: jan });
    send(
        &w,
        WindowEvent::PointerPressed {
            position: jan,
            button,
        },
    );
    send(&w, WindowEvent::PointerMoved { position });
    assert!(w.global::<SheetTools>().get_dragging());
    let text = Key::Escape;
    send(&w, WindowEvent::KeyPressed { text: text.into() });
    send(&w, WindowEvent::KeyReleased { text: text.into() });
    assert!(!w.global::<SheetTools>().get_dragging());
    send(&w, WindowEvent::PointerReleased { position, button });
    assert_eq!(sheets(&w), ["Jan", "Feb", "Mar"]);
    is_open(&w, "Jan", "1");
    assert!(!w.get_can_undo());
}

#[test]
fn the_list_goes_on_while_a_sheet_is_held_at_its_edge() {
    let names: Vec<String> = (1..=40).map(|n| format!("Sheet {n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let w = editor_with(&names, false);
    let from = row(&w, "Sheet 1");
    let position = LogicalPosition::new(from.x, 860.);
    let button = PointerEventButton::Left;
    send(&w, WindowEvent::PointerMoved { position: from });
    send(
        &w,
        WindowEvent::PointerPressed {
            position: from,
            button,
        },
    );
    send(&w, WindowEvent::PointerMoved { position });
    for _ in 0..400 {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(40));
    }
    send(&w, WindowEvent::PointerReleased { position, button });
    let order = sheets(&w);
    assert_eq!((&*order[0], &*order[39]), ("Sheet 2", "Sheet 1"));
}

#[test]
fn a_screen_reader_hears_the_color_of_a_sheet() {
    let w = editor(false);
    assert!(w.invoke_action(A::SelectSheet, 1));
    let tools = w.global::<SheetTools>();
    assert!(tools.invoke_run("color".into(), "#c81e1e".into()));
    row(&w, "Jan");
    row(&w, "Feb, red");
    w.set_ui_rtl(true);
    row(&w, "Feb، أحمر");
}

#[test]
fn a_name_in_two_languages_stays_whole_in_the_status_bar() {
    let name = "المكتبة • Library";
    let w = editor_with(&[name], false);
    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        let whole = format!("\u{2068}{name}\u{2069}");
        let found = ElementHandle::find_by_accessible_label(&w, &whole).count();
        assert!(found > 0, "{rtl}");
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
