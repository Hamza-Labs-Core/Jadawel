// SPDX-License-Identifier: MPL-2.0
//! Numbers and dates typed in the window, on a computer that writes the day first.
use jadawel_core::typing::{DateStyle, Region};
use jadawel_core::EditSession;
use jadawel_slint::{bind_editor, region::use_region, JadawelEditor};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};

fn window(rtl: bool) -> JadawelEditor {
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, EditSession::new_blank(rtl), None).unwrap();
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

/// Type in the active cell and come back to it.
fn enter(w: &JadawelEditor, text: &str) {
    for c in text.chars() {
        press(w, SharedString::from(c));
    }
    press(w, Key::Return);
    press(w, Key::UpArrow);
}

#[test]
fn what_is_typed_becomes_what_it_says() {
    // It can draw the pictures for the review.
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    use_region(Region {
        dates: DateStyle::from_pattern("dd/MM/yyyy"),
        has_decimal_comma: Some(false),
        ..Default::default()
    });
    let pictures = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from);
    for rtl in [false, true] {
        let w = window(rtl);
        let named = ["31 Dec 2026", "31 ديسمبر 2026"][usize::from(rtl)];
        let typed = [
            ("1,000", "1,000", "1000"),
            ("٥٠", "50", "50"),
            ("5%", "5%", "5%"),
            ("31/12/2026", "31/12/2026", "31/12/2026"),
            (named, named, "31/12/2026"),
            ("18:30", "18:30", "18:30"),
            ("12/31/2026", "12/31/2026", "12/31/2026"),
            ("=SUM(A1:A2)", "1050", "=SUM(A1:A2)"),
        ];
        for (row, (text, shown, draft)) in typed.into_iter().enumerate() {
            enter(&w, text);
            assert_eq!(w.get_address(), format!("A{}", row + 1));
            assert_eq!(w.get_display_value(), shown, "{text}");
            assert_eq!(w.get_draft(), draft, "{text}");
            press(&w, Key::DownArrow);
        }
        // A change that is taken back leaves the date as it was.
        assert!(w.invoke_navigate(-5, 0, false)); // A4
        press(&w, Key::F2);
        press(&w, Key::Escape);
        assert_eq!(w.get_display_value(), "31/12/2026");
        let Some(dir) = &pictures else { continue };
        std::fs::create_dir_all(dir).unwrap();
        for dark in [false, true] {
            w.set_dark_theme(dark);
            let picture = w.window().take_snapshot().unwrap();
            let size = (picture.width(), picture.height());
            let mut image = tiny_skia::Pixmap::new(size.0, size.1).unwrap();
            image.data_mut().copy_from_slice(picture.as_bytes());
            let language = ["en", "ar"][usize::from(rtl)];
            let page = ["light", "dark"][usize::from(dark)];
            let name = format!("typed-{language}-{page}-2x.png");
            image.save_png(dir.join(name)).unwrap();
        }
    }
}
