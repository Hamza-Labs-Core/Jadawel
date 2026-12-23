//! What only the read-only window used to offer, in the editor: Find, copy, the
//! longer keyboard steps, scrollbars and About.
use std::{sync::Arc, time::Duration};

use i_slint_backend_testing::{mock_elapsed_time, ElementHandle};
use jadawel_core::{Cell, CellValue, EditSession, Sheet, SourceFormat, Workbook};
use jadawel_slint::{bind_editor_with_clipboard, EditAction, JadawelEditor, MemoryClipboard};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, SharedString};

/// One testing platform per test thread, however many windows it opens.
fn init_platform() {
    thread_local!(static INIT: () = i_slint_backend_testing::init_no_event_loop());
    INIT.with(|()| ());
}

fn text(value: &str) -> Cell {
    Cell {
        value: CellValue::Text(value.into()),
        ..Default::default()
    }
}

fn open(sheets: Vec<Sheet>) -> (JadawelEditor, Arc<MemoryClipboard>) {
    init_platform();
    let mut book = Workbook::new("Book.xlsx", SourceFormat::Xlsx);
    book.sheets = sheets;
    let clipboard = Arc::new(MemoryClipboard::new());
    let w = JadawelEditor::new().unwrap();
    let session = EditSession::from_workbook(book);
    bind_editor_with_clipboard(&w, session, None, clipboard.clone()).unwrap();
    w.window().set_size(LogicalSize::new(1360., 840.));
    w.show().unwrap();
    w.invoke_focus_grid();
    (w, clipboard)
}

fn chord(w: &JadawelEditor, modifiers: &[Key], key: impl Into<SharedString>) {
    let text = key.into();
    for m in modifiers {
        let text = (*m).into();
        w.window().dispatch_event(WindowEvent::KeyPressed { text });
    }
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
    for m in modifiers {
        let text = (*m).into();
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
}

fn press(w: &JadawelEditor, key: impl Into<SharedString>) {
    chord(w, &[], key);
}

fn type_text(w: &JadawelEditor, text: &str) {
    for c in text.chars() {
        press(w, c.to_string());
    }
}

/// `true` when a visible element is announced as `label`; needs Slint's debug info.
fn has_label(w: &JadawelEditor, label: &str) -> bool {
    !jadawel_slint::ui_has_debug_info()
        || ElementHandle::find_by_accessible_label(w, label).any(|e| e.size().width > 0.)
}

/// Rows 0-2 and 6-7 of column B are filled, and D2.
fn blocks(rtl: bool) -> Sheet {
    let mut sheet = Sheet::new("Data");
    sheet.right_to_left = rtl;
    for row in [0, 1, 2, 6, 7] {
        sheet.set_cell(row, 1, text(&format!("item {row}")));
    }
    sheet.set_cell(1, 3, text("Total"));
    sheet
}

#[test]
fn long_steps_follow_the_filled_cells() {
    let (w, _) = open(vec![blocks(false)]);
    let ctrl = [Key::Control];
    for (keys, key, cell) in [
        (&ctrl[..], Key::End, "D8"),
        (&ctrl[..], Key::Home, "A1"),
        (&ctrl[..], Key::RightArrow, "B1"),
        (&ctrl[..], Key::DownArrow, "B3"),
        (&ctrl[..], Key::DownArrow, "B7"),
        (&ctrl[..], Key::DownArrow, "B8"),
        (&ctrl[..], Key::DownArrow, "B1048576"),
        (&ctrl[..], Key::UpArrow, "B8"),
        (&ctrl[..], Key::UpArrow, "B7"),
        (&ctrl[..], Key::UpArrow, "B3"),
        (&[], Key::UpArrow, "B2"),
        (&[], Key::End, "D2"),
        (&[], Key::Home, "A2"),
        (&ctrl[..], Key::RightArrow, "B2"),
        (&ctrl[..], Key::RightArrow, "D2"),
        (&ctrl[..], Key::LeftArrow, "B2"),
        (&ctrl[..], Key::LeftArrow, "A2"),
    ] {
        chord(&w, keys, key);
        assert_eq!(w.get_address(), cell, "after {key:?}");
    }
    // Pages go down and come back, and Shift selects on the way.
    press(&w, Key::PageDown);
    let row: u32 = w.get_address()[1..].parse().unwrap();
    assert!(row > 12, "a page is more than {row} rows");
    press(&w, Key::PageUp);
    assert_eq!(w.get_address(), "A2");
    chord(&w, &[Key::Control, Key::Shift], Key::End);
    assert_eq!(
        (w.get_address().as_str(), w.get_count().as_str()),
        ("D8", "28")
    );
    assert!(!w.get_dirty() && !w.get_can_undo());
}

#[test]
fn long_steps_mirror_on_an_arabic_sheet_and_skip_hidden_rows() {
    let mut sheet = blocks(true);
    sheet.hidden_row_ranges = vec![(1, 1)];
    let (w, _) = open(vec![sheet]);
    chord(&w, &[Key::Control], Key::LeftArrow);
    assert_eq!(w.get_address(), "B1");
    // The hidden row does not break the run.
    chord(&w, &[Key::Control], Key::DownArrow);
    assert_eq!(w.get_address(), "B3");
    chord(&w, &[Key::Control], Key::RightArrow);
    assert_eq!(w.get_address(), "A3");
}

#[test]
fn control_page_keys_change_the_sheet() {
    let (w, _) = open(vec![blocks(false), Sheet::new("Second")]);
    chord(&w, &[Key::Control], Key::PageUp);
    assert_eq!(w.get_active_sheet(), 0);
    chord(&w, &[Key::Control], Key::PageDown);
    assert_eq!(w.get_active_sheet(), 1);
    chord(&w, &[Key::Control], Key::PageDown);
    assert_eq!((w.get_active_sheet(), w.get_message().as_str()), (1, ""));
}

#[test]
fn copy_puts_the_selection_on_the_clipboard() {
    let (w, clipboard) = open(vec![blocks(false)]);
    chord(&w, &[Key::Control], Key::RightArrow);
    chord(&w, &[Key::Shift], Key::DownArrow);
    chord(&w, &[Key::Control], "c");
    assert_eq!(clipboard.last().unwrap().trim_end(), "item 0\nitem 1");
    assert_eq!(
        (w.get_message().as_str(), w.get_count().as_str()),
        ("", "2")
    );
    assert!(!w.get_dirty());
}

#[test]
fn find_steps_through_matches_and_follows_edits_and_sheets() {
    let mut second = Sheet::new("Second");
    second.set_cell(4, 0, text("ITEM z"));
    let (w, _) = open(vec![blocks(false), second]);
    w.set_ui_rtl(false);
    chord(&w, &[Key::Control], "f");
    assert!(w.get_find_open());
    assert!(has_label(&w, "Find in sheet"));
    type_text(&w, "item");
    assert_eq!(w.get_find_query(), "item");
    assert_eq!(
        (w.get_find_status().as_str(), w.get_address().as_str()),
        ("1 / 5", "B1")
    );
    press(&w, Key::Return);
    assert_eq!(
        (w.get_find_status().as_str(), w.get_address().as_str()),
        ("2 / 5", "B2")
    );
    chord(&w, &[Key::Shift], Key::Return);
    chord(&w, &[Key::Shift], Key::F3);
    assert_eq!(
        (w.get_find_status().as_str(), w.get_address().as_str()),
        ("5 / 5", "B8")
    );
    // From the grid, F3 goes on. An edit is searched again without moving.
    w.invoke_focus_grid();
    press(&w, Key::F3);
    assert_eq!(w.get_address(), "B1");
    press(&w, Key::Delete);
    assert_eq!(
        (w.get_find_status().as_str(), w.get_address().as_str()),
        ("1 / 4", "B1")
    );
    assert!(w.invoke_action(EditAction::SelectSheet, 1));
    assert_eq!(
        (w.get_find_status().as_str(), w.get_address().as_str()),
        ("1 / 1", "A1")
    );
    press(&w, Key::F3);
    assert_eq!(w.get_address(), "A5");
    w.set_ui_rtl(true);
    assert!(has_label(&w, "بحث في الورقة"));
    // Escape closes it and the keys are the grid's again.
    chord(&w, &[Key::Control], "f");
    press(&w, Key::Escape);
    assert!(!w.get_find_open() && w.get_grid_has_focus());
    assert_eq!(w.get_find_status(), "");
}

#[test]
fn find_keeps_a_cell_that_is_being_typed() {
    let (w, _) = open(vec![blocks(false)]);
    w.invoke_focus_formula();
    type_text(&w, "new");
    chord(&w, &[Key::Control], "f");
    type_text(&w, "Total");
    assert_eq!(
        (w.get_address().as_str(), w.get_find_status().as_str()),
        ("D2", "1 / 1")
    );
    assert!(w.get_dirty());
    chord(&w, &[Key::Control], Key::Home);
    w.invoke_focus_grid();
    chord(&w, &[Key::Control], Key::Home);
    assert_eq!(w.get_draft(), "new");
}

/// 150,000 numbers in column A and "needle" below them.
fn needle_at_the_end() -> Sheet {
    let mut sheet = Sheet::new("Large");
    for row in 0..150_000 {
        sheet.set_cell(
            row,
            0,
            Cell {
                value: CellValue::Number(f64::from(row)),
                ..Default::default()
            },
        );
    }
    sheet.set_cell(150_000, 0, text("needle"));
    sheet
}

fn finish_searching(w: &JadawelEditor) {
    for _ in 0..5_000 {
        if !w.get_find_status().ends_with('+') {
            break;
        }
        mock_elapsed_time(Duration::from_millis(2));
    }
}

#[test]
fn a_large_sheet_is_searched_in_turns() {
    let (w, _) = open(vec![needle_at_the_end()]);
    chord(&w, &[Key::Control], "f");
    w.set_find_query("needle".into());
    let started = std::time::Instant::now();
    w.invoke_find_changed("needle".into());
    let typed = started.elapsed();
    assert_eq!(
        w.get_find_status(),
        "0 / 0+",
        "typing waited {typed:?} for the whole sheet"
    );
    finish_searching(&w);
    assert_eq!(
        (w.get_find_status().as_str(), w.get_address().as_str()),
        ("1 / 1", "A150001")
    );
}

#[test]
fn a_late_result_leaves_a_selection_that_moved() {
    let (w, _) = open(vec![needle_at_the_end()]);
    chord(&w, &[Key::Control], "f");
    w.set_find_query("needle".into());
    w.invoke_find_changed("needle".into());
    assert_eq!(w.get_find_status(), "0 / 0+");
    w.invoke_focus_grid();
    press(&w, Key::RightArrow);
    assert_eq!(w.get_address(), "B1");
    finish_searching(&w);
    assert_eq!(
        (w.get_find_status().as_str(), w.get_address().as_str()),
        ("1 / 1", "B1")
    );
    // What is typed next goes where the person is, not over the match.
    press(&w, "5");
    press(&w, Key::Return);
    assert_eq!(w.get_address(), "B2");
    finish_searching(&w);
    press(&w, Key::F3);
    assert_eq!(
        (w.get_address().as_str(), w.get_draft().as_str()),
        ("A150001", "needle")
    );
}

#[test]
fn a_step_after_an_edit_goes_on_from_the_selected_cell() {
    for (keys, cell) in [(&[][..], "B2"), (&[Key::Shift][..], "B8")] {
        let (w, _) = open(vec![blocks(false)]);
        chord(&w, &[Key::Control], "f");
        type_text(&w, "item");
        assert_eq!(w.get_address(), "B1");
        w.invoke_focus_grid();
        type_text(&w, "done");
        chord(&w, keys, Key::F3);
        assert_eq!(w.get_address(), cell);
        assert!(w.get_find_status().ends_with(" / 4"));
    }
    // The selection moved off the matches: the same rule.
    let (w, _) = open(vec![blocks(false)]);
    chord(&w, &[Key::Control], "f");
    type_text(&w, "item");
    w.invoke_focus_grid();
    for _ in 0..4 {
        press(&w, Key::DownArrow);
    }
    assert_eq!(w.get_address(), "B5");
    press(&w, Key::F3);
    assert_eq!(w.get_address(), "B7");
}

#[test]
fn a_step_on_another_sheet_starts_from_its_selected_cell() {
    for (keys, cells) in [
        (&[][..], ["A5", "A7", "A5"]),
        (&[Key::Shift][..], ["A7", "A5", "A7"]),
    ] {
        let mut second = Sheet::new("Second");
        second.set_cell(4, 0, text("item"));
        second.set_cell(6, 0, text("item"));
        let (w, _) = open(vec![blocks(false), second]);
        chord(&w, &[Key::Control], "f");
        type_text(&w, "item");
        press(&w, Key::Return);
        assert!(w.invoke_action(EditAction::SelectSheet, 1));
        for cell in cells {
            chord(&w, keys, Key::F3);
            assert_eq!(w.get_address(), cell);
        }
    }
}

#[test]
fn steps_pass_a_match_in_a_hidden_row() {
    let mut sheet = blocks(false);
    sheet.hidden_row_ranges = vec![(1, 1)];
    let (w, _) = open(vec![sheet]);
    chord(&w, &[Key::Control], "f");
    type_text(&w, "item");
    for status in ["2 / 5", "3 / 5", "4 / 5", "5 / 5", "1 / 5"] {
        press(&w, Key::F3);
        assert_eq!(w.get_find_status(), status);
    }
}

#[test]
fn save_works_from_the_find_box_and_undo_stays_in_it() {
    let (w, _) = open(vec![blocks(false)]);
    press(&w, "x");
    press(&w, Key::Return);
    chord(&w, &[Key::Control], "f");
    type_text(&w, "item");
    chord(&w, &[Key::Control], "z");
    assert!(w.get_can_undo(), "the edit in the sheet stays");
    assert!(w.get_find_open() && w.get_dialog().is_empty());
    chord(&w, &[Key::Control], "s");
    assert_eq!(w.get_dialog(), "save");
}

#[test]
fn scrollbars_cover_the_used_cells() {
    let (w, _) = open(vec![blocks(false)]);
    assert_eq!((w.get_thumb_x(), w.get_thumb_y()), (1., 1.));
    let mut sheet = Sheet::new("Long");
    sheet.set_cell(999, 0, text("end"));
    let (w, _) = open(vec![sheet]);
    assert!(w.get_thumb_y() < 0.1 && w.get_thumb_x() == 1.);
    // Pressing the foot of the bar shows the last row; the selection stays.
    let x = w.get_grid_x() + w.get_grid_width() - 5.;
    let y = w.get_grid_y() + w.get_grid_height() - 14.;
    let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
    w.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    w.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    assert!(w.get_scroll_y_ratio() > 0.99, "{}", w.get_scroll_y_ratio());
    assert_eq!(w.get_address(), "A1");
}

#[test]
fn about_names_the_version_and_licence_and_checks_for_updates() {
    let (w, _) = open(vec![blocks(false)]);
    for (rtl, close, licence) in [
        (false, "Close", "Open source under the MPL-2.0 licence"),
        (true, "إغلاق", "مفتوح المصدر برخصة MPL-2.0"),
    ] {
        w.set_ui_rtl(rtl);
        w.invoke_open_about();
        assert_eq!(w.get_dialog(), "about");
        assert!(has_label(&w, licence) && has_label(&w, close));
        assert_eq!(w.get_app_version(), env!("CARGO_PKG_VERSION"));
        press(&w, Key::Escape);
        assert!(w.get_dialog().is_empty() && w.get_grid_has_focus());
    }
    let checks = std::rc::Rc::new(std::cell::Cell::new(0));
    let sink = checks.clone();
    w.on_check_updates(move || sink.set(sink.get() + 1));
    w.invoke_open_about();
    press(&w, Key::Tab);
    press(&w, Key::Return);
    assert_eq!((checks.get(), w.get_dialog().as_str()), (1, ""));
}
