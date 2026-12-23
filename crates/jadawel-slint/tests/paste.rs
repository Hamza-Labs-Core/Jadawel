// SPDX-License-Identifier: MPL-2.0
//! Copy, paste and fill in the editor window: keys, buttons, messages and history.
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jadawel_core::model::MergedRange;
use jadawel_core::EditSession;
use jadawel_slint::{
    bind_editor_with_clipboard, ClipboardContent, ClipboardProvider, EditAction as A,
    JadawelEditor, MemoryClipboard,
};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};
use std::sync::Arc;

fn editor(session: EditSession) -> (JadawelEditor, Arc<MemoryClipboard>) {
    let clipboard = Arc::new(MemoryClipboard::new());
    (window(session, clipboard.clone()), clipboard)
}

fn window(session: EditSession, clipboard: Arc<dyn ClipboardProvider>) -> JadawelEditor {
    // Once per test, which may open two windows.
    thread_local!(static STARTED: () = i_slint_backend_testing::init_no_event_loop());
    STARTED.with(|()| ());
    let w = JadawelEditor::new().unwrap();
    bind_editor_with_clipboard(&w, session, None, clipboard).unwrap();
    w.window().set_size(LogicalSize::new(1360., 840.));
    w.show().unwrap();
    w.set_ui_rtl(false);
    w.invoke_focus_grid();
    w
}

fn press(w: &JadawelEditor, key: impl Into<SharedString>) {
    let text = key.into();
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
}

fn holding(w: &JadawelEditor, keys: &[Key], press_them: impl Fn(&JadawelEditor)) {
    for key in keys {
        let text: SharedString = (*key).into();
        w.window().dispatch_event(WindowEvent::KeyPressed { text });
    }
    press_them(w);
    for key in keys {
        let text: SharedString = (*key).into();
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
}

fn ctrl(w: &JadawelEditor, key: &str) {
    holding(w, &[Key::Control], |w| press(w, key));
}

/// Go from A1 to a cell, then select up to another one.
fn select(w: &JadawelEditor, from: (i32, i32), to: (i32, i32)) {
    holding(w, &[Key::Control], |w| press(w, Key::Home));
    assert_eq!(w.get_address(), "A1");
    if from != (0, 0) {
        assert!(w.invoke_navigate(from.0, from.1, false));
    }
    if from != to {
        assert!(w.invoke_navigate(to.0 - from.0, to.1 - from.1, true));
    }
}

/// What the formula bar shows for a cell.
fn cell(w: &JadawelEditor, row: i32, col: i32) -> String {
    select(w, (row, col), (row, col));
    w.get_draft().to_string()
}

fn session(cells: &[(u32, u32, &str)]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for &(r, c, raw) in cells {
        s.set_cell_input(0, r, c, raw).unwrap();
    }
    s.mark_saved();
    s
}

#[test]
fn copy_and_paste_with_the_keyboard_is_one_undo_step() {
    let (w, _) = editor(session(&[(0, 0, "4"), (0, 1, "=A1*2"), (1, 0, "5")]));
    select(&w, (0, 0), (1, 1));
    ctrl(&w, "c");
    select(&w, (2, 2), (2, 2));
    ctrl(&w, "v");
    assert_eq!(w.get_message(), "");
    assert_eq!(w.get_address(), "C3", "the first pasted cell has the focus");
    // What was pasted is selected, so it can be cleared or styled at once.
    assert_eq!(cell(&w, 2, 3), "=C3*2");
    assert_eq!(cell(&w, 3, 2), "5");
    ctrl(&w, "z");
    assert_eq!(cell(&w, 2, 2), "");
    assert_eq!(cell(&w, 2, 3), "");
    assert_eq!(cell(&w, 3, 2), "");
    ctrl(&w, "y");
    assert_eq!(cell(&w, 2, 3), "=C3*2");
}

#[test]
fn the_pasted_cells_are_selected() {
    let (w, _) = editor(session(&[(0, 0, "1"), (1, 0, "2")]));
    select(&w, (0, 0), (1, 0));
    ctrl(&w, "c");
    select(&w, (4, 1), (4, 1));
    ctrl(&w, "v");
    press(&w, Key::Delete);
    assert_eq!(cell(&w, 4, 1), "");
    assert_eq!(cell(&w, 5, 1), "");
}

#[test]
fn paste_values_only_with_shift() {
    let (w, _) = editor(session(&[(0, 0, "4"), (0, 1, "=A1*2")]));
    select(&w, (0, 1), (0, 1));
    ctrl(&w, "c");
    select(&w, (3, 1), (3, 1));
    holding(&w, &[Key::Control, Key::Shift], |w| press(w, "V"));
    assert_eq!(cell(&w, 3, 1), "8");
}

#[test]
fn an_arabic_keyboard_has_the_same_shortcuts() {
    let mut s = session(&[(0, 0, "4"), (0, 1, "=A1*2")]);
    s.set_sheet_rtl(0, true).unwrap();
    let (w, _) = editor(s);
    w.set_ui_rtl(true);
    select(&w, (0, 0), (0, 1));
    ctrl(&w, "ؤ");
    select(&w, (1, 0), (1, 0));
    ctrl(&w, "ر");
    assert_eq!(cell(&w, 1, 1), "=A2*2");
    select(&w, (1, 1), (2, 1));
    ctrl(&w, "ي");
    assert_eq!(cell(&w, 2, 1), "=A3*2");
    // Fill right goes to the next column letter, on the left of this sheet.
    select(&w, (1, 1), (1, 2));
    ctrl(&w, "ق");
    assert_eq!(cell(&w, 1, 2), "=B2*2");
    ctrl(&w, "ئ");
    assert_eq!(cell(&w, 1, 2), "");
    ctrl(&w, "غ");
    assert_eq!(cell(&w, 1, 2), "=B2*2");
}

#[test]
fn fill_down_and_right_with_the_keyboard() {
    let (w, _) = editor(session(&[(0, 0, "4"), (1, 0, "5"), (0, 1, "=A1*2")]));
    select(&w, (0, 1), (1, 1));
    ctrl(&w, "d");
    assert_eq!(cell(&w, 1, 1), "=A2*2");
    select(&w, (0, 1), (1, 2));
    ctrl(&w, "r");
    assert_eq!(cell(&w, 0, 2), "=B1*2");
    assert_eq!(cell(&w, 1, 2), "=B2*2");
    ctrl(&w, "z");
    assert_eq!(cell(&w, 0, 2), "");
    assert_eq!(cell(&w, 1, 2), "");
    assert_eq!(cell(&w, 1, 1), "=A2*2");
}

#[test]
fn copies_of_other_apps_replace_the_own_one() {
    let (w, clipboard) = editor(session(&[(0, 0, "=1+1")]));
    ctrl(&w, "c");
    let text = |t: &str| Some(t.to_owned());
    // The best form wins: formulas, then formats, then text.
    let xml = r#"<Workbook><Worksheet><Table><Row><Cell><Data Type="Number">3</Data></Cell><Cell Formula="=RC[-1]*2"><Data Type="Number">6</Data></Cell></Row></Table></Worksheet></Workbook>"#;
    clipboard.put(ClipboardContent {
        text: text("3\t6"),
        html: text("<table><tr><td>3</td><td>6</td></tr></table>"),
        spreadsheet: text(xml),
    });
    select(&w, (2, 0), (2, 0));
    ctrl(&w, "v");
    assert_eq!(cell(&w, 2, 1), "=A3*2");

    clipboard.put(ClipboardContent {
        text: text("1,240\t"),
        html: text("<table><tr><td>1,240</td><td></td></tr></table>"),
        spreadsheet: None,
    });
    select(&w, (3, 0), (3, 0));
    ctrl(&w, "v");
    assert_eq!(cell(&w, 3, 0), "1240");

    clipboard.put(ClipboardContent {
        text: text("نص\t7\r\nb\t8\r\n"),
        ..Default::default()
    });
    select(&w, (4, 0), (4, 0));
    ctrl(&w, "v");
    assert_eq!(cell(&w, 4, 0), "نص");
    assert_eq!(cell(&w, 5, 1), "8");
}

#[test]
fn a_copy_goes_to_another_window_with_its_formulas() {
    let (from, clipboard) = editor(session(&[(0, 0, "4"), (0, 1, "=A1*2")]));
    select(&from, (0, 0), (0, 1));
    ctrl(&from, "c");
    let to = window(session(&[]), clipboard);
    select(&to, (5, 1), (5, 1));
    ctrl(&to, "v");
    assert_eq!(cell(&to, 5, 2), "=B6*2");
}

#[test]
fn messages_say_why_nothing_was_pasted() {
    struct Busy;
    impl ClipboardProvider for Busy {
        fn set_text(&self, _: &str) -> Result<(), String> {
            Err("busy".into())
        }
        fn read(&self) -> Result<ClipboardContent, String> {
            Err("busy".into())
        }
    }
    let (w, clipboard) = editor(session(&[(0, 0, "1"), (1, 0, "2"), (0, 2, "x")]));
    let no_paste = |w: &JadawelEditor, en: &str, ar: &str| {
        for (rtl, message) in [(false, en), (true, ar)] {
            w.set_ui_rtl(rtl);
            assert!(!w.invoke_action(A::Paste, 0));
            assert_eq!(w.get_message(), message);
        }
        w.set_ui_rtl(false);
    };
    no_paste(&w, "Nothing to paste.", "لا يوجد ما يمكن لصقه.");
    assert!(!w.get_dirty());

    select(&w, (0, 2), (1, 3));
    assert!(w.invoke_action(A::Merge, 0));
    select(&w, (0, 0), (1, 0));
    ctrl(&w, "c");
    select(&w, (0, 2), (0, 2));
    no_paste(
        &w,
        "We can't do that to a merged cell.",
        "لا يمكن تنفيذ ذلك على خلية مدمجة.",
    );
    assert_eq!(cell(&w, 0, 2), "x");

    // Formulas that need another sheet of their own workbook.
    let xml = r#"<Workbook><Worksheet><Table><Row><Cell Formula="=Other!RC"><Data Type="Number">6</Data></Cell></Row></Table></Worksheet></Workbook>"#;
    clipboard.put(ClipboardContent {
        spreadsheet: Some(xml.into()),
        ..Default::default()
    });
    select(&w, (6, 0), (6, 0));
    ctrl(&w, "v");
    assert!(w
        .get_message()
        .starts_with("Some formulas were pasted as their results"));
    assert_eq!(cell(&w, 6, 0), "6");
    assert_eq!(w.get_message(), "", "the next step clears the message");

    let w = window(session(&[]), Arc::new(Busy));
    no_paste(
        &w,
        "Could not paste. The clipboard is not available right now.",
        "تعذّر اللصق. الحافظة غير متاحة الآن.",
    );
}

#[test]
fn a_whole_column_can_be_copied() {
    let (w, clipboard) = editor(session(&[(0, 0, "1"), (2, 0, "3")]));
    select(&w, (0, 0), (0, 0));
    assert!(w.invoke_navigate(1_048_575, 0, true));
    ctrl(&w, "c");
    assert_eq!(w.get_message(), "");
    assert_eq!(clipboard.last().unwrap().lines().count(), 3);
    select(&w, (0, 1), (0, 1));
    ctrl(&w, "v");
    assert_eq!(cell(&w, 2, 1), "3");
}

#[test]
fn a_filter_keeps_its_hidden_rows_through_the_window() {
    let mut s = session(&[
        (0, 0, "k"),
        (1, 0, "a"),
        (2, 0, "b"),
        (3, 0, "a"),
        (0, 1, "n"),
        (1, 1, "1"),
        (2, 1, "2"),
        (3, 1, "3"),
        (0, 3, "x"),
        (0, 4, "y"),
    ]);
    s.filter_values(0, MergedRange::clamped(0, 0, 3, 1), 0, ["a".into()].into())
        .unwrap();
    let (w, clipboard) = editor(s);
    clipboard.put(ClipboardContent {
        text: Some("x\ny\n".into()),
        ..Default::default()
    });
    select(&w, (0, 1), (0, 1));
    press(&w, Key::DownArrow);
    ctrl(&w, "v");
    assert!(w.invoke_action(A::ClearFilter, 0));
    assert_eq!(cell(&w, 1, 1), "x");
    assert_eq!(cell(&w, 2, 1), "2");
    assert_eq!(cell(&w, 3, 1), "y");
}

fn buttons(w: &JadawelEditor, label: &str) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(w, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button) && e.size().width > 0.)
        .collect()
}

#[test]
fn toolbar_and_structure_buttons_have_names_and_work() {
    if !jadawel_slint::ui_has_debug_info() {
        assert!(std::env::var_os("CI").is_none());
        return;
    }
    let mut s = session(&[(0, 0, "4"), (0, 1, "=A1*2")]);
    s.set_sheet_rtl(0, true).unwrap();
    let (w, _) = editor(s);
    let both: [(bool, [&str; 4]); 2] = [
        (
            true,
            [
                "نسخ (Ctrl+C)",
                "لصق (Ctrl+V)",
                "تعبئة إلى الأسفل (Ctrl+D)",
                "تعبئة إلى اليسار (Ctrl+R)",
            ],
        ),
        (
            false,
            [
                "Copy (Ctrl+C)",
                "Paste (Ctrl+V)",
                "Fill down (Ctrl+D)",
                "Fill left (Ctrl+R)",
            ],
        ),
    ];
    for (rtl, labels) in both {
        w.set_ui_rtl(rtl);
        for label in labels {
            assert_eq!(buttons(&w, label).len(), 1, "{label}");
        }
    }
    select(&w, (0, 1), (0, 1));
    buttons(&w, "Copy (Ctrl+C)")[0].invoke_accessible_default_action();
    select(&w, (1, 1), (1, 1));
    buttons(&w, "Paste (Ctrl+V)")[0].invoke_accessible_default_action();
    assert_eq!(cell(&w, 1, 1), "=A2*2");
    select(&w, (1, 1), (2, 1));
    buttons(&w, "Fill down (Ctrl+D)")[0].invoke_accessible_default_action();
    assert_eq!(cell(&w, 2, 1), "=A3*2");

    // The name follows the side that the next columns are on.
    assert!(w.invoke_action(A::Direction, 0));
    assert_eq!(buttons(&w, "Fill right (Ctrl+R)").len(), 1);

    // In a narrow window the structure pane still has all five.
    w.window().set_size(LogicalSize::new(1000., 700.));
    assert!(buttons(&w, "Paste (Ctrl+V)").is_empty());
    buttons(&w, "Structure")[0].invoke_accessible_default_action();
    for label in [
        "Copy (Ctrl+C)",
        "Paste (Ctrl+V)",
        "Paste values only (Ctrl+Shift+V)",
        "Fill down (Ctrl+D)",
        "Fill right (Ctrl+R)",
    ] {
        assert_eq!(buttons(&w, label).len(), 1, "{label}");
    }
    select(&w, (0, 1), (0, 1));
    buttons(&w, "Copy (Ctrl+C)")[0].invoke_accessible_default_action();
    select(&w, (5, 1), (5, 1));
    buttons(&w, "Paste values only (Ctrl+Shift+V)")[0].invoke_accessible_default_action();
    assert_eq!(cell(&w, 5, 1), "8");
}
