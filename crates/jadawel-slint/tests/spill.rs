//! Results that fill several cells, as the editor shows them.
#[path = "support/platform.rs"]
mod test_platform;

use i_slint_backend_testing::ElementHandle;
use jadawel_core::model::Color;
use jadawel_core::{EditSession, StylePatch};
use jadawel_slint::{bind_editor, JadawelEditor};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};

const HEAD: [[&str; 6]; 2] = [
    ["Fruit", "Season", "Boxes", "More than 200", "", ""],
    ["الفاكهة", "الموسم", "الصناديق", "أكثر من 200", "", ""],
];
const FRUIT: [[[&str; 3]; 7]; 2] = [
    [
        ["Figs", "Summer", "320"],
        ["Dates", "Autumn", "540"],
        ["Oranges", "Winter", "180"],
        ["Grapes", "Summer", "410"],
        ["Apples", "Autumn", "260"],
        ["Lemons", "Winter", "150"],
        ["Pears", "Autumn", "230"],
    ],
    [
        ["تين", "الصيف", "320"],
        ["تمر", "الخريف", "540"],
        ["برتقال", "الشتاء", "180"],
        ["عنب", "الصيف", "410"],
        ["تفاح", "الخريف", "260"],
        ["ليمون", "الشتاء", "150"],
        ["كمثرى", "الخريف", "230"],
    ],
];

/// A list, its rows over 200 in order, and the seasons once.
fn sample(rtl: bool) -> EditSession {
    let mut s = EditSession::new_blank(rtl);
    let language = usize::from(rtl);
    let mut put = |row: usize, col: usize, text: &str| {
        s.set_cell_input(0, row as u32, col as u32, text).unwrap();
    };
    for (col, text) in HEAD[language].iter().enumerate() {
        put(1, 1 + col + usize::from(col > 2), text);
    }
    for (row, cells) in FRUIT[language].iter().enumerate() {
        for (col, text) in cells.iter().enumerate() {
            put(2 + row, 1 + col, text);
        }
    }
    put(2, 5, "=SORT(FILTER(B3:D9,D3:D9>200),3,-1)");
    put(1, 9, ["Seasons", "المواسم"][language]);
    put(2, 9, "=UNIQUE(C3:C9)");
    let head = StylePatch {
        bold: Some(true),
        fill_color: Some(Some(Color::rgb(231, 240, 253))),
        ..Default::default()
    };
    for (from, to) in [(1, 3), (5, 7), (9, 9)] {
        s.set_range_style(0, 1, from, 1, to, &head).unwrap();
    }

    s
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

fn write(w: &JadawelEditor, text: &str) {
    for c in text.chars() {
        press(w, c);
    }
    press(w, Key::Return);
}

fn labelled(w: &JadawelEditor, label: &str) -> bool {
    ElementHandle::find_by_accessible_label(w, label)
        .next()
        .is_some()
}

#[test]
fn a_filled_cell_says_where_its_formula_is() {
    test_platform::init_platform(false);
    let w = window(EditSession::new_blank(false));
    write(&w, "=SEQUENCE(3)");
    assert_eq!(
        (w.get_address().as_str(), w.get_draft().as_str()),
        ("A2", "2")
    );
    assert_eq!(w.get_filled_from(), "A1");
    assert!(labelled(&w, "A2 Filled by the formula in A1 "));
    // Going in and out without a change keeps the result.
    press(&w, Key::F2);
    press(&w, Key::Return);
    assert_eq!(
        (w.get_address().as_str(), w.get_draft().as_str()),
        ("A3", "3")
    );
    press(&w, Key::UpArrow);
    press(&w, Key::UpArrow);
    assert_eq!(w.get_filled_from(), "");
    assert_eq!(w.get_draft(), "=SEQUENCE(3)");
    // Something in the way, and out of it again.
    press(&w, Key::DownArrow);
    write(&w, "x");
    assert_eq!(
        (w.get_address().as_str(), w.get_draft().as_str()),
        ("A3", "")
    );
    assert_eq!(w.get_filled_from(), "");
    press(&w, Key::UpArrow);
    press(&w, Key::UpArrow);
    assert_eq!(w.get_display_value(), "#SPILL!");
    press(&w, Key::DownArrow);
    press(&w, Key::Delete);
    assert_eq!(
        (w.get_draft().as_str(), w.get_filled_from().as_str()),
        ("2", "A1")
    );
}

/// Pictures for the review, at twice the size.
#[test]
fn pictures_of_filled_cells() {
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
        for _ in 0..3 {
            press(&w, Key::DownArrow);
        }
        for _ in 0..6 {
            press(&w, if rtl { Key::LeftArrow } else { Key::RightArrow });
        }
        assert_eq!(w.get_filled_from(), "F3");
        let picture = w.window().take_snapshot().unwrap();
        let mut pixmap = tiny_skia::Pixmap::new(picture.width(), picture.height()).unwrap();
        pixmap.data_mut().copy_from_slice(picture.as_bytes());
        pixmap
            .save_png(dir.join(format!("spill-{name}-2x.png")))
            .unwrap();
    }
}

#[test]
fn rtl_spill_follows_the_left_arrow_and_recovers_from_a_blocker() {
    test_platform::init_platform(false);
    let mut s = EditSession::new_blank(true);
    s.set_cell_input(0, 0, 0, "=HSTACK(TAKE({1,2},,1),CHOOSECOLS({3,4},1))")
        .unwrap();
    assert_eq!(s.workbook().sheets[0].filled_by(0, 1).unwrap().end_col, 1);
    let w = window(s);
    press(&w, Key::LeftArrow);
    assert_eq!(w.get_address(), "B1");
    assert_eq!(w.get_draft(), "3");
    assert_eq!(w.get_filled_from(), "A1");
    assert!(labelled(&w, "B1 Filled by the formula in A1 "));
    write(&w, "x");
    press(&w, Key::UpArrow);
    press(&w, Key::RightArrow);
    assert_eq!(w.get_display_value(), "#SPILL!");
    press(&w, Key::LeftArrow);
    press(&w, Key::Delete);
    assert_eq!(w.get_filled_from(), "A1");
}
