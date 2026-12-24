// SPDX-License-Identifier: MPL-2.0
//! Copy formatting: once, for several cells, by mouse and by keyboard.
use i_slint_backend_testing::{AccessibleLiveness, ElementHandle};
use jadawel_core::{EditSession, StylePatch};
use jadawel_slint::{bind_editor, EditAction as A, JadawelEditor};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, SharedString};
use std::time::Duration;

/// A1 is bold, and a second sheet goes the other way.
fn book(rtl: bool) -> EditSession {
    let mut s = EditSession::new_blank(rtl);
    s.set_cell_input(0, 0, 0, "1").unwrap();
    s.set_cell_input(0, 3, 1, "x").unwrap();
    let bold = StylePatch {
        bold: Some(true),
        ..StylePatch::default()
    };
    s.set_range_style(0, 0, 0, 0, 0, &bold).unwrap();
    s.add_sheet("Other", !rtl).unwrap();
    s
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

fn copy_format(w: &JadawelEditor, letter: &str) {
    let keys = [Key::Control.into(), Key::Shift.into(), letter.into()];
    press(w, &keys);
}

fn go(w: &JadawelEditor, row: i32, col: i32) {
    press(w, &[Key::Control.into(), Key::Home.into()]);
    assert_eq!(w.get_address(), "A1");
    if (row, col) != (0, 0) {
        // One after the other, because a merged cell is left at its edge.
        assert!(w.invoke_navigate(row, 0, false));
        assert!(w.invoke_navigate(0, col, false));
    }
}

fn middle(w: &JadawelEditor, row: i32, col: i32) -> LogicalPosition {
    go(w, row, col);
    LogicalPosition::new(
        w.get_grid_x() + w.get_cell_x() + w.get_cell_width() / 2.,
        w.get_grid_y() + w.get_cell_y() + w.get_cell_height() / 2.,
    )
}

fn drag(w: &JadawelEditor, from: LogicalPosition, to: LogicalPosition) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(2));
    let button = PointerEventButton::Left;
    let window = w.window();
    window.dispatch_event(WindowEvent::PointerMoved { position: from });
    window.dispatch_event(WindowEvent::PointerPressed {
        position: from,
        button,
    });
    window.dispatch_event(WindowEvent::PointerMoved { position: to });
    window.dispatch_event(WindowEvent::PointerReleased {
        position: to,
        button,
    });
}

fn is_bold(w: &JadawelEditor, row: i32, col: i32) -> bool {
    go(w, row, col);
    w.get_bold()
}

#[test]
fn the_next_cells_get_the_format_once() {
    for (rtl, letter) in [(false, "c"), (true, "ؤ")] {
        let w = window(book(rtl), rtl);
        let (b4, c5, d6) = (middle(&w, 3, 1), middle(&w, 4, 2), middle(&w, 5, 3));
        go(&w, 0, 0);
        copy_format(&w, letter);
        assert_eq!(
            (w.get_brush_cells(), w.get_brush_kept()),
            ("A1".into(), false)
        );
        // Dragging selects first, and they get it at the end.
        drag(&w, b4, c5);
        assert_eq!(w.get_brush_cells(), "");
        assert_eq!(w.get_message(), "");
        drag(&w, d6, d6);
        assert!(is_bold(&w, 3, 1) && is_bold(&w, 4, 2));
        assert!(!is_bold(&w, 5, 3));
        go(&w, 3, 1);
        assert_eq!(w.get_draft(), "x");
        assert!(w.invoke_action(A::Undo, 0));
        assert!(!is_bold(&w, 3, 1) && !is_bold(&w, 4, 2));
        assert!(is_bold(&w, 0, 0));
    }
}

#[test]
fn twice_keeps_it_until_esc() {
    let w = window(book(false), false);
    let (b4, d6) = (middle(&w, 3, 1), middle(&w, 5, 3));
    go(&w, 0, 0);
    copy_format(&w, "c");
    copy_format(&w, "c");
    assert_eq!(
        (w.get_brush_cells(), w.get_brush_kept()),
        ("A1".into(), true)
    );
    drag(&w, b4, b4);
    drag(&w, d6, d6);
    assert_eq!(
        (w.get_brush_cells(), w.get_brush_kept()),
        ("A1".into(), true)
    );
    press(&w, &[Key::Escape.into()]);
    assert_eq!(
        (w.get_brush_cells(), w.get_brush_kept()),
        ("".into(), false)
    );
    assert!(is_bold(&w, 3, 1) && is_bold(&w, 5, 3));

    // Three times is off again, and so is it after another change.
    go(&w, 0, 0);
    for _ in 0..3 {
        copy_format(&w, "c");
    }
    assert_eq!(w.get_brush_cells(), "");
    copy_format(&w, "c");
    assert_eq!(w.get_brush_cells(), "A1");
    assert!(w.invoke_action(A::Undo, 0));
    assert_eq!(w.get_brush_cells(), "");
}

#[test]
fn the_keyboard_picks_the_cells_and_enter_gives_them_the_format() {
    let w = window(book(false), false);
    go(&w, 0, 0);
    copy_format(&w, "c");
    // On the other sheet, which goes the other way.
    press(&w, &[Key::Control.into(), Key::PageDown.into()]);
    let rtl = w.get_sheet_rtl();
    press(&w, &[Key::DownArrow.into()]);
    press(&w, &[Key::Shift.into(), Key::DownArrow.into()]);
    // Moving does not use it. The note says which sheet it is from.
    let cells = w.get_brush_cells();
    assert!(cells.ends_with("!A1"), "{cells}");
    press(&w, &[Key::Return.into()]);
    assert_eq!(w.get_brush_cells(), "");
    assert_eq!(w.get_sheet_rtl(), rtl);
    assert!(is_bold(&w, 1, 0) && is_bold(&w, 2, 0));
    assert!(!is_bold(&w, 0, 0) && !is_bold(&w, 3, 0));
    // Without it, Enter goes down as before.
    press(&w, &[Key::Return.into()]);
    assert_eq!(w.get_address(), "A5");
}

fn write(w: &JadawelEditor, text: &str) {
    for c in text.chars() {
        press(w, &[c.into()]);
    }
}

fn button(w: &JadawelEditor, position: LogicalPosition, is_down: bool) {
    let button = PointerEventButton::Left;
    let window = w.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(match is_down {
        true => WindowEvent::PointerPressed { position, button },
        false => WindowEvent::PointerReleased { position, button },
    });
}

#[test]
fn the_mouse_does_not_use_it_in_an_open_formula() {
    let mut s = book(false);
    s.set_cell_input(0, 5, 3, "7").unwrap();
    let w = window(s, false);
    go(&w, 0, 0);
    copy_format(&w, "c");
    assert!(w.invoke_navigate(5, 0, false) && w.invoke_navigate(0, 3, false));
    // Closing its bracket would make it a finished formula.
    write(&w, "=TODAY(");
    assert_eq!(w.get_brush_cells(), "A1");
    let corner = LogicalPosition::new(w.get_grid_x() + 3., w.get_grid_y() + 3.);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(2));
    button(&w, corner, true);
    button(&w, corner, false);
    assert_eq!(
        (w.get_draft(), w.get_inline_edit()),
        ("=TODAY(".into(), true)
    );
    press(&w, &[Key::Escape.into()]);
    assert_eq!((w.get_address(), w.get_draft()), ("D6".into(), "7".into()));
    assert!(!w.get_bold());
}

#[test]
fn a_double_click_opens_the_cell_while_it_is_on() {
    let w = window(book(false), false);
    let b4 = middle(&w, 3, 1);
    go(&w, 0, 0);
    copy_format(&w, "c");
    copy_format(&w, "c");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(2));
    for _ in 0..2 {
        button(&w, b4, true);
        button(&w, b4, false);
    }
    assert!(w.get_inline_edit());
    press(&w, &[Key::Escape.into()]);
    assert!(!w.get_inline_edit());
    press(&w, &[Key::DownArrow.into()]);
    assert_eq!(w.get_address(), "B5");
}

#[test]
fn whole_columns_are_chosen_by_their_headers() {
    let w = window(book(false), false);
    let (a1, d6) = (middle(&w, 0, 0), middle(&w, 5, 3));
    let header = |cell: LogicalPosition| LogicalPosition::new(cell.x, w.get_grid_y() + 5.);
    go(&w, 0, 0);
    drag(&w, header(a1), header(a1));
    copy_format(&w, "c");
    assert_eq!(w.get_brush_cells(), "A:A");
    drag(&w, header(d6), header(d6));
    assert_eq!(
        (w.get_brush_cells(), w.get_message()),
        ("".into(), "".into())
    );
    assert!(is_bold(&w, 0, 3));
    assert!(!is_bold(&w, 5, 3));
}

#[test]
fn what_cannot_be_done_is_said_and_other_cells_may_do() {
    for (rtl, message, notice) in [
        (
            false,
            "The copied formatting does not fit here.",
            "Some cells were not merged, because that would hide what is in them.",
        ),
        (
            true,
            "لا يوجد مكان كافٍ هنا للتنسيق المنسوخ.",
            "لم تُدمج بعض الخلايا، لأن الدمج يخفي ما فيها.",
        ),
    ] {
        let mut s = book(rtl);
        s.merge_cells(0, 0, 0, 0, 1).unwrap();
        s.set_cell_input(0, 3, 2, "y").unwrap();
        let w = window(s, rtl);
        go(&w, 0, 0);
        copy_format(&w, "c");
        assert_eq!(w.get_brush_cells(), "A1:B1");
        assert!(w.invoke_navigate(5, 0, false));
        assert!(w.invoke_navigate(0, 16_383, false));
        assert_eq!(w.get_address(), "XFD6");
        press(&w, &[Key::Return.into()]);
        assert_eq!(w.get_message(), message);
        assert_eq!(w.get_brush_cells(), "A1:B1");
        go(&w, 3, 1);
        press(&w, &[Key::Return.into()]);
        assert_eq!(w.get_message(), notice);
        assert_eq!(w.get_brush_cells(), "");
        assert_eq!(w.get_draft(), "x");
        go(&w, 3, 2);
        assert_eq!(w.get_draft(), "y");
    }
}

#[test]
fn a_merged_cell_is_copied_and_gets_the_format_as_a_whole() {
    let mut s = book(false);
    s.merge_cells(0, 0, 0, 0, 1).unwrap();
    let w = window(s, false);
    // To cells that are free: they are merged too.
    go(&w, 0, 0);
    copy_format(&w, "c");
    go(&w, 8, 2);
    press(&w, &[Key::Return.into()]);
    assert_eq!(w.get_message(), "");
    assert!(is_bold(&w, 8, 2));
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(w.get_address(), "E9");
    // One plain cell to a merged one, which stays merged.
    go(&w, 0, 0);
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(w.get_address(), "C1");
    copy_format(&w, "c");
    assert_eq!(w.get_brush_cells(), "C1");
    go(&w, 8, 2);
    press(&w, &[Key::Return.into()]);
    assert!(!is_bold(&w, 8, 2));
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(w.get_address(), "E9");
}

#[test]
fn a_screen_reader_hears_what_to_do_next() {
    for (rtl, once, kept, done) in [
        (
            false,
            "Formatting of \u{2066}A1\u{2069} copied. Select the cells that get it, or press Esc to cancel.",
            "Formatting of \u{2066}A1\u{2069} copied for everything you select, until you press Esc.",
            "Formatting applied to A2.",
        ),
        (
            true,
            "نُسخ تنسيق \u{2066}A1\u{2069}. حدد الخلايا التي تأخذه، أو اضغط Esc للإلغاء.",
            "تنسيق \u{2066}A1\u{2069} منسوخ لكل ما تحدده، حتى تضغط Esc.",
            "أخذت الخلايا \u{2066}A2\u{2069} التنسيق.",
        ),
    ] {
        let w = window(book(rtl), rtl);
        let said = |text: &str| {
            ElementHandle::find_by_accessible_label(&w, text)
                .any(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite))
        };
        go(&w, 0, 0);
        copy_format(&w, "c");
        assert!(said(once));
        copy_format(&w, "c");
        assert!(said(kept) && !said(once));
        // It says when the cells have it, and it is still on.
        assert!(w.invoke_navigate(1, 0, false));
        press(&w, &[Key::Return.into()]);
        assert!(said(done) && said(kept));
        press(&w, &[Key::Escape.into()]);
        assert!(!said(kept) && !said(once) && !said(done));
    }
}
