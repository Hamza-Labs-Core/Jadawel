// SPDX-License-Identifier: MPL-2.0
//! Several areas that are selected together: by mouse, by keyboard and in the name box.
use i_slint_backend_testing::{AccessibleLiveness, ElementHandle};
use jadawel_core::EditSession;
use jadawel_slint::{
    bind_editor_with_clipboard, CellFormat, CellSize, ClipboardProvider, EditAction as A,
    JadawelEditor, MemoryClipboard, Places,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, SharedString};
use std::sync::Arc;
use std::time::Duration;

const ONE_AREA: &str = "This does not work with several selected areas. Select one area.";

/// 1 to 5 in the rows of column A, tens in B and hundreds in C.
fn book(rtl: bool, names: &[&str]) -> EditSession {
    let mut s = EditSession::new_blank(rtl);
    for row in 0..5 {
        for (col, times) in [1, 10, 100].into_iter().enumerate() {
            let value = ((row + 1) * times).to_string();
            s.set_cell_input(0, row, col as u32, &value).unwrap();
        }
    }
    // The same on more sheets.
    let mut wb = s.workbook().clone();
    for name in names {
        let mut sheet = wb.sheets[0].clone();
        sheet.name = (*name).into();
        wb.sheets.push(sheet);
    }
    EditSession::from_workbook(wb)
}

fn editor(rtl: bool) -> (JadawelEditor, Arc<MemoryClipboard>) {
    window(book(rtl, &[]), rtl)
}

fn window(session: EditSession, rtl: bool) -> (JadawelEditor, Arc<MemoryClipboard>) {
    // Once for each test, however many windows it opens.
    thread_local!(static STARTED: () = i_slint_backend_testing::init_no_event_loop());
    STARTED.with(|()| ());
    let clipboard = Arc::new(MemoryClipboard::new());
    let w = JadawelEditor::new().unwrap();
    bind_editor_with_clipboard(&w, session, None, clipboard.clone()).unwrap();
    let size = LogicalSize::new(1440., 900.);
    w.window().set_size(size.to_physical(1.));
    w.window().dispatch_event(WindowEvent::Resized { size });
    w.show().unwrap();
    w.set_ui_rtl(rtl);
    w.invoke_focus_grid();
    (w, clipboard)
}

fn press(w: &JadawelEditor, keys: &[SharedString]) {
    for text in keys.iter().cloned() {
        w.window().dispatch_event(WindowEvent::KeyPressed { text });
    }
    for text in keys.iter().rev().cloned() {
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
}

fn go(w: &JadawelEditor, to: &str) {
    press(w, &[Key::F5.into()]);
    for c in to.chars() {
        press(w, &[c.into()]);
    }
    press(w, &[Key::Return.into()]);
    assert_eq!(w.get_message(), "", "{to}");
}

fn middle(w: &JadawelEditor, cell: &str) -> LogicalPosition {
    go(w, cell);
    LogicalPosition::new(
        w.get_grid_x() + w.get_cell_x() + w.get_cell_width() / 2.,
        w.get_grid_y() + w.get_cell_y() + w.get_cell_height() / 2.,
    )
}

/// Drag with these keys held, or click if both places are the same.
fn drag(w: &JadawelEditor, held: Option<Key>, from: LogicalPosition, to: LogicalPosition) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(2));
    let button = PointerEventButton::Left;
    let window = w.window();
    if let Some(key) = held {
        window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    }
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
    if let Some(key) = held {
        window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
}

fn draft(w: &JadawelEditor, cell: &str) -> String {
    go(w, cell);
    w.get_draft().into()
}

fn is_bold(w: &JadawelEditor, cell: &str) -> bool {
    go(w, cell);
    w.get_bold()
}

#[test]
fn ctrl_adds_cells_with_the_mouse() {
    for rtl in [false, true] {
        let (w, _) = editor(rtl);
        let [a1, a2, b3, c4] = ["A1", "A2", "B3", "C4"].map(|cell| middle(&w, cell));
        let ctrl = Some(Key::Control);
        drag(&w, None, a1, a2);
        assert_eq!((w.get_area_count(), w.get_selection_sum()), (0, "3".into()));
        drag(&w, ctrl, b3, c4);
        assert_eq!(w.get_area_count(), 2);
        assert_eq!(w.get_selection_sum(), "773");
        // This one is selected twice now, and counts once.
        drag(&w, ctrl, a2, a2);
        assert_eq!(w.get_area_count(), 3);
        assert_eq!(w.get_selection_sum(), "773");
        assert_eq!((w.get_address(), w.get_draft()), ("A2".into(), "2".into()));
        // Shift makes the last one larger, and the others stay.
        drag(&w, Some(Key::Shift), a1, a1);
        assert_eq!(
            (w.get_area_count(), w.get_selection_sum()),
            (3, "773".into())
        );
        drag(&w, None, a1, a1);
        assert_eq!(w.get_area_count(), 0);
    }
}

#[test]
fn ctrl_adds_columns_with_their_headers() {
    let (w, _) = editor(false);
    let [a, c] = ["A1", "C1"].map(|cell| {
        let at = middle(&w, cell);
        LogicalPosition::new(at.x, w.get_grid_y() + 8.)
    });
    drag(&w, None, a, a);
    drag(&w, Some(Key::Control), c, c);
    assert_eq!(w.get_area_count(), 2);
    assert_eq!(w.get_selection_sum(), "1,515");
    assert!(w
        .global::<CellSize>()
        .invoke_apply("width".into(), "30".into()));
    let widths = ["A1", "B1", "C1"].map(|cell| {
        go(&w, cell);
        w.get_cell_width()
    });
    assert_eq!(widths[0], widths[2]);
    assert!(widths[1] < widths[0]);
    assert!(w.invoke_action(A::Undo, 0));
    assert!(!w.get_can_undo(), "one step");
}

#[test]
fn shift_f8_adds_cells_with_the_keyboard() {
    let (w, _) = editor(false);
    let f8 = || press(&w, &[Key::Shift.into(), Key::F8.into()]);
    let arrow = |key: Key| press(&w, &[key.into()]);
    go(&w, "A1:A2");
    f8();
    assert!(w.get_adding_areas());
    assert_eq!(w.get_area_count(), 0);
    // On the way there, nothing else is added.
    for _ in 0..2 {
        arrow(Key::RightArrow);
    }
    assert_eq!((w.get_address(), w.get_area_count()), ("C1".into(), 2));
    press(&w, &[Key::Shift.into(), Key::DownArrow.into()]);
    assert_eq!(w.get_selection_sum(), "303");
    // This one stays, and the next cell is kept with Shift+F8.
    for _ in 0..2 {
        arrow(Key::DownArrow);
    }
    assert_eq!((w.get_address(), w.get_area_count()), ("C4".into(), 3));
    let note = "Areas selected: 3   ·   Adding to the selection: go to the next cells. Shift+F8 keeps them, and Esc finishes.";
    let mut said = ElementHandle::find_by_accessible_label(&w, note);
    assert!(said.next().is_some(), "the number stays in the note");
    f8();
    arrow(Key::LeftArrow);
    assert_eq!((w.get_address(), w.get_area_count()), ("B4".into(), 4));
    assert_eq!(w.get_selection_sum(), "743");
    arrow(Key::Escape);
    assert!(!w.get_adding_areas());
    assert_eq!(w.get_area_count(), 4, "they are still selected");
    arrow(Key::DownArrow);
    assert_eq!((w.get_address(), w.get_area_count()), ("B5".into(), 0));
    // Typing ends it as well.
    f8();
    press(&w, &["7".into()]);
    press(&w, &[Key::Return.into()]);
    assert!(!w.get_adding_areas());
    assert_eq!(draft(&w, "B5"), "7");
}

#[test]
fn several_areas_are_typed_in_the_name_box() {
    for (rtl, typed) in [
        (false, "A1:A2,C3"),
        (false, "a1:a2; c3"),
        (true, "A١:A٢،C٣"),
    ] {
        let (w, _) = editor(rtl);
        go(&w, typed);
        assert_eq!((w.get_address(), w.get_area_count()), ("A1".into(), 2));
        assert_eq!(w.get_selection_sum(), "303");
        let note = if rtl {
            "النطاقات المحددة: 2"
        } else {
            "Areas selected: 2"
        };
        let said = ElementHandle::find_by_accessible_label(&w, note)
            .any(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite));
        assert!(said, "a screen reader says it");
    }
}

#[test]
fn formats_and_clearing_are_one_step_for_all_areas() {
    let (w, _) = editor(false);
    let is = |bold: bool| {
        for cell in ["A1", "A2", "C3"] {
            assert_eq!(is_bold(&w, cell), bold, "{cell}");
        }
        assert!(!is_bold(&w, "B2") && !is_bold(&w, "C1"));
    };
    go(&w, "A1:A2,C3");
    assert!(w.invoke_action(A::Bold, 0));
    assert_eq!(w.get_area_count(), 2, "they stay selected");
    is(true);
    assert!(w.invoke_action(A::Undo, 0));
    is(false);
    assert!(!w.get_can_undo());

    go(&w, "A1:A2,C3");
    press(&w, &[Key::Delete.into()]);
    for (cell, left) in [("A1", ""), ("A2", ""), ("C3", ""), ("B2", "20")] {
        assert_eq!(draft(&w, cell), left, "{cell}");
    }
    assert!(w.invoke_action(A::Undo, 0));
    for (cell, left) in [("A1", "1"), ("A2", "2"), ("C3", "300")] {
        assert_eq!(draft(&w, cell), left, "{cell}");
    }
    assert!(!w.get_can_undo());

    for (kind, value) in [("fill", "#ff0000"), ("wrap", ""), ("underline", "")] {
        go(&w, "A1:A2,C3");
        let format = w.global::<CellFormat>();
        assert!(format.invoke_apply(kind.into(), value.into()), "{kind}");
        assert!(w.invoke_action(A::Undo, 0));
        assert!(!w.get_can_undo(), "{kind}");
    }
}

#[test]
fn areas_in_the_same_rows_or_columns_are_copied_together() {
    let (w, clipboard) = editor(false);
    let copied = |cells: &str| {
        go(&w, cells);
        press(&w, &[Key::Control.into(), "c".into()]);
        assert_eq!(w.get_message(), "", "{cells}");
        clipboard.read().unwrap().text.unwrap()
    };
    // In the order of the sheet, however they were selected.
    assert_eq!(copied("C1:C2,A1:A2"), "1\t100\n2\t200");
    assert_eq!(copied("A1:B1,A4:B5"), "1\t10\n4\t40\n5\t50");
    go(&w, "E1");
    press(&w, &[Key::Control.into(), "v".into()]);
    for (cell, value) in [("E1", "1"), ("F1", "10"), ("E2", "4"), ("F3", "50")] {
        assert_eq!(draft(&w, cell), value, "{cell}");
    }
    let before = clipboard.read().unwrap();
    for (rtl, message) in [
        (
            false,
            "These areas cannot be copied together. Select areas in the same rows or the same columns.",
        ),
        (
            true,
            "لا يمكن نسخ هذه النطاقات معًا. حدد نطاقات في الصفوف نفسها أو في الأعمدة نفسها.",
        ),
    ] {
        w.set_ui_rtl(rtl);
        go(&w, "A1:A2,C3");
        press(&w, &[Key::Control.into(), "c".into()]);
        assert_eq!(w.get_message(), message);
        assert!(clipboard.read().unwrap() == before, "the last copy stays");
    }
}

#[test]
fn what_needs_one_area_says_so() {
    let (w, _) = editor(false);
    for action in [
        A::Cut,
        A::Paste,
        A::FillDown,
        A::FillRight,
        A::InsertRow,
        A::DeleteRow,
        A::InsertCol,
        A::DeleteCol,
        A::PrepareFilter,
        A::SortRows,
        A::InsertChart,
    ] {
        go(&w, "A1:A2,C3");
        assert!(!w.invoke_action(action, 0), "{action:?}");
        assert_eq!(w.get_message(), ONE_AREA, "{action:?}");
        assert_eq!(w.get_area_count(), 2, "{action:?}");
    }
    assert!(!w.get_can_undo());
    w.set_ui_rtl(true);
    assert!(!w.invoke_action(A::InsertRow, 0));
    assert_eq!(
        w.get_message(),
        "لا يعمل هذا مع عدة نطاقات محددة. حدد نطاقًا واحدًا."
    );
}

#[test]
fn go_to_special_selects_one_kind_of_cells() {
    let (w, _) = editor(false);
    // The command field finds them by the name that Excel uses.
    let special = |command: &str| {
        press(&w, &[Key::Control.into(), "k".into()]);
        for c in command.chars() {
            press(&w, &[c.into()]);
        }
        press(&w, &[Key::Return.into()]);
        assert_eq!(w.get_message(), "", "{command}");
    };
    go(&w, "B2:B3");
    press(&w, &[Key::Delete.into()]);
    go(&w, "C5");
    for c in "=A1/0".chars() {
        press(&w, &[c.into()]);
    }
    press(&w, &[Key::Return.into()]);

    special("special: blank");
    assert_eq!((w.get_address(), w.get_area_count()), ("B2".into(), 0));
    // They get the format, and nothing else does.
    assert!(w.invoke_action(A::Bold, 0));
    assert!(is_bold(&w, "B2") && is_bold(&w, "B3"));
    assert!(!is_bold(&w, "B1") && !is_bold(&w, "A2"));
    for command in ["special: formulas", "special: errors"] {
        go(&w, "A1");
        special(command);
        assert_eq!((w.get_address(), w.get_area_count()), ("C5".into(), 0));
    }
    go(&w, "A1");
    special("special: constants");
    assert_eq!(w.get_selection_sum(), "1,115");
    go(&w, "A1");
    special("special: last");
    assert_eq!(w.get_address(), "C5");

    // Only among the selected cells.
    go(&w, "A1:A5");
    for (rtl, message) in [
        (false, "There are no such cells here."),
        (true, "لا توجد هنا خلايا من هذا النوع."),
    ] {
        w.set_ui_rtl(rtl);
        assert!(!w.global::<Places>().invoke_special("errors".into()));
        assert_eq!(w.get_message(), message);
        assert_eq!(w.get_selection_sum(), "15", "the selection stays");
    }
}

#[test]
fn visible_cells_are_copied_without_the_hidden_ones() {
    for (rtl, letter) in [(false, ";"), (true, "ك")] {
        let (w, clipboard) = editor(rtl);
        let sizes = w.global::<CellSize>();
        go(&w, "A2");
        assert!(sizes.invoke_apply("hide-rows".into(), "".into()));
        go(&w, "B1");
        assert!(sizes.invoke_apply("hide-cols".into(), "".into()));
        go(&w, "A1:C3");
        press(&w, &[Key::Alt.into(), letter.into()]);
        assert_eq!((w.get_address(), w.get_area_count()), ("A1".into(), 4));
        press(&w, &[Key::Control.into(), "c".into()]);
        assert_eq!(w.get_message(), "");
        let text = clipboard.read().unwrap().text.unwrap();
        assert_eq!(text, "1\t100\n3\t300");
        press(&w, &[Key::Delete.into()]);
        assert!(sizes.invoke_apply("select-all".into(), "".into()));
        // Those that nobody saw are still there.
        assert_eq!(w.get_selection_sum(), "1,261");
    }
}

#[test]
fn a_merged_cell_does_not_bring_hidden_cells_back() {
    for down in [false, true] {
        let at = |line: u32, along: u32| if down { (line, along) } else { (along, line) };
        let mut s = EditSession::new_blank(false);
        for line in 0..5 {
            for along in 1..10 {
                let (row, col) = at(line, along);
                s.set_cell_input(0, row, col, "100").unwrap();
            }
        }
        s.set_cell_input(0, 0, 0, "Title").unwrap();
        let (row, col) = at(4, 0);
        s.merge_cells(0, 0, 0, row, col).unwrap();
        if down {
            s.hide_rows(0, 2..=2).unwrap();
        } else {
            s.hide_cols(0, 2..=2).unwrap();
        }
        let (w, clipboard) = window(s, false);
        go(&w, if down { "A1:J5" } else { "A1:E10" });
        press(&w, &[Key::Alt.into(), ";".into()]);
        assert_eq!(w.get_area_count(), 2);
        assert_eq!(w.get_selection_sum(), "3,600");
        press(&w, &[Key::Control.into(), "c".into()]);
        assert_eq!(w.get_message(), "");
        let text = clipboard.read().unwrap().text.unwrap();
        let columns: Vec<_> = text.split('\n').map(|l| l.split('\t').count()).collect();
        assert_eq!(columns, if down { vec![10; 4] } else { vec![4; 10] });
        press(&w, &[Key::Delete.into()]);
        assert!(w
            .global::<CellSize>()
            .invoke_apply("select-all".into(), "".into()));
        assert_eq!(
            w.get_selection_sum(),
            "900",
            "the hidden cells are still there"
        );
        // Selected in the usual way, merged cells are whole again.
        go(&w, "A1:B2");
        assert_eq!(w.get_area_count(), 0);
        assert_eq!(w.get_selection_sum(), "100");
    }
}

/// Delete must not empty cells that nobody selected any more.
#[test]
fn areas_do_not_come_back() {
    // The next sheet takes the place of the deleted one, with the same active cell.
    let (w, _) = window(book(false, &["Second"]), false);
    go(&w, "A1,C3");
    assert_eq!(w.get_area_count(), 2);
    assert!(w.invoke_action(A::DeleteSheet, 0));
    assert_eq!(w.get_area_count(), 0);
    press(&w, &[Key::Delete.into()]);
    assert_eq!(draft(&w, "A1"), "");
    assert_eq!(draft(&w, "C3"), "300");
    // Back to the first sheet, where only the active cell is selected.
    assert!(w.invoke_action(A::Undo, 0) && w.invoke_action(A::Undo, 0));
    assert_eq!(w.get_area_count(), 0);

    // To another cell and back again, with the search or another sheet.
    let (w, _) = window(book(false, &["Second"]), false);
    go(&w, "A1,C3");
    w.invoke_find_changed("500".into());
    assert_eq!(w.get_address(), "C5");
    w.invoke_find_changed("".into());
    go(&w, "A1");
    assert_eq!(w.get_area_count(), 0);
    go(&w, "A1,C3");
    assert!(w.invoke_action(A::SelectSheet, 1));
    assert_eq!(w.get_area_count(), 0);
    assert!(w.invoke_action(A::SelectSheet, 0));
    assert_eq!(w.get_area_count(), 0);

    // The same area twice is one.
    go(&w, "A1,A1");
    assert_eq!(w.get_area_count(), 0);
}
