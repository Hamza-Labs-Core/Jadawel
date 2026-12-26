// SPDX-License-Identifier: MPL-2.0
//! The window in a region where `1,5` is one and a half.
use jadawel_core::typing::{DateStyle, Region};
use jadawel_core::EditSession;
use jadawel_slint::{bind_editor, region::use_region, EditAction as A, FilterForm, JadawelEditor};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, SharedString};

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

fn write(w: &JadawelEditor, text: &str) {
    for c in text.chars() {
        press(w, SharedString::from(c));
    }
    press(w, Key::Return);
}

#[test]
fn the_window_shows_the_signs_of_the_region() {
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
        has_decimal_comma: Some(true),
        thousands: Some('.'),
    });
    let pictures = std::env::var_os("JADAWEL_SNAPSHOT_DIR").map(std::path::PathBuf::from);
    for rtl in [false, true] {
        let w = window(rtl);
        assert!(!w.get_csv_comma());
        w.invoke_run_command(201);
        assert!(w.get_csv_comma());
        w.invoke_run_command(201);
        assert!(!w.get_csv_comma());
        for (text, shown, draft) in [
            (["Price", "السعر"][usize::from(rtl)], None, None),
            ("1,5", Some("1,5"), Some("1,5")),
            ("1.234,56", Some("1.234,56"), Some("1234,56")),
            ("12,5%", Some("12,50%"), Some("12,5%")),
            (
                "=ROUND(A3;1)+0,25",
                Some("1234,85"),
                Some("=ROUND(A3;1)+0,25"),
            ),
        ] {
            write(&w, text);
            press(&w, Key::UpArrow);
            assert_eq!(w.get_display_value(), shown.unwrap_or(text));
            assert_eq!(w.get_draft(), draft.unwrap_or(text));
            press(&w, Key::DownArrow);
        }
        // `1.5` in a formula is refused with the reason, and typing goes on.
        write(&w, "=A2*1.5");
        let message = w.get_message();
        assert!(message.contains("=ROUND(1,25;1)"), "{message}");
        press(&w, Key::Escape);
        w.set_message("".into());
        // So is one where something is missing, and the caret is there.
        write(&w, "=ROUND(A3+;1)");
        assert_eq!(w.get_draft(), "=ROUND(A3+;1)");
        assert_ne!(w.get_message(), "");
        for c in "1,5".chars() {
            press(&w, SharedString::from(c));
        }
        assert_eq!(w.get_draft(), "=ROUND(A3+1,5;1)");
        press(&w, Key::Return);
        assert_eq!(w.get_message(), "");
        press(&w, Key::UpArrow);
        assert_eq!(w.get_draft(), "=ROUND(A3+1,5;1)");
        assert_eq!(w.get_display_value(), "1236,1");
        write(&w, "=ROUND(A3;1");
        press(&w, Key::UpArrow);
        assert_eq!(w.get_draft(), "=ROUND(A3;1)");
        press(&w, Key::Delete);
        assert_eq!((w.get_address(), w.get_draft()), ("A6".into(), "".into()));

        assert!(w.invoke_navigate(-4, 0, false)); // A2
        assert_eq!(w.get_address(), "A2");
        if let Some(dir) = &pictures {
            std::fs::create_dir_all(dir).unwrap();
            assert!(w.invoke_navigate(3, 0, false)); // the formula
            for dark in [false, true] {
                w.set_dark_theme(dark);
                let picture = w.window().take_snapshot().unwrap();
                let size = (picture.width(), picture.height());
                let mut image = tiny_skia::Pixmap::new(size.0, size.1).unwrap();
                image.data_mut().copy_from_slice(picture.as_bytes());
                let language = ["en", "ar"][usize::from(rtl)];
                let page = ["light", "dark"][usize::from(dark)];
                let name = format!("decimal-comma-{language}-{page}-2x.png");
                image.save_png(dir.join(name)).unwrap();
            }
            w.set_dark_theme(false);
            assert!(w.invoke_navigate(-3, 0, false));
        }
        // The filter lists what the cells show.
        assert!(w.invoke_navigate(-1, 0, false)); // A1
        assert!(w.invoke_navigate(4, 0, true));
        assert!(w.invoke_action(A::PrepareFilter, 0));
        let rows = w.global::<FilterForm>().get_rows();
        let values: Vec<String> = rows.iter().map(|row| row.text.into()).collect();
        assert!(values.contains(&"1,5".to_owned()), "{values:?}");
    }
}
