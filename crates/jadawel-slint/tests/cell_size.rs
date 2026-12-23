//! Row heights and column widths, with the pointer on the headers and with the keyboard.
use jadawel_core::write::write_xlsx;
use jadawel_core::{parse_bytes, EditSession, SecurityLimits};
use jadawel_slint::{bind_editor, CellFormat, CellSize, EditAction as A, JadawelEditor};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, SharedString};

const LONG: &str = "a text that is much longer than the column is wide";

fn editor(session: EditSession) -> JadawelEditor {
    i_slint_backend_testing::init_no_event_loop();
    window(session)
}

fn window(session: EditSession) -> JadawelEditor {
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, session, None).unwrap();
    w.window().set_size(LogicalSize::new(1440., 1000.));
    w.show().unwrap();
    w.set_ui_rtl(false);
    w.invoke_focus_grid();
    w
}

fn press(w: &JadawelEditor, key: impl Into<SharedString>) {
    let text = key.into();
    let window = w.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

fn with(w: &JadawelEditor, held: &[Key], key: &str) {
    let window = w.window();
    for key in held {
        window.dispatch_event(WindowEvent::KeyPressed {
            text: (*key).into(),
        });
    }
    press(w, key);
    for key in held {
        window.dispatch_event(WindowEvent::KeyReleased {
            text: (*key).into(),
        });
    }
}

fn write(w: &JadawelEditor, text: &str) {
    for c in text.chars() {
        press(w, SharedString::from(c));
    }
}

fn input(w: &JadawelEditor, raw: &str) {
    w.set_draft(raw.into());
    assert!(w.invoke_action(A::Commit, 0));
}

fn command(w: &JadawelEditor, name: &str) {
    with(w, &[Key::Control], "k");
    write(w, name);
    press(w, Key::Return);
}

fn undo(w: &JadawelEditor) {
    assert!(w.invoke_action(A::Undo, 0));
}

/// Go to a cell.
fn go(w: &JadawelEditor, row: i32, col: i32) {
    let home: SharedString = Key::Home.into();
    with(w, &[Key::Control], &home);
    assert_eq!(w.get_address(), "A1");
    if (row, col) != (0, 0) {
        assert!(w.invoke_navigate(row, col, false));
    }
}

fn sizes(w: &JadawelEditor, row: i32, col: i32) -> (f32, f32) {
    go(w, row, col);
    let size = w.global::<CellSize>();
    let number = |text: SharedString| text.parse().unwrap();
    (number(size.get_width()), number(size.get_height()))
}

struct Pointer<'a>(&'a JadawelEditor);

impl Pointer<'_> {
    /// A point of the grid, from its top left corner.
    fn at(&self, x: f32, y: f32) -> LogicalPosition {
        LogicalPosition::new(self.0.get_grid_x() + x, self.0.get_grid_y() + y)
    }
    fn to(&self, x: f32, y: f32) {
        let position = self.at(x, y);
        let window = self.0.window();
        window.dispatch_event(WindowEvent::PointerMoved { position });
    }
    fn down(&self, x: f32, y: f32, button: PointerEventButton) {
        self.to(x, y);
        let position = self.at(x, y);
        let window = self.0.window();
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
    }
    fn up(&self, x: f32, y: f32, button: PointerEventButton) {
        let position = self.at(x, y);
        let window = self.0.window();
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
    }
    fn drag(&self, from: (f32, f32), to: (f32, f32)) {
        self.down(from.0, from.1, PointerEventButton::Left);
        self.to((from.0 + to.0) / 2., (from.1 + to.1) / 2.);
        self.to(to.0, to.1);
        self.up(to.0, to.1, PointerEventButton::Left);
    }
    fn click(&self, x: f32, y: f32, button: PointerEventButton) {
        // Far enough in time from the last one to not be a double click.
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
        self.down(x, y, button);
        self.up(x, y, button);
    }
}

/// The edges of the columns in the headers, from left to right, and of the rows.
fn edges(w: &JadawelEditor) -> (Vec<f32>, Vec<f32>) {
    let size = w.global::<CellSize>();
    let find = |to: f32, place: &dyn Fn(f32) -> i32, kind: i32| {
        let mut found = Vec::new();
        let mut run: Option<f32> = None;
        for at in 0..to as i32 {
            let at = at as f32 + 0.5;
            match (place(at) == kind, run) {
                (true, None) => run = Some(at),
                (false, Some(from)) => {
                    found.push((from + at) / 2.);
                    run = None;
                }
                _ => {}
            }
        }
        found
    };
    let side = if w.get_sheet_rtl() {
        w.get_grid_width() - 4.
    } else {
        4.
    };
    (
        find(w.get_grid_width(), &|x| size.invoke_place(x, 4.), 2),
        find(400., &|y| size.invoke_place(side, y), 3),
    )
}

#[test]
fn dragging_an_edge_sizes_every_selected_line() {
    let w = editor(EditSession::new_blank(false));
    let usual = sizes(&w, 0, 0);
    let pointer = Pointer(&w);
    let (x, y) = edges(&w);
    let (column, row) = (x[1] - x[0], y[1] - y[0]);

    // One column. The line under the pointer says the size before it is let go.
    pointer.down(x[1], 4., PointerEventButton::Left);
    pointer.to(x[1] + 50., 4.);
    let size = w.global::<CellSize>();
    assert!(size.get_sizing() && size.get_guide_column());
    assert!(size.get_guide_text().contains("pixels"));
    pointer.up(x[1] + 50., 4., PointerEventButton::Left);
    assert!(!size.get_sizing() && !size.get_held());
    let wide = sizes(&w, 0, 1).0;
    assert!((wide - usual.0 - 50. / 7.).abs() < 0.02, "{wide}");
    assert_eq!(sizes(&w, 0, 0).0, usual.0);
    assert_eq!(sizes(&w, 0, 2).0, usual.0);
    undo(&w);
    assert_eq!(sizes(&w, 0, 1).0, usual.0);

    // Three at once, selected by dragging over their headers.
    pointer.drag((x[0] + column / 2., 4.), (x[2] + column / 2., 4.));
    assert_eq!(size.get_whole(), 1);
    pointer.drag((x[2], 4.), (x[2] + 20., 4.));
    for col in 1..=3 {
        assert!(sizes(&w, 0, col).0 > usual.0 + 2., "{col}");
    }
    assert_eq!(sizes(&w, 0, 4).0, usual.0);
    undo(&w);
    assert_eq!(sizes(&w, 0, 2).0, usual.0);

    // Rows, and a drag to nothing hides.
    pointer.drag((4., y[0]), (4., y[0] + 30.));
    assert!((sizes(&w, 0, 0).1 - usual.1 - 22.5).abs() < 0.02);
    undo(&w);
    pointer.drag((4., y[1]), (4., y[1] - row - 10.));
    go(&w, 0, 0);
    assert!(w.invoke_navigate(1, 0, false));
    assert_eq!(w.get_address(), "A3");
    undo(&w);

    // Escape lets go of an edge without a change.
    pointer.down(x[0], 4., PointerEventButton::Left);
    pointer.to(x[0] + 40., 4.);
    press(&w, Key::Escape);
    pointer.up(x[0] + 40., 4., PointerEventButton::Left);
    assert_eq!(sizes(&w, 0, 0).0, usual.0);
}

#[test]
fn arabic_sheets_are_sized_from_the_other_side() {
    let w = editor(EditSession::new_blank(true));
    w.set_ui_rtl(true);
    let usual = sizes(&w, 0, 0);
    let (x, _) = edges(&w);
    // The last edge on the screen is that of the first column.
    let first = *x.last().unwrap();
    Pointer(&w).drag((first, 4.), (first - 70., 4.));
    assert!((sizes(&w, 0, 0).0 - usual.0 - 10.).abs() < 0.02);
    assert_eq!(sizes(&w, 0, 1).0, usual.0);
    let size = w.global::<CellSize>();
    let (x, _) = edges(&w);
    assert!(size.invoke_press(*x.last().unwrap(), 4., false));
    size.invoke_drag(x.last().unwrap() - 20., 4.);
    assert!(size.get_guide_text().contains("العرض"));
    size.invoke_cancel();
    assert!(!size.get_sizing());
}

#[test]
fn a_double_click_on_an_edge_fits_the_column() {
    let w = editor(EditSession::new_blank(false));
    input(&w, LONG);
    let usual = sizes(&w, 0, 1).0;
    let (x, _) = edges(&w);
    let pointer = Pointer(&w);
    for _ in 0..2 {
        pointer.down(x[0], 4., PointerEventButton::Left);
        pointer.up(x[0], 4., PointerEventButton::Left);
    }
    assert!(sizes(&w, 0, 0).0 > 3. * usual);
    assert!(!w.get_editing_active());
    undo(&w);
    assert_eq!(sizes(&w, 0, 0).0, usual);
}

#[test]
fn the_menu_of_a_header_works_with_pointer_and_keys() {
    let w = editor(EditSession::new_blank(false));
    input(&w, "1");
    let (x, _) = edges(&w);
    let pointer = Pointer(&w);
    pointer.click(x[0] + 20., 4., PointerEventButton::Right);
    assert!(w.get_editing_active(), "the menu is open");
    assert_eq!(w.global::<CellSize>().get_whole(), 1);
    // Insert, delete, width, fit, then hide.
    for _ in 0..5 {
        press(&w, Key::DownArrow);
    }
    press(&w, Key::Return);
    assert!(!w.get_editing_active() && w.get_grid_has_focus());
    go(&w, 0, 0);
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(w.get_address(), "C1");

    // Escape closes it, and so does a press elsewhere.
    pointer.click(x[0] - 20., 4., PointerEventButton::Right);
    press(&w, Key::Escape);
    assert!(!w.get_editing_active() && w.get_grid_has_focus());
    pointer.click(x[0] - 20., 4., PointerEventButton::Right);
    pointer.click(600., 500., PointerEventButton::Left);
    assert!(!w.get_editing_active());

    // The menu key opens the menu of a selected row.
    go(&w, 0, 0);
    with(&w, &[Key::Shift], " ");
    assert_eq!(w.global::<CellSize>().get_whole(), 2);
    press(&w, Key::Menu);
    assert!(w.get_editing_active());
    press(&w, Key::DownArrow);
    press(&w, Key::Return);
    assert_eq!(w.get_display_value(), "", "a row was inserted above");
    undo(&w);
    // On the cells it does nothing.
    pointer.click(600., 500., PointerEventButton::Right);
    assert!(!w.get_editing_active());
}

#[test]
fn exact_sizes_are_typed_in_the_dialog() {
    let w = editor(EditSession::new_blank(false));
    command(&w, "Column width");
    assert_eq!(w.get_dialog(), "size");
    // The size is selected, so typing replaces it.
    write(&w, "20");
    press(&w, Key::Return);
    assert_eq!(w.get_dialog(), "");
    assert!(w.get_grid_has_focus());
    assert_eq!(sizes(&w, 0, 0).0, 20.);
    command(&w, "Row height");
    write(&w, "410");
    press(&w, Key::Return);
    assert_eq!(
        w.get_dialog(),
        "size",
        "a wrong height stays to be corrected"
    );
    assert!(w.get_message().contains("409.5"));
    press(&w, Key::Escape);
    let size = w.global::<CellSize>();
    assert!(size.invoke_apply("height".into(), "٣٠".into()));
    assert_eq!(sizes(&w, 0, 0).1, 30.);
    for wrong in ["", "-1", "256", "wide"] {
        assert!(!size.invoke_apply("width".into(), wrong.into()), "{wrong}");
    }
    w.set_ui_rtl(true);
    assert!(!size.invoke_apply("width".into(), "x".into()));
    assert!(w.get_message().contains("عرض عمود"));
    // Tab stays in the dialog.
    w.set_ui_rtl(false);
    command(&w, "Row height");
    for _ in 0..7 {
        press(&w, Key::Tab);
        assert_eq!(w.get_dialog(), "size");
    }
    press(&w, Key::Escape);
    assert!(w.get_grid_has_focus());
}

#[test]
fn shortcuts_hide_and_show_lines() {
    let w = editor(EditSession::new_blank(false));
    go(&w, 1, 1);
    let step = |rows: i32, cols: i32| {
        go(&w, 0, 0);
        w.invoke_navigate(rows, cols, false);
        w.get_address()
    };
    with(&w, &[Key::Control], "9");
    assert_eq!(step(1, 0), "A3");
    // Hidden rows between the selected ones, or beside them, come back.
    with(&w, &[Key::Control, Key::Shift], "(");
    assert_eq!(step(1, 0), "A2");
    go(&w, 1, 1);
    with(&w, &[Key::Control], "0");
    assert_eq!(step(0, 1), "C1");
    with(&w, &[Key::Control, Key::Shift], ")");
    assert_eq!(step(0, 1), "B1");
    // On an Arabic keyboard, the bracket of the other key arrives.
    go(&w, 1, 1);
    with(&w, &[Key::Control], "9");
    with(&w, &[Key::Control, Key::Shift], ")");
    assert_eq!(step(1, 0), "A2");
    go(&w, 1, 1);
    with(&w, &[Key::Control], "0");
    with(&w, &[Key::Control, Key::Shift], "(");
    assert_eq!(step(0, 1), "B1");
    // The whole sheet cannot be hidden.
    with(&w, &[Key::Control], "a");
    with(&w, &[Key::Control], "9");
    assert!(w.get_message().contains("at least one row"));
}

#[test]
fn whole_columns_are_formatted_and_wrapped() {
    let w = editor(EditSession::new_blank(false));
    input(&w, LONG);
    let usual = sizes(&w, 1, 0).1;
    go(&w, 0, 0);
    command(&w, "Wrap text");
    assert!(w.global::<CellFormat>().get_wrap());
    assert!(sizes(&w, 0, 0).1 > 1.9 * usual);
    undo(&w);
    assert_eq!(sizes(&w, 0, 0).1, usual);

    with(&w, &[Key::Control], " ");
    assert_eq!(w.global::<CellSize>().get_whole(), 1);
    assert_eq!(w.get_count(), "1", "only filled cells count");
    assert!(w.invoke_action(A::Bold, 0), "{}", w.get_message());
    go(&w, 500, 0);
    assert!(w.get_bold(), "empty cells of the column too");
    go(&w, 500, 1);
    assert!(!w.get_bold());
    // As many columns are inserted as are selected.
    go(&w, 0, 0);
    with(&w, &[Key::Control], " ");
    w.invoke_navigate(0, 1, true);
    assert!(w.invoke_action(A::InsertCol, 0), "{}", w.get_message());
    go(&w, 0, 2);
    assert_eq!(w.get_draft(), LONG);
}

#[test]
fn sizes_reach_the_file() {
    let mut session = EditSession::new_blank(false);
    session.set_cell_input(0, 0, 0, "1").unwrap();
    session.hide_rows(0, 4..=4).unwrap();
    let w = editor(session);
    let size = w.global::<CellSize>();
    assert!(size.invoke_apply("width".into(), "25".into()));
    assert!(size.invoke_apply("height".into(), "45".into()));
    let path = std::env::temp_dir().join(format!("jadawel-sizes-{}.xlsx", std::process::id()));
    w.set_parameter(path.to_string_lossy().as_ref().into());
    assert!(w.invoke_action(A::Export, 0), "{}", w.get_message());
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let open =
        |bytes: &[u8]| parse_bytes(bytes, Some("sizes.xlsx"), &SecurityLimits::default()).unwrap();
    let book = open(&bytes);
    let again = open(&write_xlsx(&book).unwrap());
    for sheet in [&book.sheets[0], &again.sheets[0]] {
        assert!((sheet.col_width_px(0) - 180.).abs() < 1.);
        assert_eq!(sheet.row_height_px(0), 60.);
        assert!(sheet.is_row_hidden(4) && !sheet.is_row_hidden(5));
    }
}

/// Pictures for the review, at twice the size.
#[test]
fn pictures_of_the_sizes() {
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
        let mut session = EditSession::new_blank(rtl);
        let rows = if rtl {
            [
                ["الفرع", "ملاحظات"],
                ["النخيل", "زيادة في عدد الزوار خلال شهر رمضان"],
                ["الواحة", "أعمال صيانة"],
            ]
        } else {
            [
                ["Branch", "Notes"],
                ["Palm", "More visitors than usual during Ramadan"],
                ["Oasis", "Maintenance"],
            ]
        };
        for (r, row) in rows.iter().enumerate() {
            for (c, text) in row.iter().enumerate() {
                session.set_cell_input(0, r as u32, c as u32, text).unwrap();
            }
        }
        session.hide_rows(0, 5..=6).unwrap();
        let w = window(session);
        w.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
        // The test adapter takes the physical size, and the logical one apart.
        let size = LogicalSize::new(1440., 900.);
        w.window().set_size(size.to_physical(2.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        w.set_ui_rtl(rtl);
        w.set_dark_theme(dark);
        let save = |state: &str| {
            let picture = w.window().take_snapshot().unwrap();
            let mut pixmap = tiny_skia::Pixmap::new(picture.width(), picture.height()).unwrap();
            pixmap.data_mut().copy_from_slice(picture.as_bytes());
            pixmap
                .save_png(dir.join(format!("sizes-{state}-{name}-2x.png")))
                .unwrap();
        };
        let cells = w.global::<CellSize>();
        go(&w, 1, 1);
        assert!(cells.invoke_apply("width".into(), "18".into()));
        assert!(w
            .global::<CellFormat>()
            .invoke_apply("wrap".into(), "".into()));
        let (x, _) = edges(&w);
        let (edge, by) = if rtl {
            (x[x.len() - 2], -36.)
        } else {
            (x[1], 36.)
        };
        assert!(cells.invoke_press(edge, 4., false));
        cells.invoke_drag(edge + by, 4.);
        save("drag");
        cells.invoke_cancel();
        Pointer(&w).click(
            edge + if rtl { 30. } else { -30. },
            4.,
            PointerEventButton::Right,
        );
        press(&w, Key::DownArrow);
        save("menu");
        press(&w, Key::Escape);
        w.invoke_open_size(true);
        save("dialog");
        press(&w, Key::Escape);
    }
}
