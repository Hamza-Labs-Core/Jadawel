// SPDX-License-Identifier: MPL-2.0
//! The arrows and the mouse while a cell is typed: they go to the next cell, or pick the
//! cells of a formula.
use i_slint_backend_testing::{AccessibleLiveness, ElementHandle};
use jadawel_core::model::MergedRange;
use jadawel_core::{EditSession, StylePatch, TableCreateOptions};
use jadawel_slint::{bind_editor, EditAction as A, JadawelEditor};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};
use std::io::Write;

/// 1 to 4 in column A, 10 to 40 in column B, and 5 on a second sheet.
fn numbers(rtl: bool) -> EditSession {
    let mut session = EditSession::new_blank(rtl);
    for row in 0..4 {
        for (col, times) in [(0, 1), (1, 10)] {
            let raw = ((row + 1) * times).to_string();
            session.set_cell_input(0, row, col, &raw).unwrap();
        }
    }
    let second = session.add_sheet("ورقة", rtl).unwrap();
    session.set_cell_input(second, 0, 0, "5").unwrap();
    session
}

fn window(session: EditSession, rtl: bool, scale: f32) -> JadawelEditor {
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, session, None).unwrap();
    let size = LogicalSize::new(1440., 900.);
    let window = w.window();
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    window.set_size(size.to_physical(scale));
    window.dispatch_event(WindowEvent::Resized { size });
    w.show().unwrap();
    w.set_ui_rtl(rtl);
    w.invoke_focus_grid();
    w
}

fn editor(session: EditSession, rtl: bool) -> JadawelEditor {
    i_slint_backend_testing::init_no_event_loop();
    window(session, rtl, 1.)
}

/// The last key, with the others held.
fn press(w: &JadawelEditor, keys: &[Key]) {
    let texts: Vec<SharedString> = keys.iter().map(|key| (*key).into()).collect();
    for text in texts.iter().cloned() {
        w.window().dispatch_event(WindowEvent::KeyPressed { text });
    }
    for text in texts.into_iter().rev() {
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
}

fn write(w: &JadawelEditor, text: &str) {
    for c in text.chars() {
        let text = SharedString::from(c);
        let window = w.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }
}

fn go(w: &JadawelEditor, row: i32, col: i32) {
    w.invoke_focus_grid();
    press(w, &[Key::Control, Key::Home]);
    assert_eq!(w.get_address(), "A1");
    if (row, col) != (0, 0) {
        assert!(w.invoke_navigate(row, col, false));
    }
}

/// The arrows to the column before and to the next one, as they point on the screen.
fn sides(rtl: bool) -> (Key, Key) {
    if rtl {
        (Key::RightArrow, Key::LeftArrow)
    } else {
        (Key::LeftArrow, Key::RightArrow)
    }
}

/// The middle of a cell in the window.
fn middle(w: &JadawelEditor, row: i32, col: i32) -> LogicalPosition {
    go(w, row, col);
    LogicalPosition::new(
        w.get_grid_x() + w.get_cell_x() + w.get_cell_width() / 2.,
        w.get_grid_y() + w.get_cell_y() + w.get_cell_height() / 2.,
    )
}

fn down(w: &JadawelEditor, position: LogicalPosition) {
    let button = PointerEventButton::Left;
    let window = w.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
}

fn up(w: &JadawelEditor, position: LogicalPosition) {
    let button = PointerEventButton::Left;
    let window = w.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

fn click(w: &JadawelEditor, position: LogicalPosition) {
    // Far enough from the last one to not be a double click.
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    down(w, position);
    up(w, position);
}

#[test]
fn an_arrow_after_typing_goes_to_the_next_cell() {
    i_slint_backend_testing::init_no_event_loop();
    for rtl in [false, true] {
        let w = window(numbers(rtl), rtl, 1.);
        let (before, after) = sides(rtl);
        for (key, to) in [
            (Key::DownArrow, "D7"),
            (Key::UpArrow, "D5"),
            (before, "C6"),
            (after, "E6"),
        ] {
            for text in ["7", "مرحبا"] {
                go(&w, 5, 3);
                write(&w, text);
                assert_eq!(w.get_mode_name(), ["Enter", "إدخال"][usize::from(rtl)]);
                press(&w, &[key]);
                assert_eq!(w.get_address(), to, "{text}, rtl: {rtl}");
                assert!(!w.get_inline_edit());
                assert_eq!(w.get_mode_name(), "");
                go(&w, 5, 3);
                assert_eq!(w.get_draft(), text);
            }
        }
        // A finished formula too. To the edge of the data with Ctrl.
        go(&w, 5, 1);
        write(&w, "=A1");
        press(&w, &[Key::Control, Key::UpArrow]);
        assert_eq!(w.get_address(), "B4");
        go(&w, 5, 1);
        assert_eq!(w.get_draft(), "=A1");
        assert_eq!(w.get_display_value(), "1");
        assert!(w.invoke_action(A::Undo, 0));
        go(&w, 5, 1);
        assert_eq!(w.get_draft(), "");
    }
}

#[test]
fn an_arrow_does_not_store_an_unfinished_formula() {
    let w = editor(numbers(false), false);
    let texts = [
        "=\"hello ",
        "=Prices!",
        "='ورقة'!",
        "=T[",
        "=SUM(A1",
        "=A1+B1)",
    ];
    for text in texts {
        for key in [
            Key::LeftArrow,
            Key::RightArrow,
            Key::UpArrow,
            Key::DownArrow,
        ] {
            for chosen in [false, true] {
                go(&w, 5, 3);
                write(&w, text);
                if chosen {
                    press(&w, &[Key::F2]);
                    press(&w, &[Key::F2]);
                    assert_eq!(w.get_mode_name(), "Enter");
                }
                press(&w, &[key]);
                assert_eq!(w.get_address(), "D6", "{text}");
                assert_eq!(w.get_draft(), text);
                assert!(w.get_inline_edit());
                if matches!(key, Key::UpArrow | Key::DownArrow) {
                    write(&w, "x");
                    assert_eq!(w.get_draft(), format!("{text}x"), "the caret stays");
                }
                press(&w, &[Key::Escape]);
                assert_eq!(w.get_draft(), "", "nothing is stored");
            }
        }
    }
    // Once it is finished, an arrow leaves the cell.
    go(&w, 5, 3);
    write(&w, "=SUM(A1");
    press(&w, &[Key::LeftArrow]);
    press(&w, &[Key::RightArrow]);
    write(&w, ")");
    press(&w, &[Key::DownArrow]);
    assert_eq!(w.get_address(), "D7");
    go(&w, 5, 3);
    assert_eq!(w.get_draft(), "=SUM(A1)");
    // Shift keeps a finished text and selects from there.
    go(&w, 5, 3);
    write(&w, "7");
    press(&w, &[Key::Shift, Key::DownArrow]);
    assert!(!w.get_inline_edit());
    assert_eq!(w.get_address(), "D7");
    go(&w, 5, 3);
    assert_eq!(w.get_draft(), "7");
}

/// It stays open with the caret where something is missing, and says what.
#[test]
fn an_unfinished_formula_is_not_stored() {
    i_slint_backend_testing::init_no_event_loop();
    for rtl in [false, true] {
        let w = window(numbers(rtl), rtl, 1.);
        let b3 = middle(&w, 2, 1);
        let is_open = |text: &str| {
            assert_eq!((w.get_address(), w.get_draft()), ("D6".into(), text.into()));
        };
        for (text, english, arabic, rest, whole) in [
            (
                "=\"hello ",
                "a \" at the end",
                "علامة \"",
                "\"",
                "=\"hello \"",
            ),
            (
                "='ورقة!A1",
                "a ' at the end",
                "علامة '",
                "'!A1",
                "='ورقة!A1'!A1",
            ),
            ("=ورقة!", "a cell after", "خلية بعد اسم", "A1", "=ورقة!A1"),
            (
                "=SUM(A1+)",
                "a cell or a number",
                "خلية أو رقم",
                "B1",
                "=SUM(A1+B1)",
            ),
        ] {
            let message = if rtl { arabic } else { english };
            for key in [Key::Return, Key::Tab] {
                go(&w, 5, 3);
                write(&w, text);
                press(&w, &[key]);
                is_open(text);
                assert!(w.get_inline_edit());
                let said = w.get_message();
                assert!(said.contains(message), "{text}: {said}");
                press(&w, &[Key::Escape]);
                assert_eq!(w.get_draft(), "", "nothing is stored");
                w.set_message("".into());
            }
            // Typing goes on at the caret.
            go(&w, 5, 3);
            write(&w, text);
            press(&w, &[Key::Return]);
            write(&w, rest);
            assert_eq!(w.get_draft(), whole);
            press(&w, &[Key::Escape]);
        }

        // A click where no cell can stand, and what stores the text first.
        go(&w, 5, 3);
        write(&w, "=A1+B1)");
        click(&w, b3);
        is_open("=A1+B1)");
        assert!(!w.invoke_action(A::Save, 0));
        is_open("=A1+B1)");
        assert!(!w.invoke_action(A::Commit, 0));
        is_open("=A1+B1)");
        assert_ne!(w.get_message(), "");
        // The caret is before the bracket that is too much.
        press(&w, &[Key::Delete]);
        press(&w, &[Key::Return]);
        go(&w, 5, 3);
        assert_eq!(w.get_draft(), "=A1+B1");
        press(&w, &[Key::Delete]);

        // In the formula bar.
        w.invoke_focus_formula();
        write(&w, "=SUM(A1+)");
        press(&w, &[Key::Return]);
        is_open("=SUM(A1+)");
        write(&w, "2");
        press(&w, &[Key::Return]);
        go(&w, 5, 3);
        assert_eq!(w.get_draft(), "=SUM(A1+2)");

        // Brackets at the end are added.
        write(&w, "=ROUND(SUM(A1:A4");
        press(&w, &[Key::Return]);
        go(&w, 5, 3);
        assert_eq!(w.get_draft(), "=ROUND(SUM(A1:A4))");

        // Not after a comma: an empty value would count as a zero.
        write(&w, "=AVERAGE(A1:A4,");
        press(&w, &[Key::Return]);
        is_open("=AVERAGE(A1:A4,");
        write(&w, "B1");
        press(&w, &[Key::Return]);
        go(&w, 5, 3);
        assert_eq!(w.get_draft(), "=AVERAGE(A1:A4,B1)");

        // What Jadawel does not know is whole, and stored.
        write(&w, "=NEW.FUNCTION(A1)");
        press(&w, &[Key::Return]);
        go(&w, 5, 3);
        assert_eq!(w.get_draft(), "=NEW.FUNCTION(A1)");
    }
    // In a cell for text it is a text.
    let mut session = numbers(false);
    let patch = StylePatch {
        num_fmt_code: Some(Some("@".into())),
        ..Default::default()
    };
    session.set_range_style(0, 5, 3, 5, 3, &patch).unwrap();
    let w = window(session, false, 1.);
    go(&w, 5, 3);
    write(&w, "=A1+");
    press(&w, &[Key::Return]);
    go(&w, 5, 3);
    assert_eq!(w.get_display_value(), "=A1+");
}

#[test]
fn closing_the_window_asks_about_an_unfinished_formula() {
    i_slint_backend_testing::init_no_event_loop();
    for in_formula_bar in [false, true] {
        for refused in [false, true] {
            let w = window(EditSession::new_blank(false), false, 1.);
            if in_formula_bar {
                w.invoke_focus_formula();
            }
            // The window learns where the text is typed.
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(20));
            write(&w, "=SUM(A2+)");
            if refused {
                press(&w, &[Key::Return]);
                assert_ne!(w.get_message(), "");
            }
            let close = || w.window().dispatch_event(WindowEvent::CloseRequested);
            close();
            assert_eq!(w.get_dialog(), "discard");
            assert!(w.window().is_visible());
            assert_eq!(w.get_draft(), "=SUM(A2+)");
            // Esc goes back to the text, and the next one leaves the cell.
            press(&w, &[Key::Escape]);
            assert_eq!(
                (w.get_dialog(), w.get_draft()),
                ("".into(), "=SUM(A2+)".into())
            );
            assert_eq!(w.get_formula_has_focus(), in_formula_bar);
            press(&w, &[Key::Escape]);
            assert_eq!(w.get_draft(), "");
            assert!(!w.get_inline_edit() && !w.get_pending_edit() && !w.get_dirty());
            // Nothing is left to ask about.
            close();
            assert_eq!(w.get_dialog(), "");
            assert!(!w.window().is_visible());
        }
    }
}

#[test]
fn a_refused_command_keeps_the_keyboard_in_the_formula() {
    i_slint_backend_testing::init_no_event_loop();
    for in_formula_bar in [false, true] {
        let w = window(numbers(false), false, 1.);
        let header = LogicalPosition::new(w.get_grid_x() + 130., w.get_grid_y() + 8.);
        let rows = LogicalPosition::new(w.get_grid_x() + 8., middle(&w, 2, 1).y);
        let b3 = middle(&w, 2, 1);
        for command in 0..8 {
            go(&w, 5, 3);
            if in_formula_bar {
                w.invoke_focus_formula();
                // The window learns where the text is typed.
                i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(20));
            }
            write(&w, "=SUM(A1+)");
            match command {
                0 => {
                    w.set_can_replace(true);
                    w.invoke_quick_save(false);
                }
                1 => {
                    w.set_can_replace(false);
                    w.invoke_quick_save(false);
                }
                2 => click(&w, header),
                3 => click(&w, rows),
                4 => click(&w, b3),
                // Bold, a copy, and a change of the theme from the command search.
                5 => w.invoke_run_command(4),
                6 => w.invoke_run_command(41),
                _ => w.invoke_run_command(30),
            }
            assert_eq!(w.get_dialog(), "", "{command}");
            assert_eq!(w.get_formula_has_focus(), in_formula_bar, "{command}");
            // A change of the theme leaves the caret at the end.
            let whole = if command == 7 {
                "=SUM(A1+)2"
            } else {
                "=SUM(A1+2)"
            };
            write(&w, "2");
            assert_eq!(w.get_draft(), whole, "{command}");
            press(&w, &[Key::Escape]);
            assert_eq!((w.get_address(), w.get_draft()), ("D6".into(), "".into()));
        }
    }
}

#[test]
fn a_refused_formula_calls_the_update_off_and_gets_the_keyboard() {
    let w = editor(numbers(false), false);
    go(&w, 5, 3);
    write(&w, "=SUM(A1+)");
    // As the updater does it.
    let answers = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let (told, weak) = (answers.clone(), w.as_weak());
    w.on_update_answer(move |agreed| {
        told.borrow_mut().push(agreed);
        weak.unwrap().invoke_ask_update(false);
    });
    w.invoke_ask_update(true);
    write(&w, "7");
    assert_eq!(w.get_draft(), "=SUM(A1+)", "the question has the keyboard");
    // Nothing can be saved before the formula is finished. It is not asked again and
    // again: the window says why, and goes back to the formula.
    press(&w, &[Key::Return]);
    assert_eq!(answers.take(), [false]);
    assert!(w.get_dialog().is_empty() && !w.get_unsaved_open() && !w.get_update_asking());
    assert_ne!(w.get_message(), "");
    write(&w, "2");
    assert_eq!(w.get_draft(), "=SUM(A1+2)");
}

#[test]
fn the_question_repeats_no_old_message() {
    i_slint_backend_testing::init_no_event_loop();
    for (other, refused) in [(true, false), (true, true), (false, true)] {
        let w = window(EditSession::new_blank(false), false, 1.);
        if other {
            write(&w, "5");
            press(&w, &[Key::Return]);
        }
        assert_eq!(w.get_dirty(), other);
        write(&w, "=A1+");
        if refused {
            press(&w, &[Key::Return]);
        }
        w.window().dispatch_event(WindowEvent::CloseRequested);
        assert_eq!(
            (w.get_dialog(), w.get_message()),
            ("discard".into(), "".into())
        );
        assert!(w.get_unsaved_open());
    }
}

#[test]
fn arrows_keep_literal_equals_in_text_cells_and_table_headers() {
    i_slint_backend_testing::init_no_event_loop();
    for rtl in [false, true] {
        let mut session = numbers(rtl);
        session
            .create_table(0, 0, 0, 3, 1, TableCreateOptions::default())
            .unwrap();
        let patch = StylePatch {
            num_fmt_code: Some(Some("@".into())),
            ..Default::default()
        };
        session.set_range_style(0, 5, 3, 5, 3, &patch).unwrap();
        let w = window(session, !rtl, 1.);
        for (row, col, text, next) in [(0, 0, "=A1+", "B1"), (5, 3, "='ورقة'!", "E6")] {
            go(&w, row, col);
            write(&w, text);
            press(&w, &[sides(rtl).1]);
            assert_eq!(w.get_address(), next);
            assert_eq!(w.get_pointed(), "");
            go(&w, row, col);
            assert_eq!(w.get_display_value(), text);
        }
    }
}

#[test]
fn a_table_header_is_a_text() {
    let mut session = numbers(false);
    session
        .create_table(0, 0, 0, 3, 1, TableCreateOptions::default())
        .unwrap();
    let w = editor(session, false);
    write(&w, "=A1+");
    press(&w, &[Key::Return]);
    assert_eq!((w.get_address(), w.get_message()), ("A2".into(), "".into()));
    go(&w, 0, 0);
    assert_eq!(w.get_display_value(), "=A1+");
}

/// Commands that store the text first wait, and Esc leaves the cell.
#[test]
fn a_search_does_not_disturb_an_unfinished_formula() {
    let w = editor(numbers(false), false);
    go(&w, 5, 3);
    // It does not open before the formula is finished.
    write(&w, "=SUM(A1+)");
    w.invoke_open_find();
    assert!(!w.get_find_open());
    assert_eq!(w.get_draft(), "=SUM(A1+)");
    press(&w, &[Key::Escape]);
    assert_eq!((w.get_address(), w.get_draft()), ("D6".into(), "".into()));
}

#[test]
fn f2_switches_between_the_text_and_the_cells() {
    let w = editor(numbers(false), false);
    // The cell is opened to be changed.
    go(&w, 1, 1);
    press(&w, &[Key::F2]);
    assert_eq!(w.get_mode_name(), "Edit");
    press(&w, &[Key::LeftArrow]);
    write(&w, "5");
    assert_eq!(
        (w.get_address(), w.get_draft()),
        ("B2".into(), "250".into())
    );
    // Down does not leave the text either.
    press(&w, &[Key::DownArrow]);
    assert!(w.get_inline_edit());
    // The caret stays between the 5 and the 0.
    press(&w, &[Key::UpArrow]);
    write(&w, "1");
    assert_eq!(w.get_draft(), "2510");
    press(&w, &[Key::Backspace]);
    press(&w, &[Key::F2]);
    assert_eq!(w.get_mode_name(), "Enter");
    press(&w, &[Key::LeftArrow]);
    assert_eq!(w.get_address(), "A2");
    go(&w, 1, 1);
    assert_eq!(w.get_draft(), "250");

    // Typed over, and then changed.
    write(&w, "78");
    press(&w, &[Key::F2]);
    press(&w, &[Key::LeftArrow]);
    write(&w, "0");
    assert_eq!(w.get_draft(), "708");
    press(&w, &[Key::F2]);
    // Wherever the caret is.
    press(&w, &[Key::RightArrow]);
    assert_eq!(w.get_address(), "C2");

    // In a formula, F2 goes from the cells to the text and back.
    go(&w, 5, 3);
    write(&w, "=");
    press(&w, &[Key::UpArrow]);
    assert_eq!(w.get_mode_name(), "Point");
    press(&w, &[Key::F2]);
    assert_eq!(
        (w.get_mode_name(), w.get_pointed()),
        ("Edit".into(), "".into())
    );
    press(&w, &[Key::LeftArrow]);
    write(&w, "1");
    assert_eq!(w.get_draft(), "=D15");
    // Not End, which is not for the text on a Mac.
    press(&w, &[Key::RightArrow]);
    write(&w, "+");
    press(&w, &[Key::F2]);
    press(&w, &[Key::DownArrow]);
    assert_eq!(w.get_draft(), "=D15+D7");
    press(&w, &[Key::Escape]);
    assert_eq!((w.get_draft(), w.get_mode_name()), ("".into(), "".into()));

    // The formula bar starts with the text.
    go(&w, 5, 1);
    w.invoke_focus_formula();
    slint::platform::update_timers_and_animations();
    write(&w, "=");
    assert_eq!(w.get_mode_name(), "Edit");
    press(&w, &[Key::UpArrow]);
    assert_eq!(w.get_draft(), "=");
    press(&w, &[Key::F2]);
    press(&w, &[Key::Control, Key::UpArrow]);
    write(&w, "*2");
    press(&w, &[Key::Return]);
    go(&w, 5, 1);
    assert_eq!(w.get_draft(), "=B4*2");
    assert_eq!(w.get_display_value(), "80");
}

#[test]
fn a_screen_reader_is_told_the_picked_cells() {
    i_slint_backend_testing::init_no_event_loop();
    if !jadawel_slint::ui_has_debug_info() {
        assert!(std::env::var_os("CI").is_none());
        return;
    }
    for (rtl, text) in [(false, "Cells picked: B5"), (true, "الخلايا المختارة: B5")]
    {
        let w = window(numbers(rtl), rtl, 1.);
        let said = |text: &str| {
            ElementHandle::find_by_accessible_label(&w, text)
                .filter(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite))
                .count()
        };
        let empty = said("");
        go(&w, 5, 1);
        write(&w, "=");
        let enter = if rtl { "إدخال" } else { "Enter" };
        assert_eq!(said(enter), 1);
        press(&w, &[Key::F2]);
        assert_eq!(said(if rtl { "تحرير" } else { "Edit" }), 1);
        press(&w, &[Key::F2]);
        press(&w, &[Key::UpArrow]);
        assert_eq!(
            said(if rtl {
                "اختيار خلايا"
            } else {
                "Point"
            }),
            1
        );
        assert_eq!((said(text), said("")), (1, empty));
        // The end of the picking is not said as an empty text.
        write(&w, "+");
        assert_eq!((said(text), said("")), (0, empty));
        assert_eq!(said(enter), 1);
        press(&w, &[Key::Escape]);
        assert_eq!((said(enter), said("")), (0, empty));
    }
}

#[test]
fn arrows_pick_the_cells_of_a_formula() {
    i_slint_backend_testing::init_no_event_loop();
    for rtl in [false, true] {
        let w = window(numbers(rtl), rtl, 1.);
        let (before, after) = sides(rtl);
        go(&w, 5, 1);
        write(&w, "=SUM(");
        assert_eq!(w.get_pointed(), "");
        press(&w, &[Key::UpArrow]);
        assert_eq!(w.get_draft(), "=SUM(B5");
        assert_eq!(w.get_pointed(), "B5");
        assert_eq!(
            w.get_mode_name(),
            ["Point", "اختيار خلايا"][usize::from(rtl)]
        );
        // The cell that is typed stays where it is.
        assert_eq!(w.get_address(), "B6");
        press(&w, &[Key::Control, Key::UpArrow]);
        assert_eq!(w.get_draft(), "=SUM(B4");
        press(&w, &[Key::Control, Key::Shift, Key::UpArrow]);
        assert_eq!(w.get_draft(), "=SUM(B1:B4");
        press(&w, &[Key::Shift, before]);
        assert_eq!(w.get_draft(), "=SUM(A1:B4");
        press(&w, &[Key::Shift, after]);
        write(&w, ")");
        assert_eq!(
            (w.get_draft(), w.get_pointed()),
            ("=SUM(B1:B4)".into(), "".into())
        );
        assert_eq!(w.get_address(), "B6");
        press(&w, &[Key::Return]);
        go(&w, 5, 1);
        assert_eq!(w.get_draft(), "=SUM(B1:B4)");
        assert_eq!(w.get_display_value(), "100");

        // An operator keeps the cell, and the next one starts at the cell that is typed.
        go(&w, 0, 2);
        write(&w, "=");
        // Nothing is above the first row.
        press(&w, &[Key::UpArrow]);
        assert_eq!((w.get_draft(), w.get_address()), ("=".into(), "C1".into()));
        press(&w, &[before]);
        press(&w, &[before]);
        press(&w, &[before]);
        assert_eq!(w.get_draft(), "=A1");
        write(&w, "+");
        press(&w, &[before]);
        assert_eq!(w.get_draft(), "=A1+B1");
        press(&w, &[Key::Return]);
        go(&w, 0, 2);
        assert_eq!(w.get_display_value(), "11");
        assert!(w.invoke_action(A::Undo, 0));
        go(&w, 0, 2);
        assert_eq!(w.get_draft(), "");

        // After the name of an Arabic sheet, and in Arabic text there are no cells.
        go(&w, 1, 2);
        write(&w, "='ورقة'!A1+");
        press(&w, &[before]);
        write(&w, "*2");
        assert_eq!(w.get_draft(), "='ورقة'!A1+B2*2");
        press(&w, &[Key::Return]);
        go(&w, 1, 2);
        assert_eq!(w.get_display_value(), "45");
        go(&w, 2, 2);
        write(&w, "=\"و+");
        press(&w, &[before]);
        assert_eq!(w.get_draft(), "=\"و+");

        // Esc leaves the cell as it was.
        press(&w, &[Key::Escape]);
        go(&w, 1, 2);
        write(&w, "=");
        press(&w, &[Key::DownArrow]);
        press(&w, &[Key::Escape]);
        assert_eq!((w.get_address(), w.get_pointed()), ("C2".into(), "".into()));
        assert_eq!(w.get_draft(), "='ورقة'!A1+B2*2");
    }
}

#[test]
fn hidden_filtered_and_merged_cells() {
    let mut session = numbers(false);
    session.hide_rows(0, 1..=2).unwrap();
    session.hide_cols(0, 1..=1).unwrap();
    session.merge_cells(0, 5, 4, 6, 5).unwrap(); // E6:F7
    let w = editor(session, false);
    go(&w, 3, 2);
    write(&w, "=");
    press(&w, &[Key::UpArrow]);
    assert_eq!(w.get_draft(), "=C1");
    write(&w, "+");
    press(&w, &[Key::LeftArrow]);
    assert_eq!(w.get_draft(), "=C1+A4");
    press(&w, &[Key::Escape]);

    // A merged cell is one cell, whatever part of it is clicked.
    let below = middle(&w, 7, 5);
    go(&w, 4, 4);
    write(&w, "=");
    press(&w, &[Key::DownArrow]);
    assert_eq!(w.get_draft(), "=E6");
    press(&w, &[Key::DownArrow]);
    assert_eq!(w.get_draft(), "=E8");
    click(&w, LogicalPosition::new(below.x, below.y - 20.));
    assert_eq!(w.get_draft(), "=E6");
    press(&w, &[Key::Shift, Key::DownArrow]);
    assert_eq!(w.get_draft(), "=E6:F8");
    press(&w, &[Key::Escape]);

    let mut session = numbers(false);
    let area = MergedRange::clamped(0, 0, 3, 1);
    let values = ["2".to_owned(), "4".to_owned()].into();
    session.filter_values(0, area, 0, values).unwrap();
    let w = window(session, false, 1.);
    go(&w, 3, 2);
    write(&w, "=");
    press(&w, &[Key::UpArrow]);
    assert_eq!(w.get_draft(), "=C2");
}

#[test]
fn the_mouse_picks_cells_too() {
    i_slint_backend_testing::init_no_event_loop();
    for rtl in [false, true] {
        let w = window(numbers(rtl), rtl, 1.);
        let [a1, b2, b3, b4] = [(0, 0), (1, 1), (2, 1), (3, 1)].map(|(r, c)| middle(&w, r, c));
        let header = |cell: LogicalPosition| LogicalPosition::new(cell.x, w.get_grid_y() + 4.);
        let aside = if rtl { w.get_grid_width() - 4. } else { 4. };
        let row = |cell: LogicalPosition| LogicalPosition::new(w.get_grid_x() + aside, cell.y);
        go(&w, 0, 2);
        write(&w, "=SUM(");
        click(&w, b2);
        assert_eq!(w.get_draft(), "=SUM(B2");
        // The next click is instead of it, and dragging makes an area.
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
        down(&w, a1);
        up(&w, b3);
        assert_eq!(w.get_draft(), "=SUM(A1:B3");
        assert_eq!(w.get_pointed(), "A1:B3");
        assert_eq!(w.get_address(), "C1");
        let held = |is_down: bool| {
            let text = Key::Shift.into();
            w.window().dispatch_event(if is_down {
                WindowEvent::KeyPressed { text }
            } else {
                WindowEvent::KeyReleased { text }
            });
        };
        held(true);
        click(&w, b4);
        held(false);
        assert_eq!(w.get_draft(), "=SUM(A1:B4");
        // Whole rows and columns by their headers.
        click(&w, row(b2));
        assert_eq!(w.get_draft(), "=SUM(2:2");
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
        down(&w, header(a1));
        assert_eq!(w.get_draft(), "=SUM(A:A");
        up(&w, header(b2));
        assert_eq!(w.get_draft(), "=SUM(A:B");
        write(&w, ")");
        press(&w, &[Key::Return]);
        go(&w, 0, 2);
        assert_eq!(w.get_draft(), "=SUM(A:B)");
        assert_eq!(w.get_display_value(), "110");

        // Where no cell can stand, a click keeps what was typed and goes there.
        go(&w, 1, 2);
        write(&w, "=B1");
        click(&w, b3);
        assert_eq!(w.get_address(), "B3");
        go(&w, 1, 2);
        assert_eq!(
            (w.get_draft(), w.get_display_value()),
            ("=B1".into(), "10".into())
        );

        // A double click opens a cell, and picks one in a formula.
        click(&w, b4);
        down(&w, b4);
        up(&w, b4);
        assert!(w.get_inline_edit());
        assert_eq!(w.get_mode_name(), ["Edit", "تحرير"][usize::from(rtl)]);
        press(&w, &[Key::Escape]);
        go(&w, 2, 2);
        write(&w, "=");
        click(&w, b4);
        down(&w, b4);
        up(&w, b4);
        assert_eq!(w.get_draft(), "=B4");
        press(&w, &[Key::Escape]);
        assert_eq!((w.get_address(), w.get_draft()), ("C3".into(), "".into()));
    }
}

/// `=SUM(` in B6 and three cells of the second sheet.
fn other_sheet(w: &JadawelEditor, rtl: bool) {
    go(w, 5, 1);
    write(w, "=SUM(");
    press(w, &[Key::Control, Key::PageDown]);
    assert_eq!(w.get_sheet_name(), "ورقة");
    press(w, &[Key::DownArrow]);
    press(w, &[Key::Shift, Key::DownArrow]);
    press(w, &[Key::Shift, sides(rtl).1]);
    assert_eq!(w.get_draft(), "=SUM('ورقة'!A2:B3");
}

#[test]
fn cells_of_another_sheet_are_picked() {
    i_slint_backend_testing::init_no_event_loop();
    // The second sheet goes the other way.
    for (rtl, second_rtl) in [(false, true), (true, false), (true, true)] {
        let mut session = numbers(rtl);
        session.set_sheet_rtl(1, second_rtl).unwrap();
        let w = window(session, rtl, 1.);
        other_sheet(&w, second_rtl);
        assert_eq!(w.get_sheet_rtl(), second_rtl);
        assert_eq!(w.get_pointed(), "'ورقة'!A2:B3");
        // The cell of the formula has not changed.
        assert_eq!(w.get_address(), "B6");
        assert!(w.get_home_cell().contains("!B6"));
        assert!(!w.get_inline_edit());
        // The next ones take their place, and an operator keeps them.
        press(&w, &[Key::Control, Key::UpArrow]);
        assert_eq!(w.get_draft(), "=SUM('ورقة'!B1");
        write(&w, ",");
        // Back on the first sheet, cells have no name of a sheet.
        press(&w, &[Key::Control, Key::PageUp]);
        assert_eq!(w.get_home_cell(), "");
        press(&w, &[Key::UpArrow]);
        press(&w, &[Key::UpArrow]);
        assert_eq!(w.get_draft(), "=SUM('ورقة'!B1,B4");
        write(&w, ")+");
        press(&w, &[Key::Control, Key::PageDown]);
        press(&w, &[Key::DownArrow]);
        press(&w, &[Key::UpArrow]);
        assert_eq!(w.get_draft(), "=SUM('ورقة'!B1,B4)+'ورقة'!A1");
        press(&w, &[Key::Return]);
        // It is stored where it began, and the selection goes on from there.
        assert_eq!((w.get_active_sheet(), w.get_address()), (0, "B7".into()));
        assert_eq!(w.get_home_cell(), "");
        go(&w, 5, 1);
        assert_eq!(w.get_draft(), "=SUM('ورقة'!B1,B4)+'ورقة'!A1");
        assert_eq!(w.get_display_value(), "45");
        assert!(w.invoke_action(A::Undo, 0));
        go(&w, 5, 1);
        assert_eq!(w.get_draft(), "");

        // Esc drops the formula and goes back too.
        other_sheet(&w, second_rtl);
        press(&w, &[Key::Escape]);
        assert_eq!((w.get_active_sheet(), w.get_address()), (0, "B6".into()));
        assert_eq!((w.get_draft(), w.get_home_cell()), ("".into(), "".into()));
        // Nothing was written on the other sheet.
        assert!(w.invoke_action(A::SelectSheet, 1));
        assert_eq!((w.get_address(), w.get_draft()), ("A1".into(), "5".into()));
        assert!(w.invoke_navigate(1, 0, false));
        assert_eq!(w.get_draft(), "");
    }
}

#[test]
fn dragging_on_a_third_sheet_replaces_the_previous_pick() {
    i_slint_backend_testing::init_no_event_loop();
    for rtl in [false, true] {
        let mut session = numbers(rtl);
        session.add_sheet("My Sheet", rtl).unwrap();
        let w = window(session, rtl, 1.);
        // Start below the SUM help card, which takes pointer events over the top rows.
        let b12 = middle(&w, 11, 1);
        let c14 = middle(&w, 13, 2);
        other_sheet(&w, rtl);
        press(&w, &[Key::Control, Key::PageDown]);
        assert_eq!(w.get_sheet_name(), "My Sheet");
        assert_eq!(
            w.get_pick_note(),
            if rtl {
                "الخلايا المختارة: 'ورقة'!A2:B3"
            } else {
                "Cells picked: 'ورقة'!A2:B3"
            }
        );
        down(&w, b12);
        assert_eq!(w.get_draft(), "=SUM('My Sheet'!B12");
        up(&w, c14);
        assert_eq!(w.get_draft(), "=SUM('My Sheet'!B12:C14");
        assert_eq!(w.get_pointed(), "'My Sheet'!B12:C14");
        assert!(w.get_home_cell().contains("!B6"));
        if jadawel_slint::ui_has_debug_info() {
            let note = w.get_pick_note();
            assert!(note.ends_with("'My Sheet'!B12:C14"));
            assert!(ElementHandle::find_by_accessible_label(&w, note.as_str())
                .any(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite)));
        }
        write(&w, "+");
        assert_eq!(w.get_pick_note(), "");
        press(&w, &[Key::Control, Key::PageUp]);
        press(&w, &[Key::DownArrow]);
        assert_eq!(w.get_draft(), "=SUM('My Sheet'!B12:C14+'ورقة'!A2");
        press(&w, &[Key::Escape]);
        assert_eq!((w.get_active_sheet(), w.get_address()), (0, "B6".into()));
        assert_eq!(w.get_pick_note(), "");
    }
}

#[test]
fn visiting_another_sheet_names_a_local_pick_only_in_the_ui() {
    let w = editor(numbers(false), false);
    let origin = w.get_sheet_name();
    go(&w, 5, 1);
    write(&w, "=");
    press(&w, &[Key::UpArrow]);
    press(&w, &[Key::Control, Key::PageDown]);
    assert_eq!(w.get_pick_note(), format!("Cells picked: {origin}!B5"));
    assert_eq!(w.get_draft(), "=B5");
    press(&w, &[Key::Control, Key::PageUp]);
    assert_eq!(w.get_pick_note(), "Cells picked: B5");
    assert_eq!(w.get_draft(), "=B5");
    press(&w, &[Key::Escape]);
}

#[test]
fn a_sheet_visit_preserves_the_text_to_replace() {
    let w = editor(numbers(false), false);
    let b2 = middle(&w, 1, 1);
    go(&w, 5, 1);
    write(&w, "=1+9");
    press(&w, &[Key::F2]);
    press(&w, &[Key::Shift, Key::LeftArrow]);
    press(&w, &[Key::Control, Key::PageDown]);
    assert_eq!(w.get_sheet_name(), "ورقة");
    click(&w, b2);
    assert_eq!(w.get_draft(), "=1+'ورقة'!B2");
    press(&w, &[Key::Escape]);
    assert_eq!(w.get_draft(), "");
}

#[test]
fn a_formula_from_another_sheet_is_stored_in_its_cell() {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let sheets = r#"<sheet name="Data"/><sheet name="ورقة"/><sheet name="Away" state="hidden"/><sheet name="Bob's"/>"#;
    zip.start_file("xl/workbook.xml", options).unwrap();
    let book = format!("<workbook><sheets>{sheets}</sheets></workbook>");
    zip.write_all(book.as_bytes()).unwrap();
    for i in 1..=4 {
        let name = format!("xl/worksheets/sheet{i}.xml");
        zip.start_file(name, options).unwrap();
        zip.write_all(b"<worksheet><sheetData/></worksheet>")
            .unwrap();
    }
    let data = zip.finish().unwrap().into_inner();
    let session = EditSession::open(&data, Some("sheets.xlsx"), &Default::default()).unwrap();
    let w = editor(session, false);
    // Hidden sheets are passed over.
    go(&w, 2, 2);
    write(&w, "=");
    press(&w, &[Key::Control, Key::PageDown]);
    press(&w, &[Key::Control, Key::PageDown]);
    // There is no sheet after the last one.
    press(&w, &[Key::Control, Key::PageDown]);
    assert_eq!(w.get_sheet_name(), "Bob's");
    let b2 = LogicalPosition::new(w.get_grid_x() + 130., w.get_grid_y() + 50.);
    click(&w, b2);
    let picked = w.get_pointed();
    assert!(picked.starts_with("'Bob''s'!"), "{picked}");
    assert_eq!(w.get_draft(), format!("={picked}"));
    // A click where no cell can stand stores the formula in its own cell and goes there.
    write(&w, "+1");
    click(&w, b2);
    assert_eq!(w.get_sheet_name(), "Bob's");
    assert_eq!(w.get_draft(), "", "nothing is written here");
    assert!(picked.ends_with(w.get_address().as_str()));
    assert!(w.invoke_action(A::SelectSheet, 0));
    go(&w, 2, 2);
    assert_eq!(w.get_draft(), format!("={picked}+1"));

    // What cannot be stored stays open at its cell.
    go(&w, 3, 2);
    write(&w, "=");
    press(&w, &[Key::Control, Key::PageDown]);
    press(&w, &[Key::DownArrow]);
    // Longer than a formula can be.
    let long = format!("{}&\"{}\"", w.get_draft(), "x".repeat(8_200));
    w.set_draft(long.into());
    press(&w, &[Key::Return]);
    assert_ne!(w.get_message(), "");
    assert_eq!((w.get_active_sheet(), w.get_address()), (0, "C4".into()));
    assert!(w.get_draft().starts_with("='ورقة'!A2&"));
    press(&w, &[Key::Escape]);
    assert_eq!(w.get_draft(), "");

    // A finished formula is stored, and the sheet is only shown.
    write(&w, "=A1");
    press(&w, &[Key::Control, Key::PageDown]);
    assert_eq!(
        (w.get_sheet_name(), w.get_address()),
        ("ورقة".into(), "A1".into())
    );
    assert_eq!(w.get_home_cell(), "");
    assert!(w.invoke_action(A::SelectSheet, 0));
    go(&w, 3, 2);
    assert_eq!(w.get_draft(), "=A1");
}

/// `=` in B6, and B2 of the second sheet picked for it.
fn picks_elsewhere(w: &JadawelEditor) {
    go(w, 5, 1);
    write(w, "=");
    press(w, &[Key::Control, Key::PageDown]);
    press(w, &[Key::DownArrow]);
    press(w, &[Key::RightArrow]);
    assert_eq!(w.get_draft(), "='ورقة'!B2");
}

/// Its first sheet still has the formula.
fn has_formula(w: &JadawelEditor) {
    assert!(w.invoke_action(A::SelectSheet, 0));
    go(w, 5, 1);
    assert!(w.get_draft().starts_with('='), "{}", w.get_draft());
}

#[test]
fn rename_and_delete_are_for_the_sheet_that_is_shown() {
    i_slint_backend_testing::init_no_event_loop();
    let w = window(numbers(false), false, 1.);
    let first = w.get_sheet_name();
    picks_elsewhere(&w);
    w.invoke_open_dialog("rename".into(), w.get_sheet_name());
    assert_eq!(w.get_parameter(), "ورقة");
    w.set_parameter("Prices".into());
    w.invoke_confirm();
    assert_eq!((w.get_dialog(), w.get_message()), ("".into(), "".into()));
    assert_eq!(w.get_sheet_name(), "Prices");
    has_formula(&w);
    assert_eq!(w.get_sheet_name(), first);
    assert_eq!(w.get_draft(), "=Prices!B2");

    let w = window(numbers(false), false, 1.);
    picks_elsewhere(&w);
    w.invoke_open_dialog("delete".into(), "".into());
    assert_eq!(w.get_sheet_name(), "ورقة");
    w.invoke_confirm();
    assert_eq!(w.get_sheets().row_count(), 1);
    assert_eq!(w.get_sheet_name(), first);
    has_formula(&w);
}

#[test]
fn commands_are_for_the_sheet_that_is_shown() {
    i_slint_backend_testing::init_no_event_loop();
    let second = || {
        let w = window(numbers(false), false, 1.);
        picks_elsewhere(&w);
        w
    };
    // The picked cell is the selected one then.
    for (action, moved) in [
        (A::InsertRow, "='ورقة'!B3"),
        (A::InsertCol, "='ورقة'!C2"),
        (A::Freeze, "='ورقة'!B2"),
        (A::Direction, "='ورقة'!B2"),
        (A::Bold, "='ورقة'!B2"),
    ] {
        let w = second();
        assert!(w.invoke_action(action, 0), "{action:?}");
        assert_eq!((w.get_active_sheet(), w.get_address()), (1, "B2".into()));
        let state = |w: &JadawelEditor| (w.get_frozen(), w.get_sheet_rtl(), w.get_bold());
        let there = state(&w);
        has_formula(&w);
        assert_eq!(w.get_draft(), moved, "{action:?}");
        let here = state(&w);
        assert_eq!(here, (false, false, false), "{action:?}");
        let is_seen = matches!(action, A::Freeze | A::Direction | A::Bold);
        assert_eq!(there != here, is_seen, "{action:?}");
    }
    // The search looks there, too.
    let w = second();
    w.invoke_open_find();
    assert_eq!(w.get_active_sheet(), 1);
    // Enter still goes back.
    let w = second();
    press(&w, &[Key::Return]);
    assert_eq!((w.get_active_sheet(), w.get_address()), (0, "B7".into()));
}

#[test]
fn a_failed_command_shows_the_cell_it_was_for() {
    let w = editor(numbers(false), false);
    picks_elsewhere(&w);
    assert!(!w.invoke_action(A::Merge, 0)); // one cell cannot be merged
    assert_ne!(w.get_message(), "");
    assert_eq!((w.get_active_sheet(), w.get_address()), (1, "B2".into()));
    assert_eq!(w.get_draft(), "", "not the formula of B6");
    // What is typed now is for this cell.
    w.invoke_focus_grid();
    write(&w, "7");
    press(&w, &[Key::Return]);
    assert_eq!((w.get_active_sheet(), w.get_address()), (1, "B3".into()));
    has_formula(&w);
    assert_eq!(w.get_draft(), "='ورقة'!B2");
    assert_eq!(w.get_display_value(), "7");
}

#[test]
fn the_keyboard_works_after_a_refused_command() {
    let w = editor(EditSession::new_blank(false), false);
    go(&w, 5, 3);
    write(&w, "5");
    let keys: [SharedString; 3] = [Key::Control.into(), Key::Shift.into(), "l".into()];
    for text in keys.iter().cloned() {
        w.window().dispatch_event(WindowEvent::KeyPressed { text });
    }
    for text in keys.into_iter().rev() {
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
    assert_ne!(w.get_message(), "", "there is nothing to filter");
    assert_eq!(w.get_dialog(), "");
    press(&w, &[Key::DownArrow]);
    assert_eq!(w.get_address(), "D7");
    write(&w, "6");
    press(&w, &[Key::Return]);
    go(&w, 6, 3);
    assert_eq!(w.get_draft(), "6");
}

#[test]
fn the_picked_cells_stay_selected_on_their_sheet() {
    i_slint_backend_testing::init_no_event_loop();
    // After more typing, a command is still for them.
    let w = window(numbers(false), false, 1.);
    picks_elsewhere(&w);
    write(&w, "*2");
    assert!(w.invoke_action(A::InsertRow, 0));
    assert_eq!((w.get_active_sheet(), w.get_address()), (1, "B2".into()));
    has_formula(&w);
    assert_eq!(w.get_draft(), "='ورقة'!B3*2");

    // The next arrow goes on from there, and not from the first cell.
    let w = window(numbers(false), false, 1.);
    picks_elsewhere(&w);
    write(&w, "+");
    press(&w, &[Key::DownArrow]);
    assert_eq!(w.get_draft(), "='ورقة'!B2+'ورقة'!B3");
    // On its own sheet it starts at the cell that is typed.
    write(&w, "+");
    press(&w, &[Key::Control, Key::PageUp]);
    press(&w, &[Key::UpArrow]);
    assert_eq!(w.get_draft(), "='ورقة'!B2+'ورقة'!B3+B5");
}

#[test]
fn an_arrow_does_not_split_a_finished_term() {
    let w = editor(numbers(false), false);
    go(&w, 5, 3);
    // The arrow goes through the text, and what is not finished stays open.
    for (text, answer) in [("=SUM(-A1)", -1), ("=SUM( +A1", -3), ("=-A1", -1)] {
        write(&w, text);
        let at = if text.contains('(') { 5 } else { 1 };
        assert_eq!(
            w.invoke_point_key("up".into(), false, false, at, at),
            answer
        );
        assert_eq!(w.get_draft(), text);
        press(&w, &[Key::Escape]);
    }
}

#[test]
fn the_picked_cells_are_marked() {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    let pictures = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from);
    for rtl in [false, true] {
        let w = window(numbers(rtl), rtl, 2.);
        for dark in [false, true] {
            w.set_dark_theme(dark);
            go(&w, 5, 1);
            write(&w, "=SUM(");
            press(&w, &[Key::UpArrow]);
            press(&w, &[Key::Control, Key::UpArrow]);
            press(&w, &[Key::Control, Key::Shift, Key::UpArrow]);
            press(&w, &[Key::Shift, sides(rtl).0]);
            assert_eq!(w.get_draft(), "=SUM(A1:B4");
            let picture = w.window().take_snapshot().unwrap();
            let marked = |picture: &slint::SharedPixelBuffer<slint::Rgba8Pixel>| {
                let pixels = picture.as_slice().iter();
                pixels.filter(|p| (p.r, p.g, p.b) == (38, 134, 235)).count()
            };
            if let Some(dir) = &pictures {
                std::fs::create_dir_all(dir).unwrap();
                let size = (picture.width(), picture.height());
                let mut image = tiny_skia::Pixmap::new(size.0, size.1).unwrap();
                image.data_mut().copy_from_slice(picture.as_bytes());
                let language = ["en", "ar"][usize::from(rtl)];
                let page = ["light", "dark"][usize::from(dark)];
                let name = format!("point-mode-{language}-{page}-2x.png");
                image.save_png(dir.join(name)).unwrap();
                press(&w, &[Key::Escape]);
                other_sheet(&w, rtl);
                let picture = w.window().take_snapshot().unwrap();
                image.data_mut().copy_from_slice(picture.as_bytes());
                let name = format!("point-mode-sheet-{language}-{page}-2x.png");
                image.save_png(dir.join(name)).unwrap();
            }
            // Typing goes on, and the mark is gone.
            write(&w, ")");
            let plain = w.window().take_snapshot().unwrap();
            let (with, without) = (marked(&picture), marked(&plain));
            assert!(with > without + 200, "{with} and {without}");
            press(&w, &[Key::Escape]);
        }
    }
}
