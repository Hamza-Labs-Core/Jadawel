// SPDX-License-Identifier: MPL-2.0
//! Results that may be out of date: the mark, what it says, and the list.
use i_slint_backend_testing::ElementHandle;
use jadawel_core::{Cell, CellValue, EditSession, Sheet, SourceFormat, Workbook};
use jadawel_slint::{bind_editor, JadawelEditor, OldResults};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, SharedString};

fn cell(value: CellValue, formula: Option<&str>) -> Cell {
    Cell {
        value,
        formula: formula.map(Into::into),
        ..Default::default()
    }
}

/// Two sheets as they come from Excel, with a function that nobody knows here.
fn book(rtl: bool) -> EditSession {
    let mut wb = Workbook::new("a", SourceFormat::Xlsx);
    let names = [["Costs", "Year"], ["التكاليف", "السنة"]][usize::from(rtl)];
    let labels = [
        ["Rent", "Travel", "Forecast", "Total", "Last month"],
        ["الإيجار", "السفر", "التوقع", "المجموع", "الشهر الماضي"],
    ][usize::from(rtl)];
    let mut sheet = Sheet::new(names[0]);
    sheet.right_to_left = rtl;
    for (row, text) in labels.iter().enumerate() {
        sheet.set_cell(row as u32, 0, cell(CellValue::text(*text), None));
    }
    let number = CellValue::Number;
    sheet.set_cell(0, 1, cell(number(1200.), None));
    sheet.set_cell(1, 1, cell(number(300.), None));
    sheet.set_cell(2, 1, cell(number(1650.), Some("MYSTERY(B1,B2)")));
    sheet.set_cell(3, 1, cell(number(3150.), Some("SUM(B1:B3)")));
    sheet.set_cell(4, 1, cell(number(1500.), Some("B1+B2")));
    let mut other = Sheet::new(names[1]);
    other.right_to_left = rtl;
    let formula = format!("'{}'!B4*12", names[0]);
    other.set_cell(6, 2, cell(number(37800.), Some(&formula)));
    wb.sheets = vec![sheet, other];
    EditSession::from_workbook(wb)
}

/// More cells than the list shows at a time.
fn long_book() -> EditSession {
    let mut wb = book(false).workbook().clone();
    for row in 0..450 {
        let formula = cell(CellValue::Number(f64::from(row)), Some("MYSTERY(B1)"));
        wb.sheets[0].set_cell(row, 5, formula);
    }
    EditSession::from_workbook(wb)
}

fn window(session: EditSession, rtl: bool) -> JadawelEditor {
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, session, None).unwrap();
    let size = LogicalSize::new(1440., 900.);
    let window = w.window();
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
    window.set_size(size.to_physical(2.));
    window.dispatch_event(WindowEvent::Resized { size });
    w.show().unwrap();
    w.set_ui_rtl(rtl);
    w.invoke_focus_grid();
    w
}

fn press(w: &JadawelEditor, text: impl Into<SharedString>) {
    let text = text.into();
    let window = w.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

fn plain(text: SharedString) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}

fn rows(w: &JadawelEditor) -> Vec<(String, String)> {
    let rows = w.global::<OldResults>().get_rows();
    let rows = rows.iter();
    rows.map(|row| (plain(row.cell), plain(row.reason)))
        .collect()
}

fn pixels(w: &JadawelEditor) -> Vec<u8> {
    w.get_grid_image().to_rgba8().unwrap().as_bytes().to_vec()
}

/// Pictures for the review in CI.
fn take(w: &JadawelEditor, name: &str, rtl: bool) {
    let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let language = ["en", "ar"][usize::from(rtl)];
    for (dark, page) in [(true, "dark"), (false, "light")] {
        w.set_dark_theme(dark);
        let picture = w.window().take_snapshot().unwrap();
        let mut image = tiny_skia::Pixmap::new(picture.width(), picture.height()).unwrap();
        image.data_mut().copy_from_slice(picture.as_bytes());
        let file = format!("{name}-{language}-{page}-2x.png");
        image.save_png(dir.join(file)).unwrap();
    }
}

#[test]
fn old_results_are_marked_explained_and_listed() {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    for rtl in [false, true] {
        check_online_consent(rtl);
        let w = window(book(rtl), rtl);
        let list = w.global::<OldResults>();
        assert_eq!(list.get_count(), 0);
        assert!(!list.get_complete(), "nothing was worked out yet");
        slint::platform::update_timers_and_animations();
        let height = w.get_grid_height();
        assert!(w.invoke_navigate(1, 1, false)); // B2
        for c in ["4", "0", "0"] {
            press(&w, SharedString::from(c));
        }
        press(&w, Key::Return);
        assert_eq!((list.get_count(), w.get_address().as_str()), (3, "B3"));
        let note = plain(w.get_old_note());
        assert!(note.contains("MYSTERY"), "{note}");
        assert_eq!(note.contains("may be out of date"), !rtl, "{note}");
        // The bar is under the grid and hides no cells. It opens the list.
        assert!(w.get_grid_height() <= height - 36., "{height}");
        let show = [
            "Show the results that may be out of date",
            "اعرض النتائج التي قد تكون قديمة",
        ][usize::from(rtl)];
        let buttons = || ElementHandle::find_by_accessible_label(&w, show).count();
        assert_eq!(buttons(), 1);
        // The mouse says it too, in the middle of the cell.
        let at = (
            w.get_cell_x() + w.get_cell_width() / 2.,
            w.get_cell_y() + w.get_cell_height() / 2.,
        );
        assert_eq!(plain(w.invoke_chart_tip(at.0, at.1)), note);
        press(&w, Key::DownArrow);
        assert!(plain(w.get_old_note()).contains("B3"));
        press(&w, Key::DownArrow);
        assert_eq!(w.get_old_note(), "", "this one has a new result");
        take(&w, "old-results-bar", rtl);

        w.invoke_open_old_results();
        assert!(list.get_open());
        slint::platform::update_timers_and_animations();
        assert_eq!(buttons(), 0, "the list is there");
        // Each reason is there to its end, on as many lines as it needs.
        let first = list.get_rows().row_data(0).unwrap();
        let label = format!("{} · {} · {}", first.cell, first.value, first.reason);
        let mut cards = ElementHandle::find_by_accessible_label(&w, &label);
        let card = cards.next().unwrap().size().height;
        assert!(card > if rtl { 40. } else { 50. }, "{card}");
        let all = rows(&w);
        let year = ["Year!C7", "السنة!C7"][usize::from(rtl)];
        let cells: Vec<&str> = all.iter().map(|(cell, _)| cell.as_str()).collect();
        assert_eq!(cells, ["B3", "B4", year]);
        assert!(
            all[0].1.contains("MYSTERY") && all[1].1.contains("B3"),
            "{all:?}"
        );
        take(&w, "old-results", rtl);

        // Down to the last one, which is on the other sheet.
        press(&w, Key::End);
        press(&w, Key::Return);
        assert_eq!((w.get_active_sheet(), w.get_address().as_str()), (1, "C7"));
        assert!(list.get_open());
        assert_eq!(rows(&w)[2].0, "C7", "it is on this sheet now");
        press(&w, Key::Escape);
        assert!(w.get_grid_has_focus());

        // With a formula that is known, nothing is left, and no cell has a mark.
        assert!(list.invoke_go(0));
        assert_eq!((w.get_active_sheet(), w.get_address().as_str()), (0, "B3"));
        let marked = pixels(&w);
        for c in "=1650".chars() {
            press(&w, SharedString::from(c));
        }
        press(&w, Key::Return);
        press(&w, Key::UpArrow);
        assert_eq!(list.get_count(), 0);
        assert!(list.get_complete());
        assert!(rows(&w).is_empty());
        assert_ne!(pixels(&w), marked);
    }

    // A message at the bottom does not hide the active cell.
    let w = window(long_book(), false);
    let last = ((w.get_grid_height() - 24.) / 24.) as i32 - 1;
    assert!(w.invoke_navigate(last, 1, false));
    let height = w.get_grid_height();
    w.set_message("A message about something".into());
    slint::platform::update_timers_and_animations();
    assert!(w.get_grid_height() < height);
    let end = w.get_cell_y() + w.get_cell_height();
    assert!(end <= w.get_grid_height() + 1., "{end}");

    // Every cell can be reached in a long list.
    let w = window(long_book(), false);
    let list = w.global::<OldResults>();
    assert!(w.invoke_navigate(0, 1, false)); // B1
    press(&w, "7");
    press(&w, Key::Return);
    let count = list.get_count();
    assert_eq!(count, 453);
    w.invoke_open_old_results();
    assert_eq!((rows(&w).len(), list.get_start()), (200, 0));
    assert_eq!(list.get_place(), "1–200 of 453");
    press(&w, Key::PageDown);
    assert_eq!((rows(&w).len(), list.get_start()), (200, 200));
    press(&w, Key::UpArrow);
    assert_eq!(
        list.get_start(),
        0,
        "up from the first one is the page before"
    );
    press(&w, Key::DownArrow);
    assert_eq!(list.get_start(), 200);
    press(&w, Key::End);
    assert_eq!((rows(&w).len(), list.get_start()), (53, 400));
    assert_eq!(list.get_place(), "401–453 of 453");
    press(&w, Key::Return);
    assert_eq!((w.get_active_sheet(), w.get_address().as_str()), (1, "C7"));
}

/// The test handler records consent without opening a browser.
fn check_online_consent(rtl: bool) {
    let mut wb = Workbook::new("Online", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Online");
    sheet.right_to_left = rtl;
    let address = "https://example.org/photo.png";
    sheet.set_cell(0, 0, cell(CellValue::text(address), None));
    sheet.set_cell(
        1,
        0,
        cell(CellValue::text("Photo"), Some("_xlfn.IMAGE(A1)")),
    );
    sheet.set_cell(
        2,
        0,
        cell(CellValue::Number(42.), Some("_xlfn.WEBSERVICE(A1)")),
    );
    sheet.set_cell(
        3,
        0,
        cell(
            CellValue::text("Local"),
            Some(r#"IMAGE("file:///photo.png")"#),
        ),
    );
    wb.sheets.push(sheet);
    let w = window(EditSession::from_workbook(wb), rtl);
    let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = opened.clone();
    w.on_open_picture(move |url| record.borrow_mut().push(url.to_string()));
    assert!(w.invoke_navigate(1, 0, false));
    assert_eq!(w.get_picture_address(), address);
    assert!(w.get_old_note().contains("F7"));
    press(&w, Key::F7);
    assert_eq!(w.get_dialog(), "online");
    assert_eq!(w.get_online_address(), address);
    press(&w, Key::Escape);
    assert!(opened.borrow().is_empty());
    w.invoke_focus_grid();
    press(&w, Key::F7);
    press(&w, Key::Tab);
    press(&w, Key::Return);
    assert_eq!(opened.borrow().as_slice(), [address]);
    assert!(w.invoke_navigate(1, 0, false));
    assert_eq!(w.get_address(), "A3");
    let note = plain(w.get_old_note());
    assert!(note.contains("WEBSERVICE") && note.contains(if rtl { "إكسل" } else { "Excel" }));
    assert!(w.invoke_navigate(1, 0, false));
    assert_eq!(w.get_address(), "A4");
    assert!(w.get_picture_address().is_empty());
    press(&w, Key::F7);
    assert_eq!(w.get_dialog(), "");
    assert_eq!(opened.borrow().len(), 1);
    w.hide().unwrap();
}
