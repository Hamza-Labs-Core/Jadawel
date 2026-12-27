// SPDX-License-Identifier: MPL-2.0
//! Copy, paste and fill in the editor window: keys, buttons, messages and history.
use i_slint_backend_testing::{AccessibleLiveness, AccessibleRole, ElementHandle};
use jadawel_core::model::MergedRange;
use jadawel_core::{EditSession, GridLayout};
use jadawel_slint::{
    bind_editor_with_clipboard, ClipboardContent, ClipboardProvider, EditAction as A,
    JadawelEditor, MemoryClipboard,
};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};
use std::sync::Arc;

#[path = "support/platform.rs"]
mod test_platform;

fn editor(session: EditSession) -> (JadawelEditor, Arc<MemoryClipboard>) {
    let clipboard = Arc::new(MemoryClipboard::new());
    (window(session, clipboard.clone()), clipboard)
}

fn window(session: EditSession, clipboard: Arc<dyn ClipboardProvider>) -> JadawelEditor {
    test_platform::init_platform(false);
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
        ..Default::default()
    });
    select(&w, (2, 0), (2, 0));
    ctrl(&w, "v");
    assert_eq!(cell(&w, 2, 1), "=A3*2");

    clipboard.put(ClipboardContent {
        text: text("1,240\t"),
        html: text("<table><tr><td>1,240</td><td></td></tr></table>"),
        ..Default::default()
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
        .starts_with("Some formulas became their results"));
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

#[test]
fn cut_cells_move_with_the_keyboard_and_only_once() {
    // An Arabic keyboard has «ء» on the X key.
    for x in ["x", "ء"] {
        let (w, clipboard) = editor(session(&[(0, 0, "4"), (0, 1, "=A1*2"), (4, 4, "y")]));
        select(&w, (0, 0), (0, 0));
        ctrl(&w, x);
        assert_eq!(w.get_message(), "");
        assert_eq!(w.get_cut_cells(), "A1");
        assert!(!w.get_dirty(), "nothing changes before the paste");
        assert_eq!(clipboard.last().unwrap().trim_end(), "4");
        select(&w, (2, 2), (2, 2));
        ctrl(&w, "v");
        assert_eq!((w.get_message(), w.get_cut_cells()), Default::default());
        assert_eq!(w.get_address(), "C3");
        assert_eq!(cell(&w, 0, 0), "");
        assert_eq!(cell(&w, 0, 1), "=C3*2");
        select(&w, (6, 6), (6, 6));
        ctrl(&w, "v");
        assert_eq!(w.get_message(), "Nothing to paste.");
        ctrl(&w, "z");
        assert_eq!(cell(&w, 0, 0), "4");
        assert_eq!(cell(&w, 0, 1), "=A1*2");
        assert!(!w.get_dirty(), "one step");
    }
}

#[test]
fn a_cut_can_be_cancelled_and_never_loses_cells() {
    let (w, clipboard) = editor(session(&[(0, 0, "4"), (1, 0, "5")]));
    let cut = || {
        select(&w, (0, 0), (1, 0));
        ctrl(&w, "x");
        assert_eq!(w.get_cut_cells(), "A1:A2");
    };
    cut();
    press(&w, Key::Escape);
    assert_eq!(w.get_cut_cells(), "");
    select(&w, (0, 2), (0, 2));
    ctrl(&w, "v");
    assert_eq!((cell(&w, 0, 0), cell(&w, 1, 2)), ("4".into(), "5".into()));

    // Values alone cannot move.
    cut();
    select(&w, (0, 4), (0, 4));
    assert!(!w.invoke_action(A::Paste, 1));
    assert!(w
        .get_message()
        .starts_with("Cut cells move with everything"));
    assert_eq!(w.get_cut_cells(), "A1:A2");

    // After another change the cells are copied, and the window says so.
    assert!(w.invoke_action(A::InsertRow, 0));
    assert_eq!(w.get_cut_cells(), "");
    select(&w, (5, 4), (5, 4));
    ctrl(&w, "v");
    assert!(w.get_message().starts_with("The cells were copied"));
    assert_eq!((cell(&w, 1, 0), cell(&w, 5, 4)), ("4".into(), "4".into()));

    // Another window gets a copy.
    select(&w, (1, 0), (1, 0));
    ctrl(&w, "x");
    let other = window(session(&[]), clipboard);
    ctrl(&other, "v");
    assert_eq!(
        (cell(&other, 0, 0), cell(&w, 1, 0)),
        ("4".into(), "4".into())
    );
}

#[test]
fn cells_can_be_cut_to_another_sheet() {
    let (w, _) = editor(session(&[(0, 0, "4"), (0, 1, "=A1*2")]));
    assert!(w.invoke_action(A::AddSheet, 0));
    assert!(w.invoke_action(A::SelectSheet, 0));
    select(&w, (0, 0), (0, 0));
    ctrl(&w, "x");
    assert!(w.invoke_action(A::SelectSheet, 1));
    select(&w, (1, 1), (1, 1));
    ctrl(&w, "v");
    assert_eq!((w.get_message(), cell(&w, 1, 1)), ("".into(), "4".into()));
    assert!(w.invoke_action(A::SelectSheet, 0));
    assert!(cell(&w, 0, 1).ends_with("!B2*2"));
}

#[test]
fn a_screen_reader_is_told_each_result() {
    if !jadawel_slint::ui_has_debug_info() {
        assert!(std::env::var_os("CI").is_none());
        return;
    }
    let (w, _) = editor(session(&[(0, 0, "4")]));
    let said = |text: &str| {
        let live: Vec<_> = ElementHandle::find_by_accessible_label(&w, text)
            .filter(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite))
            .collect();
        assert_eq!(live.len(), 1, "{text:?}");
    };
    // The place for messages is there before the first one, or it would not be said.
    said("");
    ctrl(&w, "v");
    said("Nothing to paste.");
    ctrl(&w, "x");
    said("Cut A1. Paste to move it, or press Esc to cancel.");
    w.set_ui_rtl(true);
    said("قُصّت \u{2066}A1\u{2069}. الصقها لنقلها، أو اضغط Esc للإلغاء.");
    assert!(!w.invoke_action(A::Paste, 1));
    said("تنتقل الخلايا المقصوصة بكل ما فيها. انسخها إن أردت لصق قيمها فقط.");
}

const STALE: &str = "The sheet changed after these cells were copied, so their formulas or formatting rules no longer fit. Copy them again, or paste only their values.";

#[test]
fn copied_formulas_are_not_pasted_after_their_cells_have_moved() {
    let session = || session(&[(4, 0, "2"), (0, 5, "10"), (4, 1, "=A5*$F$1"), (6, 0, "k")]);
    let stale = |w: &JadawelEditor| {
        select(w, (7, 1), (7, 1));
        ctrl(w, "v");
        assert_eq!(w.get_message(), STALE);
        assert_eq!(cell(w, 7, 1), "");
    };
    let fits = |w: &JadawelEditor| {
        select(w, (7, 1), (7, 1));
        ctrl(w, "v");
        assert_eq!(
            (w.get_message(), cell(w, 7, 1)),
            ("".into(), "=A8*$F$1".into())
        );
        ctrl(w, "z");
    };
    let (w, _) = editor(session());
    let copy = || {
        select(&w, (4, 1), (4, 1));
        ctrl(&w, "c");
    };
    copy();
    // An edit of values moves nothing.
    select(&w, (8, 8), (8, 8));
    assert!(w.invoke_action(A::Bold, 0));
    fits(&w);
    for action in [A::InsertRow, A::DeleteCol] {
        copy();
        select(&w, (0, 2), (0, 2));
        assert!(w.invoke_action(action, 0));
        stale(&w);
        // Undo puts the cells back where the formula has them.
        ctrl(&w, "z");
        fits(&w);
        // Undone and moved again.
        ctrl(&w, "y");
        ctrl(&w, "z");
    }
    // A copy that was made after the insertion does not outlive its undo.
    select(&w, (0, 2), (0, 2));
    assert!(w.invoke_action(A::InsertRow, 0));
    select(&w, (5, 1), (5, 1));
    ctrl(&w, "c");
    ctrl(&w, "z");
    stale(&w);
    // Another name for a sheet.
    copy();
    w.set_parameter("Prices".into());
    assert!(w.invoke_action(A::Rename, 0));
    stale(&w);
    w.set_ui_rtl(true);
    assert!(!w.invoke_action(A::Paste, 0));
    assert!(w.get_message().starts_with("تغيّرت الورقة"));
    w.set_ui_rtl(false);
    // The values are as good as before, and so are cells without formulas.
    assert!(w.invoke_action(A::Paste, 1));
    assert_eq!(cell(&w, 7, 1), "20");
    select(&w, (6, 0), (6, 0));
    ctrl(&w, "c");
    select(&w, (0, 2), (0, 2));
    assert!(w.invoke_action(A::InsertRow, 0));
    select(&w, (2, 2), (2, 2));
    ctrl(&w, "v");
    assert_eq!(cell(&w, 2, 2), "k");
}

#[test]
fn a_formula_of_a_deleted_sheet_is_not_pasted() {
    let (w, _) = editor(session(&[(0, 0, "4")]));
    assert!(w.invoke_action(A::AddSheet, 0));
    select(&w, (0, 0), (0, 0));
    w.set_draft("=Sheet1!A1".into());
    ctrl(&w, "c");
    assert!(w.invoke_action(A::SelectSheet, 0));
    assert!(w.invoke_action(A::DeleteSheet, 0));
    select(&w, (1, 0), (1, 0));
    ctrl(&w, "v");
    assert_eq!((w.get_message(), cell(&w, 1, 0)), (STALE.into(), "".into()));
}

#[test]
fn a_paste_says_when_the_formulas_could_not_be_read() {
    let (w, clipboard) = editor(session(&[]));
    let unread = "The full copy could not be read, so only what the cells show was pasted, without any formulas.";
    let content = |xml: Option<&str>, too_large: bool| ClipboardContent {
        text: Some("6".into()),
        html: Some("<table><tr><td>6</td></tr></table>".into()),
        spreadsheet: xml.map(Into::into),
        spreadsheet_unread: too_large,
    };
    for (xml, too_large, message) in [
        (None, false, ""),
        (None, true, unread),
        (Some("<Workbook"), false, unread),
    ] {
        clipboard.put(content(xml, too_large));
        ctrl(&w, "v");
        assert_eq!(w.get_message(), message);
        assert_eq!(cell(&w, 0, 0), "6");
    }
    clipboard.put(ClipboardContent {
        spreadsheet_unread: true,
        ..Default::default()
    });
    ctrl(&w, "v");
    assert!(w
        .get_message()
        .starts_with("The copied cells could not be read."));
    // Part of an array formula.
    let xml = r#"<Workbook><Worksheet><Table><Row><Cell ArrayRange="RC:R[1]C" Formula="=R1C5:R2C5*2"><Data Type="Number">2</Data></Cell></Row></Table></Worksheet></Workbook>"#;
    clipboard.put(content(Some(xml), false));
    ctrl(&w, "v");
    assert!(w
        .get_message()
        .starts_with("Only part of an array formula was copied"));
    assert_eq!(cell(&w, 0, 0), "2");
}

#[test]
fn a_whole_column_clears_the_one_it_is_pasted_on() {
    // The other sheet has more rows than the one it is copied from.
    let mut s = session(&[(0, 0, "1"), (1, 0, "2")]);
    let other = s.add_sheet("Other", false).unwrap();
    for (c, text) in [(3, "old"), (4, "x")] {
        s.set_cell_input(other, 8, c, text).unwrap();
    }
    let (w, clipboard) = editor(s);
    select(&w, (0, 0), (0, 0));
    assert!(w.invoke_navigate(1_048_575, 0, true));
    ctrl(&w, "c");
    assert_eq!(clipboard.last().unwrap().lines().count(), 2);
    assert!(w.invoke_action(A::SelectSheet, 1));
    select(&w, (0, 3), (0, 3));
    ctrl(&w, "v");
    assert_eq!(w.get_message(), "");
    assert_eq!((cell(&w, 1, 3), cell(&w, 8, 3)), ("2".into(), "".into()));
    assert_eq!(cell(&w, 8, 4), "x");
    ctrl(&w, "z");
    assert_eq!(cell(&w, 8, 3), "old");
}

#[test]
fn undo_and_redo_go_back_to_what_was_selected() {
    let (w, _) = editor(session(&[(0, 0, "1"), (1, 0, "2")]));
    select(&w, (0, 0), (1, 0));
    ctrl(&w, "c");
    select(&w, (4, 4), (4, 4));
    ctrl(&w, "v");
    select(&w, (2, 2), (3, 3));
    press(&w, Key::Delete);
    assert!(w.invoke_action(A::Bold, 0));
    select(&w, (9, 0), (9, 0));
    ctrl(&w, "z");
    assert_eq!(w.get_address(), "D4", "the cells that were made bold");
    ctrl(&w, "z");
    ctrl(&w, "z");
    assert_eq!(w.get_address(), "E5");
    select(&w, (9, 0), (9, 0));
    ctrl(&w, "y");
    assert_eq!(w.get_address(), "E5");
    // What was pasted is selected again, all of it.
    press(&w, Key::Delete);
    assert_eq!((cell(&w, 4, 4), cell(&w, 5, 4)), Default::default());
    // On another sheet.
    ctrl(&w, "z");
    assert!(w.invoke_action(A::AddSheet, 0));
    select(&w, (3, 0), (3, 0));
    w.set_draft("7".into());
    press(&w, Key::Return);
    assert!(w.invoke_action(A::SelectSheet, 0));
    ctrl(&w, "z");
    assert_eq!((w.get_active_sheet(), w.get_address()), (1, "A4".into()));
}

#[test]
fn the_formula_bar_shows_newer_functions_without_their_prefix() {
    let (w, _) = editor(session(&[(0, 0, "=_xlfn.XLOOKUP(1,B1:B2,B1:B2)")]));
    assert_eq!(cell(&w, 0, 0), "=XLOOKUP(1,B1:B2,B1:B2)");
}

#[test]
fn a_selection_has_the_whole_of_each_merged_cell() {
    let session = || {
        let mut s = session(&[
            (0, 0, "4"),
            (0, 1, "=A1*2"),
            (2, 0, "m"),
            (0, 4, "1"),
            (0, 5, "2"),
        ]);
        s.merge_cells(0, 2, 0, 3, 1).unwrap();
        s.mark_saved();
        s
    };
    // With the keyboard and with the mouse, from both ends.
    let ways: [&dyn Fn(&JadawelEditor); 3] = [
        &|w| select(w, (0, 0), (3, 1)),
        &|w| {
            select(w, (0, 0), (0, 0));
            assert!(w.invoke_navigate(2, 0, true));
        },
        &|w| {
            let layout = GridLayout::for_editor(&session().workbook().sheets[0]);
            let at = |r: u32, c: u32| {
                let x = layout.header_col_width() + layout.col_offset(c) as f32 + 5.;
                (
                    x,
                    layout.header_row_height() + layout.row_offset(r) as f32 + 5.,
                )
            };
            let (x, y) = at(3, 1);
            assert!(w.invoke_pick(x, y, false));
            let (x, y) = at(0, 0);
            assert!(w.invoke_pick(x, y, true));
        },
    ];
    for way in ways {
        let (w, clipboard) = editor(session());
        way(&w);
        assert_eq!(w.get_count(), "3", "filled cells");
        ctrl(&w, "c");
        assert!(clipboard.last().unwrap().starts_with("4\t8"));
        select(&w, (5, 2), (5, 2));
        ctrl(&w, "v");
        assert_eq!(cell(&w, 5, 3), "=C6*2");
        assert_eq!(cell(&w, 7, 2), "m");
        assert!(w.get_merged());
        way(&w);
        press(&w, Key::Delete);
        assert_eq!((cell(&w, 0, 1), cell(&w, 2, 0)), Default::default());
        ctrl(&w, "z");
        way(&w);
        assert!(w.invoke_action(A::Bold, 0));
        select(&w, (0, 1), (0, 1));
        assert!(w.get_bold());
        way(&w);
        ctrl(&w, "x");
        assert_eq!(w.get_cut_cells(), "A1:B4");
    }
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
    let both: [(bool, [&str; 5]); 2] = [
        (
            true,
            ["قص", "نسخ", "لصق", "تعبئة إلى الأسفل", "تعبئة إلى اليسار"],
        ),
        (false, ["Cut", "Copy", "Paste", "Fill down", "Fill left"]),
    ];
    for (rtl, labels) in both {
        w.set_ui_rtl(rtl);
        for label in labels {
            assert_eq!(buttons(&w, label).len(), 1, "{label}");
        }
    }
    select(&w, (0, 1), (0, 1));
    buttons(&w, "Copy")[0].invoke_accessible_default_action();
    select(&w, (1, 1), (1, 1));
    buttons(&w, "Paste")[0].invoke_accessible_default_action();
    assert_eq!(cell(&w, 1, 1), "=A2*2");
    select(&w, (1, 1), (2, 1));
    buttons(&w, "Fill down")[0].invoke_accessible_default_action();
    assert_eq!(cell(&w, 2, 1), "=A3*2");

    select(&w, (2, 1), (2, 1));
    buttons(&w, "Cut")[0].invoke_accessible_default_action();
    assert_eq!(w.get_cut_cells(), "B3");
    press(&w, Key::Escape);

    // The name follows the side that the next columns are on.
    assert!(w.invoke_action(A::Direction, 0));
    assert_eq!(buttons(&w, "Fill right").len(), 1);

    // In a narrow window the structure pane still has all six.
    w.window().set_size(LogicalSize::new(960., 700.));
    assert!(buttons(&w, "Paste").is_empty());
    buttons(&w, "Structure")[0].invoke_accessible_default_action();
    for label in [
        "Cut",
        "Copy",
        "Paste",
        "Paste values only",
        "Fill down",
        "Fill right",
    ] {
        assert_eq!(buttons(&w, label).len(), 1, "{label}");
    }
    select(&w, (0, 1), (0, 1));
    buttons(&w, "Copy")[0].invoke_accessible_default_action();
    select(&w, (5, 1), (5, 1));
    buttons(&w, "Paste values only")[0].invoke_accessible_default_action();
    assert_eq!(cell(&w, 5, 1), "8");
}

#[test]
fn paste_special_keyboard_changes_mode_and_cancels_in_arabic() {
    let (w, _) = editor(session(&[(0, 0, "=2+3")]));
    ctrl(&w, "c");
    select(&w, (1, 0), (1, 0));
    holding(&w, &[Key::Control, Key::Alt], |w| press(w, "v"));
    assert_eq!(w.get_dialog(), "paste-special");
    assert_eq!(buttons(&w, "Paste • All").len(), 1);
    press(&w, Key::DownArrow);
    press(&w, Key::Return);
    assert_eq!(cell(&w, 1, 0), "5");
    w.set_ui_rtl(true);
    w.invoke_run_command(250);
    assert_eq!(w.get_dialog(), "paste-special");
    assert_eq!(buttons(&w, "لصق • الكل").len(), 1);
    press(&w, Key::Escape);
    assert_eq!(w.get_dialog(), "");
}
