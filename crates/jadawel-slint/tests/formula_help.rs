// SPDX-License-Identifier: MPL-2.0
//! The help while a formula is typed, the window with all functions, and AutoSum.
use i_slint_backend_testing::{AccessibleLiveness, AccessibleRole, ElementHandle};
use jadawel_core::{EditSession, TableCreateOptions};
use jadawel_slint::{bind_editor, EditAction as A, FormulaHelp, JadawelEditor};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};

/// 1 to 4 in A1:A4 and 10 to 40 in B1:B4, a name and a table.
fn numbers(rtl: bool) -> EditSession {
    let mut session = EditSession::new_blank(rtl);
    for row in 0..4 {
        for (col, times) in [(0, 1), (1, 10)] {
            let raw = ((row + 1) * times).to_string();
            session.set_cell_input(0, row, col, &raw).unwrap();
        }
    }
    let mut book = session.workbook().clone();
    let sheet = book.sheets[0].name.clone();
    let names = &mut book.defined_names;
    names.insert("Prices".into(), format!("'{sheet}'!$B$1:$B$4"));
    EditSession::from_workbook(book)
}

fn window(session: EditSession, rtl: bool) -> JadawelEditor {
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

/// The last key, with the others held.
fn press(w: &JadawelEditor, keys: &[SharedString]) {
    for text in keys.iter().cloned() {
        w.window().dispatch_event(WindowEvent::KeyPressed { text });
    }
    for text in keys.iter().rev().cloned() {
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
}

fn key(w: &JadawelEditor, key: Key) {
    press(w, &[key.into()]);
}

fn write(w: &JadawelEditor, text: &str) {
    for c in text.chars() {
        press(w, &[c.into()]);
    }
}

fn go(w: &JadawelEditor, row: i32, col: i32) {
    w.invoke_focus_grid();
    press(w, &[Key::Control.into(), Key::Home.into()]);
    if (row, col) != (0, 0) {
        assert!(w.invoke_navigate(row, col, false));
    }
}

fn offers(w: &JadawelEditor) -> Vec<String> {
    let offers = w.global::<FormulaHelp>().get_offers();
    offers.iter().map(|offer| offer.name.to_string()).collect()
}

/// The arguments in the card, with the current one in `<>`.
fn arguments(w: &JadawelEditor) -> String {
    let help = w.global::<FormulaHelp>();
    if help.get_called().is_empty() {
        return String::new();
    }
    let parts = help.get_parts();
    let text = |part: jadawel_slint::HelpPart| match part.current {
        true => format!("<{}>", part.text),
        false => part.text.into(),
    };
    parts.iter().map(text).collect()
}

fn button(w: &JadawelEditor, label: &str) -> LogicalPosition {
    let found = ElementHandle::find_by_accessible_label(w, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .find(|e| e.size().width > 0. && e.size().height > 0.);
    let found = found.unwrap_or_else(|| panic!("no button {label:?}"));
    let (at, size) = (found.absolute_position(), found.size());
    LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.)
}

fn click(w: &JadawelEditor, label: &str) {
    let position = button(w, label);
    let button = PointerEventButton::Left;
    let window = w.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

fn says(w: &JadawelEditor, text: &str) -> bool {
    ElementHandle::find_by_accessible_label(w, text)
        .any(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite))
}

#[test]
fn a_word_becomes_a_function_with_tab() {
    for rtl in [false, true] {
        let w = window(numbers(rtl), rtl);
        go(&w, 5, 1);
        write(&w, "=su");
        assert_eq!(offers(&w)[0], "SUM");
        key(&w, Key::Tab);
        assert_eq!(w.get_draft(), "=SUM(");
        assert!(w.get_inline_edit(), "Tab does not leave the cell then");
        // The arrows pick cells again, as after typing it.
        key(&w, Key::UpArrow);
        assert_eq!(w.get_draft(), "=SUM(B5");
        key(&w, Key::Escape);
        assert_eq!((w.get_address(), w.get_draft()), ("B6".into(), "".into()));

        // Down to the second one, which Enter takes.
        write(&w, "=su");
        let second = offers(&w)[1].clone();
        key(&w, Key::DownArrow);
        key(&w, Key::DownArrow);
        assert_eq!(w.get_address(), "B6", "the arrow is for the list");
        key(&w, Key::Return);
        assert_eq!(w.get_draft(), format!("={second}("));
        // Esc leaves the cell also when there is a list.
        write(&w, "su");
        assert!(!offers(&w).is_empty());
        key(&w, Key::Escape);
        assert!(!w.get_inline_edit());
        assert!(offers(&w).is_empty());
        assert_eq!(w.get_draft(), "");
    }
}

#[test]
fn enter_and_tab_store_what_is_finished() {
    let w = window(numbers(false), false);
    for (text, with, to) in [
        ("=A1", Key::Return, "D7"),
        ("=A1", Key::Tab, "E6"),
        ("=Prices", Key::Tab, "E6"),
        ("sum", Key::Tab, "E6"),
        ("=1+2", Key::Tab, "E6"),
    ] {
        go(&w, 5, 3);
        write(&w, text);
        assert!(offers(&w).is_empty(), "{text}");
        key(&w, with);
        assert_eq!(w.get_address(), to, "{text}");
        go(&w, 5, 3);
        assert_eq!(w.get_draft(), text);
    }
    // Enter stores the text as it is, as long as nothing was chosen.
    go(&w, 5, 3);
    write(&w, "=Pric");
    // The workbook name ranks ahead of matching financial functions.
    assert_eq!(&offers(&w)[..2], ["Prices", "PRICE"]);
    key(&w, Key::Tab);
    assert_eq!(w.get_draft(), "=Prices");
    key(&w, Key::Return);
    assert_eq!(w.get_address(), "D7");
}

#[test]
fn the_argument_at_the_caret_is_shown() {
    let w = window(numbers(false), false);
    go(&w, 5, 3);
    write(&w, "=IF(");
    let first = arguments(&w);
    assert!(first.starts_with("IF(<"), "{first}");
    write(&w, "A1>2,");
    let second = arguments(&w);
    assert_ne!(first, second);
    assert_eq!(second.matches('<').count(), 1);
    let name = w.global::<FormulaHelp>().get_argument();
    assert!(says(&w, &format!("IF: {name}")));
    // Of the function that is open there.
    write(&w, "SUM(A1:A2,B1");
    assert!(arguments(&w).starts_with("SUM("), "{}", arguments(&w));
    assert!(arguments(&w).contains("<[number2]>"), "{}", arguments(&w));
    let cells = w.global::<FormulaHelp>().get_cells();
    let cells: Vec<String> = cells.iter().map(|c| c.text.to_string()).collect();
    assert_eq!(cells.len(), 3, "{cells:?}");
    write(&w, "),0");
    assert!(arguments(&w).starts_with("IF("));
    // The caret goes back into the first one.
    key(&w, Key::F2);
    // Home is not a key for text on macOS.
    for _ in "=IF(".len()..w.get_draft().len() {
        key(&w, Key::LeftArrow);
    }
    assert_eq!(arguments(&w), first);
    w.set_ui_rtl(true);
    key(&w, Key::RightArrow);
    assert!(arguments(&w).starts_with("IF(<"));
    assert_ne!(arguments(&w), first, "in Arabic");
    w.set_ui_rtl(false);
    key(&w, Key::Escape);
    assert_eq!(arguments(&w), "");

    // Many of them do not make the card wider.
    go(&w, 5, 3);
    write(&w, "=SUM(1,2,3,4,5,6,7,8,9,10,11,12");
    let many = arguments(&w);
    assert!(
        many.contains("<[number12]>") && many.contains('…'),
        "{many}"
    );
    assert!(many.chars().count() < 90, "{many}");
}

#[test]
fn the_help_can_be_hidden_for_a_cell() {
    let w = window(numbers(false), false);
    go(&w, 5, 3);
    write(&w, "=SUM(");
    click(&w, "Hide help");
    write(&w, "su");
    assert!(w.get_inline_edit(), "the typing goes on");
    assert_eq!(w.get_draft(), "=SUM(su");
    assert_eq!(offers(&w)[0], "SUM");
    key(&w, Key::DownArrow);
    assert!(
        !says(&w, "SUM: Adds the numbers."),
        "the list is hidden too"
    );
    assert_eq!(w.get_draft(), "=SUM(su");
    key(&w, Key::Escape);
    write(&w, "=SUM(");
    assert!(says(&w, "SUM: number1"), "the next formula has it again");
}

#[test]
fn values_to_choose_from_are_listed() {
    let w = window(numbers(false), false);
    go(&w, 5, 3);
    write(&w, "=VLOOKUP(2,A1:B4,2,");
    assert_eq!(offers(&w).len(), 2, "{:?}", offers(&w));
    write(&w, "f");
    assert_eq!(offers(&w)[0], "FALSE");
    key(&w, Key::Tab);
    assert_eq!(w.get_draft(), "=VLOOKUP(2,A1:B4,2,FALSE");
    key(&w, Key::Return);
    go(&w, 5, 3);
    assert_eq!(w.get_display_value(), "20");
}

#[test]
fn the_formula_bar_has_the_help_too() {
    let w = window(numbers(false), false);
    go(&w, 5, 3);
    w.invoke_focus_formula();
    write(&w, "=aver");
    assert_eq!(offers(&w)[0], "AVERAGE");
    key(&w, Key::Tab);
    assert_eq!(w.get_draft(), "=AVERAGE(");
    write(&w, "Prices)");
    key(&w, Key::Return);
    go(&w, 5, 3);
    assert_eq!(w.get_display_value(), "25");
    // Nothing is shown for a cell that nobody changes.
    assert_eq!(arguments(&w), "");
    assert!(offers(&w).is_empty());

    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        go(&w, 6, 3);
        w.invoke_focus_formula();
        write(&w, "=pm");
        assert_eq!(offers(&w)[0], "PMT");
        key(&w, Key::Tab);
        assert_eq!(w.get_draft(), "=PMT(");
        let rate = w.global::<FormulaHelp>().get_argument();
        assert!(rate.contains(if rtl { "المعدل" } else { "rate" }));
        assert!(says(&w, &format!("PMT: {rate}")));
        write(&w, "0,2,100,0,");
        assert_eq!(offers(&w), ["0", "1"]);
        key(&w, Key::Escape);
    }
}

#[test]
fn a_function_is_found_and_inserted() {
    for (rtl, typed) in [(false, "average"), (true, "متوسط")] {
        let w = window(numbers(rtl), rtl);
        go(&w, 5, 3);
        press(&w, &[Key::Shift.into(), Key::F3.into()]);
        assert_eq!(w.get_dialog(), "functions");
        let help = w.global::<FormulaHelp>();
        let count = || help.get_functions().row_count();
        assert!(count() > 200);
        write(&w, typed);
        assert!((1..100).contains(&count()), "{}", count());
        write(&w, "xyz");
        assert_eq!(count(), 0);
        key(&w, Key::Return);
        assert_eq!(w.get_dialog(), "functions", "there is nothing to insert");
        for _ in 0..3 {
            key(&w, Key::Backspace);
        }
        let second = help.get_functions().row_data(1).unwrap().name;
        key(&w, Key::DownArrow);
        assert!(!help.get_about_note().is_empty());
        assert!(help.get_about_example().contains(second.as_str()));
        assert!(!help.get_about_result().is_empty());
        key(&w, Key::Return);
        assert_eq!(w.get_dialog(), "");
        assert_eq!(w.get_draft(), format!("={second}("));
        assert!(w.get_inline_edit());
        // The keyboard is in the cell.
        write(&w, "A1");
        assert_eq!(w.get_draft(), format!("={second}(A1"));
        key(&w, Key::Escape);
    }
}

#[test]
fn the_window_goes_back_to_the_formula() {
    let w = window(numbers(false), false);
    go(&w, 5, 3);
    write(&w, "=1+");
    press(&w, &[Key::Shift.into(), Key::F3.into()]);
    key(&w, Key::Escape);
    assert_eq!((w.get_dialog(), w.get_draft()), ("".into(), "=1+".into()));
    // The button does not store the formula either.
    click(&w, "Insert function");
    write(&w, "today");
    key(&w, Key::Return);
    assert_eq!(w.get_draft(), "=1+TODAY()");
    write(&w, "+2");
    assert_eq!(w.get_draft(), "=1+TODAY()+2");
    key(&w, Key::Escape);

    // A text is not a formula, and stays.
    write(&w, "abc");
    press(&w, &[Key::Shift.into(), Key::F3.into()]);
    assert_eq!(w.get_dialog(), "");
    assert_ne!(w.get_message(), "");
    assert_eq!(w.get_draft(), "abc");
    key(&w, Key::Escape);

    // Closed without a choice, the cell stays what it was.
    go(&w, 0, 0);
    w.invoke_run_command(96);
    key(&w, Key::Escape);
    assert_eq!(w.get_draft(), "1");
    assert!(!w.get_inline_edit() && !w.get_can_undo());
}

#[test]
fn tab_stays_in_the_window() {
    let w = window(numbers(false), false);
    go(&w, 5, 3);
    w.invoke_run_command(96);
    for _ in 0..12 {
        key(&w, Key::Tab);
        assert_eq!(w.get_dialog(), "functions");
    }
    for _ in 0..12 {
        press(&w, &[Key::Shift.into(), Key::Tab.into()]);
        assert_eq!(w.get_dialog(), "functions");
    }
    key(&w, Key::Escape);
    assert_eq!(w.get_dialog(), "");
}

#[test]
fn an_example_has_a_result_without_a_known_region() {
    let w = window(numbers(false), false);
    go(&w, 5, 3);
    w.invoke_run_command(96);
    write(&w, "fixed");
    let help = w.global::<FormulaHelp>();
    assert_eq!(help.get_about_example(), "=FIXED(1234.567,1)");
    assert_eq!(help.get_about_result(), "1,234.6");
    for (name, result) in [("formulatext", "=1+1"), ("isformula", "TRUE")] {
        key(&w, Key::Escape);
        w.invoke_run_command(96);
        write(&w, name);
        assert_eq!(help.get_about_result(), result, "{name}");
    }
}

#[test]
fn a_begun_word_gives_way_to_the_function() {
    let w = window(numbers(false), false);
    go(&w, 6, 3);
    write(&w, "=su");
    press(&w, &[Key::Alt.into(), "=".into()]);
    assert_eq!(w.get_draft(), "=SUM(");
    key(&w, Key::Escape);
    write(&w, "=1+su");
    press(&w, &[Key::Shift.into(), Key::F3.into()]);
    write(&w, "average");
    key(&w, Key::Return);
    assert_eq!(w.get_draft(), "=1+AVERAGE(");
}

#[test]
fn auto_sum_offers_the_numbers_above() {
    for (rtl, sign) in [(false, "="), (true, "="), (false, "≠")] {
        let w = window(numbers(rtl), rtl);
        go(&w, 4, 1);
        press(&w, &[Key::Alt.into(), sign.into()]);
        assert_eq!(w.get_draft(), "=SUM(B1:B4)");
        assert_eq!(w.get_pointed(), "B1:B4");
        assert!(w.get_inline_edit());
        assert!(!w.get_can_undo(), "nothing is stored before Enter");
        // Another range takes its place.
        let left = if rtl { Key::RightArrow } else { Key::LeftArrow };
        key(&w, left);
        assert_ne!(w.get_draft(), "=SUM(B1:B4)");
        assert!(w.get_draft().ends_with(')'), "{}", w.get_draft());
        key(&w, Key::Escape);
        assert_eq!(w.get_draft(), "");
        w.invoke_auto_sum();
        key(&w, Key::Return);
        go(&w, 4, 1);
        assert_eq!(w.get_display_value(), "100");
        assert_eq!(w.get_draft(), "=SUM(B1:B4)");
        assert!(w.invoke_action(A::Undo, 0));
        assert!(!w.get_can_undo());
    }
}

#[test]
fn auto_sum_fills_the_row_under_a_selection() {
    let w = window(numbers(false), false);
    go(&w, 0, 0);
    assert!(w.invoke_navigate(3, 1, true));
    click(&w, "AutoSum");
    assert_eq!(w.get_message(), "");
    assert!(!w.get_inline_edit());
    go(&w, 4, 0);
    assert_eq!(w.get_display_value(), "10");
    go(&w, 4, 1);
    assert_eq!(w.get_display_value(), "100");
    // One step back takes both away.
    assert!(w.invoke_action(A::Undo, 0));
    assert!(!w.get_can_undo());
    // Not where there are no numbers.
    go(&w, 10, 5);
    assert!(w.invoke_navigate(1, 1, true));
    w.invoke_auto_sum();
    assert_eq!(w.get_message(), "There are no numbers here to add up.");
    w.set_ui_rtl(true);
    w.invoke_auto_sum();
    assert_eq!(w.get_message(), "لا توجد هنا أرقام لجمعها.");
}

#[test]
fn one_total_looks_like_its_numbers() {
    let mut session = numbers(false);
    let patch = jadawel_core::StylePatch {
        num_fmt_code: Some(Some("#,##0.00".into())),
        ..Default::default()
    };
    session.set_range_style(0, 0, 1, 3, 1, &patch).unwrap();
    let w = window(
        EditSession::from_workbook(session.workbook().clone()),
        false,
    );
    // A sum that is only typed gets no format, also after one that was left.
    go(&w, 4, 1);
    w.invoke_auto_sum();
    key(&w, Key::Escape);
    go(&w, 4, 1);
    write(&w, "=SUM(B1:B4)");
    key(&w, Key::Return);
    go(&w, 4, 1);
    assert_eq!(w.get_display_value(), "100");
    assert!(w.invoke_action(A::Undo, 0));
    assert!(!w.get_can_undo());
    go(&w, 4, 1);
    w.invoke_auto_sum();
    key(&w, Key::Return);
    go(&w, 4, 1);
    assert_eq!(w.get_display_value(), "100.00");
    assert!(w.invoke_action(A::Undo, 0));
    assert!(!w.get_can_undo(), "the format and the formula are one step");
}

#[test]
fn auto_sum_in_a_formula_and_under_a_table() {
    let w = window(numbers(false), false);
    go(&w, 5, 3);
    write(&w, "=1+");
    press(&w, &[Key::Alt.into(), "=".into()]);
    assert_eq!(w.get_draft(), "=1+SUM(");
    key(&w, Key::Escape);

    let mut session = numbers(false);
    for (col, name) in [(0, "Item"), (1, "Amount")] {
        session.set_cell_input(0, 0, col, name).unwrap();
    }
    let options = TableCreateOptions {
        name: Some("Sales".into()),
        ..TableCreateOptions::default()
    };
    session.create_table(0, 0, 0, 3, 1, options).unwrap();
    let w = window(session, false);
    go(&w, 4, 1);
    w.invoke_auto_sum();
    assert_eq!(w.get_message(), "");
    assert_eq!(w.get_display_value(), "90");
    go(&w, 4, 0);
    assert_eq!(w.get_draft(), "Total");
}

#[test]
fn the_status_bar_has_the_smallest_and_the_largest() {
    let w = window(numbers(false), false);
    go(&w, 0, 0);
    assert_eq!(w.get_selection_smallest(), "");
    assert!(w.invoke_navigate(3, 1, true));
    assert_eq!(w.get_selection_smallest(), "1");
    assert_eq!(w.get_selection_largest(), "40");
}

/// Pictures for the pull request, and the frames around the cells of the formula.
#[test]
fn the_cells_of_a_formula_have_colors() {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    let folder = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from);
    for rtl in [false, true] {
        let w = JadawelEditor::new().unwrap();
        bind_editor(&w, numbers(rtl), None).unwrap();
        w.window().set_size(LogicalSize::new(1200., 760.));
        w.show().unwrap();
        w.set_ui_rtl(rtl);
        w.invoke_focus_grid();
        for dark in [false, true] {
            w.set_dark_theme(dark);
            let save = |name: &str| {
                let picture = w.window().take_snapshot().unwrap();
                if let Some(folder) = &folder {
                    std::fs::create_dir_all(folder).unwrap();
                    let size = (picture.width(), picture.height());
                    let mut image = tiny_skia::Pixmap::new(size.0, size.1).unwrap();
                    image.data_mut().copy_from_slice(picture.as_bytes());
                    let language = ["en", "ar"][usize::from(rtl)];
                    let theme = ["light", "dark"][usize::from(dark)];
                    let name = format!("{name}-{language}-{theme}.png");
                    image.save_png(folder.join(name)).unwrap();
                }
                let count = |color: (u8, u8, u8)| {
                    let pixels = picture.as_slice().iter();
                    pixels.filter(|p| (p.r, p.g, p.b) == color).count()
                };
                (count((59, 130, 246)), count((220, 76, 62)))
            };
            go(&w, 6, 3);
            let (first, second) = save("formula-help-before");
            assert_eq!((first, second), (0, 0));
            write(&w, "=IF(SUM(A1:A4)>5,B2,");
            let (first, second) = save("formula-help-arguments");
            assert!(first > 100 && second > 50, "{first}, {second}");
            write(&w, "su");
            save("formula-help-list");
            key(&w, Key::Escape);
            let (first, second) = save("formula-help-after");
            assert_eq!((first, second), (0, 0), "the frames go with the formula");
            go(&w, 4, 1);
            w.invoke_auto_sum();
            save("auto-sum");
            key(&w, Key::Escape);
            w.invoke_run_command(96);
            write(&w, if rtl { "شرط" } else { "condition" });
            save("insert-function");
            key(&w, Key::Escape);
        }
    }
}

#[test]
fn small_numbers_keep_their_digits_in_the_status_bar() {
    let mut session = EditSession::new_blank(false);
    for (row, text) in ["0.004", "0.005", "5%"].into_iter().enumerate() {
        session.set_cell_input(0, row as u32, 0, text).unwrap();
    }
    let w = window(session, false);
    go(&w, 0, 0);
    assert!(w.invoke_navigate(1, 0, true));
    assert_eq!(w.get_selection_smallest(), "0.004");
    assert_eq!(w.get_selection_largest(), "0.005");
    assert_eq!(w.get_selection_sum(), "0.009");
    assert!(w.invoke_navigate(2, 0, true));
    assert_eq!(w.get_selection_largest(), "5%");

    // A format that hides the numbers.
    let mut session = numbers(false);
    let hidden = jadawel_core::StylePatch {
        num_fmt_code: Some(Some(";;;".into())),
        ..Default::default()
    };
    session.set_range_style(0, 0, 0, 3, 0, &hidden).unwrap();
    let w = window(session, false);
    go(&w, 0, 0);
    assert!(w.invoke_navigate(3, 0, true));
    assert_eq!(w.get_selection_smallest(), "1");
    assert_eq!(w.get_selection_largest(), "4");
}

#[test]
fn bond_completion_announces_settlement_in_both_languages() {
    for (rtl, label) in [(false, "settlement"), (true, "التسوية")] {
        let w = window(numbers(rtl), rtl);
        go(&w, 5, 3);
        write(&w, "=tbillp");
        assert_eq!(offers(&w)[0], "TBILLPRICE");
        key(&w, Key::Tab);
        assert_eq!(w.get_draft(), "=TBILLPRICE(");
        assert!(arguments(&w).contains(label));
        assert!(says(&w, &format!("TBILLPRICE: {label}")));
    }
}

#[test]
fn normal_distribution_announces_the_active_argument_in_both_languages() {
    for rtl in [false, true] {
        let w = window(numbers(rtl), rtl);
        go(&w, 5, 3);
        write(&w, "=NORM.DIST(0,");
        let name = w.global::<FormulaHelp>().get_argument();
        assert!(name.contains(if rtl { "المتوسط" } else { "mean" }));
        assert!(says(&w, &format!("NORM.DIST: {name}")));
        write(&w, "0,1,TRUE)");
        key(&w, Key::Return);
        assert!(!w.get_inline_edit());
    }
}

#[test]
fn range_functions_offer_keyboard_and_spoken_help() {
    for rtl in [false, true] {
        let w = window(numbers(rtl), rtl);
        go(&w, 5, 3);
        for name in [
            "TAKE",
            "DROP",
            "EXPAND",
            "CHOOSECOLS",
            "CHOOSEROWS",
            "HSTACK",
            "VSTACK",
            "TOCOL",
            "TOROW",
            "WRAPCOLS",
            "WRAPROWS",
            "TRANSPOSE",
            "TRIMRANGE",
        ] {
            write(&w, &format!("={}", &name[..name.len() - 1]));
            assert_eq!(offers(&w)[0], name);
            key(&w, Key::Tab);
            assert_eq!(w.get_draft(), format!("={name}("));
            let arg = w.global::<FormulaHelp>().get_argument();
            assert!(!arg.is_empty());
            assert!(says(&w, &format!("{name}: {arg}")));
            key(&w, Key::Escape);
        }
    }
}
