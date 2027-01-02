//! The table dialog: what it finds, what it makes, and the keyboard.
#[path = "support/platform.rs"]
mod test_platform;

use i_slint_backend_testing::ElementHandle;
use jadawel_core::edit::TableSetup;
use jadawel_core::model::MergedRange;
use jadawel_core::EditSession;
use jadawel_slint::{bind_editor, EditAction as A, JadawelEditor, TableForm};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, SharedString};

const SALES: &[&[&str]] = &[
    &["Branch", "January", "February", "March"],
    &["Harbour Walk", "48500", "51600", "54200"],
    &["Market Square", "38600", "41300", "42700"],
    &["Old Town", "32400", "33600", "38100"],
    &["Palm Court", "29500", "31600", "34200"],
];
const SALES_AR: &[&[&str]] = &[
    &["الفرع", "يناير", "فبراير", "مارس"],
    &["العليا", "48500", "51600", "54200"],
    &["الملقا", "38600", "41300", "42700"],
    &["الياسمين", "32400", "33600", "38100"],
    &["النرجس", "29500", "31600", "34200"],
];

fn write_rows(session: &mut EditSession, at: (u32, u32), rows: &[&[&str]]) {
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            let (row, col) = (at.0 + r as u32, at.1 + c as u32);
            session.set_cell_input(0, row, col, text).unwrap();
        }
    }
}

fn sales() -> EditSession {
    let mut session = EditSession::new_blank(false);
    write_rows(&mut session, (0, 0), SALES);
    session
}

fn editor(session: EditSession) -> JadawelEditor {
    test_platform::init_platform(false);
    window(session)
}

fn window(session: EditSession) -> JadawelEditor {
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, session, None).unwrap();
    w.window().set_size(LogicalSize::new(1440., 900.));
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

fn with(w: &JadawelEditor, held: Key, key: impl Into<SharedString>) {
    let window = w.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: held.into() });
    press(w, key);
    window.dispatch_event(WindowEvent::KeyReleased { text: held.into() });
}

fn typed(w: &JadawelEditor, row: i32, col: i32) -> String {
    w.invoke_focus_grid();
    with(w, Key::Control, Key::Home);
    if (row, col) != (0, 0) {
        assert!(w.invoke_navigate(row, col, false));
    }
    w.get_draft().to_string()
}

fn shown(w: &JadawelEditor, label: &str) -> bool {
    ElementHandle::find_by_accessible_label(w, label).any(|e| e.size().width > 0.)
}

#[test]
fn one_cell_brings_the_block_around_it() {
    let w = editor(sales());
    assert!(w.invoke_navigate(2, 1, false));
    let form = w.global::<TableForm>();
    assert!(!form.get_inside());
    with(&w, Key::Control, "t");
    assert!(shown(&w, "Format as table") && shown(&w, "Banded rows"));
    assert!(!form.get_existing());
    assert_eq!(form.get_cells(), "A1:D5");
    assert_eq!(form.get_name(), "Table1");
    assert!(form.get_header() && form.get_row_bands() && !form.get_total());
    assert_eq!(form.get_layouts().row_count(), 6);
    assert!(form.get_preview().size().width > 0);
    // Every layout shows the table in its own way.
    let pictures: Vec<_> = form
        .get_layouts()
        .iter()
        .map(|tile| tile.picture.to_rgba8().unwrap().as_bytes().to_vec())
        .collect();
    for (i, a) in pictures.iter().enumerate() {
        assert!(pictures[i + 1..].iter().all(|b| a != b), "layout {i}");
    }
    form.set_total(true);
    press(&w, Key::Return);
    assert!(!shown(&w, "Banded rows"));
    assert!(form.get_inside());
    assert_eq!(typed(&w, 5, 0), "Total");
    assert_eq!(typed(&w, 5, 3), "=SUBTOTAL(109,Table1[March])");
    // All of it is one step.
    assert!(w.invoke_action(A::Undo, 0));
    assert_eq!(typed(&w, 5, 0), "");
    assert!(!form.get_inside());
}

#[test]
fn a_table_that_is_there_is_changed_and_taken_away() {
    let w = editor(sales());
    with(&w, Key::Control, "l");
    press(&w, Key::Return);
    let form = w.global::<TableForm>();
    assert!(form.get_inside());
    with(&w, Key::Control, "t");
    assert!(form.get_existing() && shown(&w, "Convert to range"));
    assert_eq!(form.get_cells(), "A1:D5");
    form.set_name("Not a name".into());
    assert!(!form.invoke_apply());
    assert!(w.get_message().contains("spaces"), "{}", w.get_message());
    assert!(shown(&w, "Banded rows"));
    form.set_name("Sales".into());
    form.set_header(false);
    assert!(form.invoke_apply());
    press(&w, Key::Escape);
    assert_eq!(typed(&w, 0, 0), "");
    assert_eq!(typed(&w, 1, 0), "Harbour Walk");
    with(&w, Key::Control, "t");
    assert_eq!(form.get_name(), "Sales");
    assert_eq!(form.get_cells(), "A2:D5");
    assert!(form.invoke_convert());
    press(&w, Key::Escape);
    assert!(!form.get_inside());
    // There is no table here any more.
    assert!(!form.invoke_convert());
    assert_eq!(w.get_message(), "Select a cell in a table.");
}

#[test]
fn the_styles_of_excel_are_listed_and_kept() {
    let mut session = sales();
    session
        .format_as_table(
            0,
            MergedRange::clamped(0, 0, 4, 3),
            &TableSetup {
                name: String::new(),
                header_row: true,
                total_row: false,
                banded_rows: true,
                banded_columns: false,
                first_column: false,
                last_column: false,
                style: Some("TableStyleMedium2".into()),
                total_label: String::new(),
            },
        )
        .unwrap();
    let w = editor(session);
    let form = w.global::<TableForm>();
    with(&w, Key::Control, "t");
    assert!(form.get_excel());
    let styles = form.get_styles();
    // None, then the 60 of Excel.
    assert_eq!(styles.row_count(), 61);
    let chosen = styles.row_data(form.get_style() as usize).unwrap();
    assert_eq!(chosen.name, "Medium 2");
    // The arrow keys go through them.
    press(&w, Key::RightArrow);
    let next = styles.row_data(form.get_style() as usize).unwrap();
    assert_eq!(next.name, "Medium 3");
    press(&w, Key::Return);
    with(&w, Key::Control, "t");
    let now = form.get_styles().row_data(form.get_style() as usize);
    assert_eq!(now.unwrap().name, "Medium 3");
}

#[test]
fn the_pictures_follow_the_dark_page() {
    let w = editor(sales());
    w.set_dark_theme(true);
    w.invoke_open_table();
    let paper = |w: &JadawelEditor| {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
        let form = w.global::<TableForm>();
        let layout = form.get_layouts().row_data(0).unwrap().picture;
        [form.get_preview(), layout].map(|picture| picture.to_rgba8_premultiplied().unwrap())
    };
    let has = |pixels: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, color: [u8; 3]| {
        let bytes = pixels.as_bytes().as_chunks::<4>().0;
        bytes.iter().any(|pixel| pixel[..3] == color)
    };
    for (shade, color) in [(1, [57, 58, 60]), (2, [52, 61, 72])] {
        w.set_page_shade(shade);
        for picture in paper(&w) {
            assert!(has(&picture, color), "page {shade}");
        }
    }
}

#[test]
fn tab_stays_in_the_dialog() {
    let w = editor(sales());
    with(&w, Key::Control, "t");
    for _ in 0..20 {
        press(&w, Key::Tab);
        assert!(!w.get_grid_has_focus());
    }
    for _ in 0..20 {
        with(&w, Key::Shift, Key::Backtab);
        assert!(!w.get_grid_has_focus());
    }
    press(&w, Key::Escape);
    assert!(w.get_grid_has_focus());
    assert!(!w.global::<TableForm>().get_inside());
}

#[test]
fn numbers_alone_get_a_header_only_when_asked() {
    let mut session = EditSession::new_blank(false);
    write_rows(&mut session, (0, 0), &[&["1", "2"], &["3", "4"]]);
    let w = editor(session);
    let form = w.global::<TableForm>();
    with(&w, Key::Control, "t");
    assert!(!form.get_header());
    assert!(form.invoke_apply());
    press(&w, Key::Escape);
    assert_eq!(typed(&w, 0, 0), "1");
}

/// A sheet with a table in each of several looks.
fn sample(rtl: bool) -> EditSession {
    let mut session = EditSession::new_blank(rtl);
    let rows = if rtl { SALES_AR } else { SALES };
    let looks = [
        ("Green Titles", (0, 0)),
        ("Violet Columns", (0, 5)),
        ("Blue Strong", (8, 0)),
        ("Ochre Soft", (8, 5)),
        ("Slate Rules", (16, 0)),
        ("Teal Grid", (16, 5)),
    ];
    for (look, (row, col)) in looks {
        write_rows(&mut session, (row, col), rows);
        session
            .format_as_table(
                0,
                MergedRange::clamped(row, col, row + 4, col + 3),
                &TableSetup {
                    name: String::new(),
                    header_row: true,
                    total_row: true,
                    banded_rows: true,
                    banded_columns: false,
                    first_column: look.ends_with("Titles"),
                    last_column: false,
                    style: Some(format!("Jadawel {look}")),
                    total_label: if rtl { "الإجمالي" } else { "Total" }.into(),
                },
            )
            .unwrap();
    }
    session.fit_cols(0, 0..=8).unwrap();
    session
}

/// Pictures for the review, at twice the size.
#[test]
fn pictures_of_the_dialog() {
    let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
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
        let w = window(sample(rtl));
        w.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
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
                .save_png(dir.join(format!("tables-{state}-{name}-2x.png")))
                .unwrap();
        };
        save("sheet");
        with(&w, Key::Control, "t");
        assert!(w.global::<TableForm>().get_existing());
        save("dialog");
        let excel = if rtl { "أنماط Excel" } else { "Excel" };
        ElementHandle::find_by_accessible_label(&w, excel)
            .next()
            .unwrap()
            .invoke_accessible_default_action();
        save("excel");
    }
}

/// The message of the dialog has lines enough for all of its text, and the preview is below it.
fn all_of_it_fits(w: &JadawelEditor) {
    let message = w.get_message();
    let label = ElementHandle::find_by_accessible_label(w, &message)
        .find(|label| label.size().width == 520.)
        .expect("the message in the dialog");
    // Letters of 11 px are about 6 px wide, and their lines 15 px high.
    let lines = (label.size().height / 15.).floor();
    let wanted = message.chars().count() as f32 * 7. / label.size().width;
    assert!(lines >= wanted.ceil(), "{message}: {lines} lines");
}

#[test]
fn a_table_that_would_lose_something_is_refused_with_a_reason() {
    for (input, english, arabic) in [
        ("=SEQUENCE(3)", "show results of one formula", "صيغة واحدة"),
        ("=\"Q\"&1", "turn off the header row", "ألغِ صف العناوين"),
        ("Net\u{b}Price", "hidden character", "رمز مخفي"),
    ] {
        let mut session = EditSession::new_blank(false);
        write_rows(&mut session, (0, 0), &[&["Name", ""], &["a", ""]]);
        session.set_cell_input(0, 0, 1, input).unwrap();
        let w = editor(session);
        let form = w.global::<TableForm>();
        with(&w, Key::Control, "t");
        assert!(form.get_header());
        assert!(form.get_preview().size().width > 0, "{input:?}");
        assert!(!form.invoke_apply());
        assert!(w.get_message().contains(english), "{}", w.get_message());
        all_of_it_fits(&w);
        // The dialog is still there, to choose something else.
        assert!(shown(&w, "Banded rows"));
        w.set_ui_rtl(true);
        assert!(!form.invoke_apply());
        assert!(w.get_message().contains(arabic), "{}", w.get_message());
        all_of_it_fits(&w);
        w.set_ui_rtl(false);
        press(&w, Key::Escape);
        assert!(!form.get_inside());
        assert_eq!(typed(&w, 0, 1), input);
    }
}
