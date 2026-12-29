// SPDX-License-Identifier: MPL-2.0
//! Data validation in the editor: the list of a cell, what is refused, the hint, the circles
//! and the pane with the rules.
use i_slint_backend_testing::{AccessibleLiveness, AccessibleRole, ElementHandle};
use jadawel_core::model::MergedRange;
use jadawel_core::rules::Compare;
use jadawel_core::validation::{EntryRule, EntryTest, Kind, ListSource, Note, Severity};
use jadawel_core::{read_rule_areas, write_xlsx, EditSession, SecurityLimits};
use jadawel_slint::{
    bind_editor_with_clipboard, open_editor_file, EditAction as A, EntryCheck, EntryForm,
    EntryPick, JadawelEditor, MemoryClipboard,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};

const HEAD: [[&str; 4]; 2] = [
    ["Order", "City", "Boxes", "Status"],
    ["الطلب", "المدينة", "الصناديق", "الحالة"],
];
const CITIES: [[&str; 6]; 2] = [
    ["Cairo", "Amman", "Jeddah", "Riyadh", "Dubai", "Muscat"],
    ["القاهرة", "عمّان", "جدة", "الرياض", "دبي", "مسقط"],
];
const STATUS: [[&str; 3]; 2] = [["New", "Packed", "Sent"], ["جديد", "جُهّز", "أُرسل"]];
const HINT: [[&str; 2]; 2] = [
    ["Boxes", "A whole number from 1 to 40."],
    ["الصناديق", "عدد صحيح من 1 إلى 40."],
];

fn areas(typed: &str) -> Vec<MergedRange> {
    read_rule_areas(typed).unwrap()
}

/// Orders in A1:D8, the cities in G1:G6. The city is picked from cells, the boxes are 1 to 40
/// and may be kept after a question, and the status is one of three typed items.
fn orders(rtl: bool) -> EditSession {
    let language = usize::from(rtl);
    let mut s = EditSession::new_blank(rtl);
    let mut put = |row: u32, col: u32, text: &str| {
        s.set_cell_input(0, row, col, text).unwrap();
    };
    for (col, text) in (0..).zip(HEAD[language]) {
        put(0, col, text);
    }
    for (row, city) in (0..).zip(CITIES[language]) {
        put(row, 6, city);
    }
    for row in 1..6 {
        put(row, 0, &(100 + row).to_string());
        put(row, 1, CITIES[language][row as usize]);
        put(row, 2, &(row * 7).to_string());
        put(row, 3, STATUS[language][row as usize % 3]);
    }
    let city = EntryRule {
        test: EntryTest::List(ListSource::Cells("=$G$1:$G$6".into())),
        ..EntryRule::default()
    };
    let boxes = EntryRule {
        test: EntryTest::Limit(Kind::Whole, Compare::Between, "1".into(), "40".into()),
        severity: Severity::Warning,
        hint: Note {
            title: HINT[language][0].into(),
            text: HINT[language][1].into(),
        },
        ..EntryRule::default()
    };
    let items = STATUS[language].map(String::from).to_vec();
    let status = EntryRule {
        test: EntryTest::List(ListSource::Items(items)),
        ..EntryRule::default()
    };
    s.add_entry_rule(0, &areas("B2:B9"), &city).unwrap();
    s.add_entry_rule(0, &areas("C2:C9"), &boxes).unwrap();
    s.add_entry_rule(0, &areas("D2:D9"), &status).unwrap();
    // As it comes from a file, with nothing to undo.
    let bytes = write_xlsx(s.workbook()).unwrap();
    EditSession::open(&bytes, Some("orders.xlsx"), &SecurityLimits::default()).unwrap()
}

fn window(session: EditSession, rtl: bool) -> JadawelEditor {
    let w = JadawelEditor::new().unwrap();
    let clipboard = std::sync::Arc::new(MemoryClipboard::new());
    bind_editor_with_clipboard(&w, session, None, clipboard).unwrap();
    let size = LogicalSize::new(1440., 900.);
    w.window().set_size(size.to_physical(1.));
    w.window().dispatch_event(WindowEvent::Resized { size });
    w.show().unwrap();
    w.set_ui_rtl(rtl);
    w.invoke_focus_grid();
    w
}

fn shown(rtl: bool) -> JadawelEditor {
    thread_local!(static STARTED: () = i_slint_backend_testing::init_no_event_loop());
    STARTED.with(|()| ());
    window(orders(rtl), rtl)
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

fn open_list(w: &JadawelEditor) {
    press(w, &[Key::Alt.into(), Key::DownArrow.into()]);
}

fn go(w: &JadawelEditor, row: i32, col: i32) {
    w.invoke_focus_grid();
    press(w, &[Key::Control.into(), Key::Home.into()]);
    if (row, col) != (0, 0) {
        assert!(w.invoke_navigate(row, col, false));
    }
}

/// What the cell has now.
fn value(w: &JadawelEditor, row: i32, col: i32) -> String {
    go(w, row, col);
    w.get_display_value().into()
}

fn element(w: &JadawelEditor, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(w, label)
        // A caption can have the name of its field.
        .filter(|e| e.accessible_role() != Some(AccessibleRole::Text))
        .find(|e| e.size().width > 0. && e.size().height > 0.)
        .unwrap_or_else(|| panic!("no element {label:?}"))
}

fn click(w: &JadawelEditor, label: &str) {
    let element = element(w, label);
    let (at, size) = (element.absolute_position(), element.size());
    let position = LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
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

fn items(w: &JadawelEditor) -> Vec<String> {
    let items = w.global::<EntryPick>().get_items();
    items.iter().map(String::from).collect()
}

#[test]
fn a_value_that_is_refused_stays_open_until_it_is_right() {
    for rtl in [false, true] {
        let w = shown(rtl);
        go(&w, 1, 1);
        let old = w.get_display_value();
        write(&w, "Paris");
        key(&w, Key::Return);
        let check = w.global::<EntryCheck>();
        assert_eq!((w.get_dialog(), check.get_severity()), ("entry".into(), 2));
        assert!(
            check.get_text().contains("$G$1:$G$6"),
            "{}",
            check.get_text()
        );
        assert_eq!(w.get_address(), "B2");
        assert!(!w.get_can_undo(), "nothing is stored");

        // Edit again: the keyboard is in the cell, over the text.
        key(&w, Key::Return);
        assert_eq!((w.get_dialog(), w.get_draft()), ("".into(), "Paris".into()));
        let dubai = CITIES[usize::from(rtl)][4];
        write(&w, dubai);
        assert_eq!(w.get_draft(), dubai);
        key(&w, Key::Return);
        assert_eq!((w.get_dialog(), w.get_address()), ("".into(), "B3".into()));
        assert_eq!(value(&w, 1, 1), dubai);
        assert!(w.invoke_action(A::Undo, 0));

        // Esc leaves the cell, and so does Cancel.
        for tabs in [0, 1] {
            go(&w, 1, 1);
            write(&w, "Paris");
            key(&w, Key::Tab);
            assert_eq!(w.get_dialog(), "entry");
            if tabs == 0 {
                key(&w, Key::Escape);
            } else {
                key(&w, Key::Tab);
                key(&w, Key::Return);
            }
            assert_eq!((w.get_dialog(), w.get_inline_edit()), ("".into(), false));
            assert_eq!((w.get_address(), w.get_draft()), ("B2".into(), old.clone()));
            assert!(!w.get_can_undo());
        }
        // Emptying a cell is never refused.
        key(&w, Key::Delete);
        assert_eq!((w.get_dialog(), w.get_draft()), ("".into(), "".into()));
    }
}

#[test]
fn a_value_can_stay_after_a_question() {
    let w = shown(false);
    go(&w, 1, 2);
    write(&w, "90");
    key(&w, Key::Return);
    assert_eq!(w.get_dialog(), "entry");
    assert_eq!(w.global::<EntryCheck>().get_severity(), 1);
    key(&w, Key::Tab);
    key(&w, Key::Return);
    // Then Enter does what it was pressed for.
    assert_eq!((w.get_dialog(), w.get_address()), ("".into(), "C3".into()));
    assert_eq!(value(&w, 1, 2), "90");
    // The same with the mouse, and with the formula bar.
    w.invoke_focus_formula();
    write(&w, "1");
    key(&w, Key::Tab);
    click(&w, "Keep value");
    assert_eq!((w.get_dialog(), w.get_address()), ("".into(), "D2".into()));
    assert_eq!(value(&w, 1, 2), "901");
}

/// The orders in a file, with 90 boxes typed in C2, which asks first.
fn asked() -> (tempfile::TempDir, std::path::PathBuf, JadawelEditor) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("orders.xlsx");
    std::fs::write(&file, write_xlsx(orders(false).workbook()).unwrap()).unwrap();
    let w = shown(false);
    open_editor_file(&w, file.clone()).unwrap();
    w.set_ui_rtl(false);
    go(&w, 1, 2);
    write(&w, "90");
    (dir, file, w)
}

#[test]
fn a_window_closes_after_the_question_about_a_value() {
    let boxes = |file: &std::path::Path| {
        let bytes = std::fs::read(file).unwrap();
        let s = EditSession::open(&bytes, None, &SecurityLimits::default()).unwrap();
        let cell = s.workbook().sheets[0].get_cell(1, 2).unwrap();
        cell.value.to_plain_string()
    };
    let wait =
        |ms| i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(ms));
    let (_dir, file, w) = asked();
    for answer in ["Edit again", "Cancel", "Keep value"] {
        w.window().dispatch_event(WindowEvent::CloseRequested);
        wait(1);
        assert!(w.get_unsaved_open());
        wait(600);
        // Save is the first answer.
        key(&w, Key::Return);
        wait(1);
        assert_eq!((w.get_dialog(), w.get_closing()), ("entry".into(), true));
        assert_eq!(boxes(&file), "7");
        click(&w, answer);
        wait(1);
        assert_eq!(w.get_dialog(), "", "{answer}");
        assert!(!w.get_closing(), "{answer}");
        assert_eq!(w.window().is_visible(), answer != "Keep value");
        if answer == "Cancel" {
            go(&w, 1, 2);
            write(&w, "90");
        }
    }
    assert_eq!(boxes(&file), "90");
}

#[test]
fn saving_as_and_exporting_go_on_after_the_question() {
    for dialog in ["save", "export"] {
        for answer in ["Keep value", "Cancel"] {
            let (_dir, _, w) = asked();
            if dialog == "save" {
                w.invoke_save_as();
            } else {
                w.invoke_export();
            }
            assert_eq!(w.get_dialog(), "entry");
            click(&w, answer);
            let next = if answer == "Cancel" { "" } else { dialog };
            assert_eq!(w.get_dialog(), next, "{dialog}, {answer}");
            // Nothing of it is left for the next question.
            w.invoke_close_dialogs();
            go(&w, 2, 2);
            write(&w, "91");
            key(&w, Key::Return);
            click(&w, "Keep value");
            assert_eq!(w.get_dialog(), "");
        }
    }
    // The file was chosen already.
    let (dir, _, w) = asked();
    let copy = dir.path().join("copy.xlsx");
    w.invoke_save_to(copy.to_str().unwrap().into(), false);
    assert!(w.get_dialog() == "entry" && !copy.exists());
    click(&w, "Keep value");
    assert!(w.get_dialog() == "" && copy.exists());
}

#[test]
fn the_list_opens_with_the_keyboard_and_finds_an_item() {
    for (rtl, typed) in [(false, "du"), (true, "دب")] {
        let w = shown(rtl);
        let cities = CITIES[usize::from(rtl)];
        let pick = w.global::<EntryPick>();
        go(&w, 1, 1);
        open_list(&w);
        assert!(pick.get_open());
        assert_eq!(items(&w), cities);
        assert_eq!(pick.get_chosen(), 1, "the item that the cell has");
        assert!(says(&w, cities[1]));
        key(&w, Key::End);
        assert_eq!(pick.get_chosen(), 5);
        assert!(says(&w, cities[5]));
        key(&w, Key::Home);
        assert_eq!(pick.get_chosen(), 0);
        assert!(says(&w, cities[0]));
        key(&w, Key::DownArrow);
        key(&w, Key::DownArrow);
        key(&w, Key::Return);
        assert!(!pick.get_open() && w.get_grid_has_focus());
        assert_eq!(
            (w.get_address(), w.get_display_value()),
            ("B2".into(), cities[2].into())
        );

        open_list(&w);
        write(&w, typed);
        assert_eq!(items(&w), [cities[4]]);
        write(&w, "xx");
        assert!(items(&w).is_empty() && !pick.get_note().is_empty());
        key(&w, Key::Return);
        assert!(pick.get_open(), "there is nothing to take");
        key(&w, Key::Escape);
        assert!(!pick.get_open());
        assert_eq!(value(&w, 1, 1), cities[2]);

        // What was typed in the cell is looked for.
        write(&w, typed);
        open_list(&w);
        assert_eq!(items(&w), [cities[4]]);
        key(&w, Key::Tab);
        assert_eq!(value(&w, 1, 1), cities[4]);

        // A cell without a list has none to open.
        go(&w, 1, 0);
        open_list(&w);
        assert!(!pick.get_open());
    }
}

#[test]
fn the_list_opens_with_the_mouse_at_the_side_where_the_text_ends() {
    for (rtl, button) in [(false, "Open list"), (true, "فتح القائمة")] {
        let w = shown(rtl);
        let status = STATUS[usize::from(rtl)];
        go(&w, 1, 3);
        let cell = w.global::<EntryCheck>().get_cell();
        let left = w.get_grid_x() + cell.x;
        let at = element(&w, button).absolute_position().x;
        assert_eq!(at > left, !rtl, "{at} {left}");
        click(&w, button);
        assert_eq!(items(&w), status);
        let line = element(&w, status[2]).absolute_position();
        assert!(line.y > w.get_grid_y() + cell.y, "under the cell");
        click(&w, status[2]);
        assert!(!w.global::<EntryPick>().get_open());
        assert_eq!(value(&w, 1, 3), status[2]);
        // A click beside the list closes it.
        click(&w, button);
        let position = LogicalPosition::new(w.get_grid_x() + 400., w.get_grid_y() + 500.);
        let button = PointerEventButton::Left;
        for event in [
            WindowEvent::PointerMoved { position },
            WindowEvent::PointerPressed { position, button },
            WindowEvent::PointerReleased { position, button },
        ] {
            w.window().dispatch_event(event);
        }
        assert!(!w.global::<EntryPick>().get_open());
        assert_eq!(value(&w, 1, 3), status[2]);
    }
}

#[test]
fn the_hint_of_a_cell_is_shown_and_said() {
    let w = shown(false);
    go(&w, 1, 0);
    let check = w.global::<EntryCheck>();
    assert_eq!(check.get_hint_text(), "");
    go(&w, 1, 2);
    assert_eq!(check.get_hint_title(), HINT[0][0]);
    assert!(check.get_on_screen());
    assert!(says(&w, "Boxes. A whole number from 1 to 40."));
    assert!(!check.get_has_list());
}

#[test]
fn what_is_pasted_or_filled_keeps_to_the_rules() {
    let w = shown(false);
    // The order number is no city.
    go(&w, 1, 0);
    assert!(w.invoke_action(A::Commit, 0));
    w.invoke_copy_selection();
    let old = value(&w, 1, 1);
    assert!(!w.invoke_action(A::Paste, 0));
    assert!(w.get_message().contains("B2"), "{}", w.get_message());
    assert_eq!(value(&w, 1, 1), old);
    assert!(!w.get_can_undo());
    w.set_ui_rtl(true);
    assert!(!w.invoke_action(A::Paste, 1));
    assert!(
        w.get_message().contains("لم يتغيّر شيء"),
        "{}",
        w.get_message()
    );
    w.set_ui_rtl(false);
    // Where a value may stay, it does, and the message says so.
    go(&w, 1, 2);
    assert!(w.invoke_action(A::Paste, 0));
    assert!(w.get_message().contains("C2"), "{}", w.get_message());
    assert_eq!(value(&w, 1, 2), "101");
    // Filled down, there are more of them.
    assert!(w.invoke_navigate(2, 0, true));
    assert!(w.invoke_action(A::FillDown, 0));
    assert!(
        w.get_message().starts_with("2 values"),
        "{}",
        w.get_message()
    );
    // A city is a city everywhere, and takes the list along.
    go(&w, 1, 1);
    w.invoke_copy_selection();
    go(&w, 1, 4);
    assert!(!w.global::<EntryCheck>().get_has_list());
    assert!(w.invoke_action(A::Paste, 0));
    assert_eq!(w.get_message(), "");
    assert!(w.global::<EntryCheck>().get_has_list());
}

#[test]
fn values_that_do_not_fit_get_circles() {
    let mut session = orders(false);
    session.set_cell_input(0, 2, 2, "900").unwrap();
    session.set_cell_input(0, 4, 1, "Paris").unwrap();
    thread_local!(static STARTED: () = i_slint_backend_testing::init_no_event_loop());
    STARTED.with(|()| ());
    let w = window(session, false);
    let check = w.global::<EntryCheck>();
    let marks = || check.get_marks().row_count();
    assert_eq!(marks(), 0);
    w.invoke_run_command(114);
    assert_eq!(marks(), 2);
    assert!(
        w.get_message().starts_with("2 values"),
        "{}",
        w.get_message()
    );
    for cell in ["C3", "B5", "C3"] {
        w.invoke_run_command(115);
        assert_eq!(w.get_address(), cell);
        assert!(check.get_misfit());
    }
    // A value that is put right loses its circle.
    write(&w, "9");
    key(&w, Key::Return);
    assert_eq!(marks(), 1);
    w.invoke_run_command(116);
    assert_eq!(marks(), 0);
}

#[test]
fn a_rule_is_made_changed_and_removed_in_the_pane() {
    let w = shown(false);
    go(&w, 1, 4);
    assert!(w.invoke_navigate(3, 0, true));
    click(&w, "Data validation");
    let form = w.global::<EntryForm>();
    assert!(form.get_open() && !form.get_editing());
    assert_eq!(form.get_rows().row_count(), 3);
    click(&w, "Rule for the selected cells");
    assert!(form.get_editing());
    assert_eq!(form.get_cells(), "E2:E5");
    click(&w, "Apply");
    assert!(
        form.get_editing() && !form.get_message().is_empty(),
        "no items"
    );
    click(&w, "Items");
    write(&w, "Yes, No");
    key(&w, Key::Return);
    assert!(!form.get_editing(), "{}", form.get_message());
    let rows = form.get_rows();
    let row = rows.iter().find(|row| row.cells == "E2:E5").unwrap();
    assert!(row.text.starts_with("List: "), "{}", row.text);
    go(&w, 1, 4);
    open_list(&w);
    assert_eq!(items(&w), ["Yes", "No"]);
    key(&w, Key::Escape);

    // In a low window the buttons are still there, whatever the form shows.
    let low = LogicalSize::new(1024., 480.);
    w.window().set_size(low.to_physical(1.));
    w.window()
        .dispatch_event(WindowEvent::Resized { size: low });
    assert!(form.invoke_run("new".into(), 0, "".into()));
    element(&w, "Apply");
    click(&w, "Cancel");
    assert!(!form.get_editing());

    // Another kind for the same cells: the pane follows the active cell.
    assert_eq!(
        form.get_rows()
            .row_data(form.get_active() as usize)
            .unwrap(),
        row
    );
    assert!(form.invoke_run("edit".into(), row.id, "".into()));
    assert!(form.invoke_run("kind".into(), 2, "".into()));
    assert!(form.invoke_run("one".into(), 0, "9".into()));
    assert!(form.invoke_run("two".into(), 0, "3".into()));
    assert!(!form.invoke_run("apply".into(), 0, "".into()));
    w.set_ui_rtl(true);
    assert!(!form.invoke_run("apply".into(), 0, "".into()));
    assert_eq!(form.get_message(), "يجب أن تكون القيمة الأولى هي الأصغر.");
    w.set_ui_rtl(false);
    assert!(form.invoke_run("two".into(), 0, "30".into()));
    assert!(form.invoke_run("severity".into(), 2, "".into()));
    assert!(form.invoke_run("apply".into(), 0, "".into()));
    go(&w, 1, 4);
    write(&w, "31");
    key(&w, Key::Return);
    let check = w.global::<EntryCheck>();
    assert_eq!((w.get_dialog(), check.get_severity()), ("entry".into(), 0));
    // It only tells, so Enter keeps the value.
    key(&w, Key::Return);
    assert_eq!(value(&w, 1, 4), "31");

    let id = form
        .get_rows()
        .row_data(form.get_active() as usize)
        .unwrap()
        .id;
    assert!(form.invoke_run("delete".into(), id, "".into()));
    assert_eq!(form.get_rows().row_count(), 3);
    assert_eq!(form.get_active(), -1);
    assert!(w.invoke_action(A::Undo, 0));
    assert_eq!(form.get_rows().row_count(), 4);
    click(&w, "Close pane");
    assert!(!form.get_open());
}

/// Pictures for the review, at twice the size.
#[test]
fn pictures_of_the_rules() {
    let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    // The testing backend with the renderer of the app, which can draw.
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    for (name, rtl, dark) in [
        ("ar-dark", true, true),
        ("ar-light", true, false),
        ("en-dark", false, true),
        ("en-light", false, false),
    ] {
        let mut session = orders(rtl);
        session.set_cell_input(0, 2, 2, "900").unwrap();
        let w = window(session, rtl);
        w.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
        let size = LogicalSize::new(1440., 900.);
        w.window().set_size(size.to_physical(2.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        w.set_dark_theme(dark);
        let save = |state: &str| {
            let picture = w.window().take_snapshot().unwrap();
            let mut pixmap = tiny_skia::Pixmap::new(picture.width(), picture.height()).unwrap();
            pixmap.data_mut().copy_from_slice(picture.as_bytes());
            pixmap
                .save_png(dir.join(format!("validation-{state}-{name}-2x.png")))
                .unwrap();
        };
        go(&w, 1, 1);
        open_list(&w);
        save("list");
        key(&w, Key::Escape);
        go(&w, 3, 2);
        w.invoke_run_command(114);
        w.invoke_open_validation();
        save("circles");
        w.invoke_focus_grid();
        go(&w, 3, 2);
        save("hint");
        write(&w, "90");
        key(&w, Key::Return);
        save("question");
        key(&w, Key::Escape);
        let form = w.global::<EntryForm>();
        assert!(form.invoke_run("edit".into(), 1, "".into()));
        save("form");
        // The gap between the buttons must be the same panel color all the
        // way down, even with a field scrolled behind the fixed controls.
        let image = w.window().take_snapshot().unwrap();
        let center = if rtl { 122 } else { 1440 - 122 };
        let pixel = |y: usize| {
            let at = (y * image.width() as usize + center * 2) * 4;
            &image.as_bytes()[at..at + 4]
        };
        let end = (900 - 32 - 10) * 2;
        for y in end - 56..end - 4 {
            assert_eq!(pixel(y), pixel(end - 2), "{name} at {y}");
        }
    }
}
