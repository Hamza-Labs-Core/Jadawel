//! The format pane and its two dialogs, with the pointer and with the keyboard alone.
use i_slint_backend_testing::ElementHandle;
use jadawel_core::model::BorderLineStyle;
use jadawel_core::write::write_xlsx;
use jadawel_core::{parse_bytes, EditSession, SecurityLimits};
use jadawel_slint::{bind_editor, CellFormat, EditAction as A, JadawelEditor, TooltipState};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};

fn editor(session: EditSession) -> JadawelEditor {
    window(session)
}

fn window(session: EditSession) -> JadawelEditor {
    thread_local! {
        static READY: std::cell::OnceCell<()> = const { std::cell::OnceCell::new() };
    }
    READY.with(|ready| *ready.get_or_init(i_slint_backend_testing::init_no_event_loop));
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

fn ctrl(w: &JadawelEditor, key: &str) {
    let text: SharedString = Key::Control.into();
    let window = w.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    press(w, key);
    window.dispatch_event(WindowEvent::KeyReleased { text });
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

fn apply(w: &JadawelEditor, kind: &str, value: &str) -> bool {
    w.global::<CellFormat>()
        .invoke_apply(kind.into(), value.into())
}

fn command(w: &JadawelEditor, name: &str) {
    ctrl(w, "k");
    write(w, name);
    press(w, Key::Return);
}

fn click(w: &JadawelEditor, label: &str) {
    let element = ElementHandle::find_by_accessible_label(w, label)
        .find(|e| e.size().width > 0.)
        .unwrap_or_else(|| panic!("no element {label:?}"));
    let (at, size) = (element.absolute_position(), element.size());
    let position = LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
    let button = PointerEventButton::Left;
    let window = w.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

#[test]
fn every_format_of_the_pane_applies_to_the_selection_and_undoes_once() {
    let w = editor(EditSession::new_blank(false));
    let format = w.global::<CellFormat>();
    input(&w, "1234.5");
    assert!(w.invoke_navigate(1, 1, true));
    let undo = || assert!(w.invoke_action(A::Undo, 0));

    for (kind, value) in [("underline", ""), ("strikethrough", "")] {
        assert!(apply(&w, kind, value));
    }
    assert!(format.get_underline() && format.get_strikethrough());
    undo();
    assert!(format.get_underline() && !format.get_strikethrough());

    assert!(apply(&w, "size", "10.5"));
    assert_eq!(format.get_size(), "10.5");
    assert!(apply(&w, "size", "٢٤"));
    assert_eq!(format.get_size(), "24");
    undo();
    assert_eq!(format.get_size(), "10.5");
    for wrong in ["", "0", "410", "ten"] {
        assert!(!apply(&w, "size", wrong), "{wrong}");
        assert!(w.get_message().contains("409"));
    }

    assert!(apply(&w, "font", " Traditional Arabic "));
    assert_eq!(w.get_font_name(), "Traditional Arabic");
    assert!(!apply(&w, "font", ""));
    assert!(!apply(&w, "font", &"x".repeat(32)));

    assert!(apply(&w, "fill", "#1d4ed8"));
    assert!(format.get_has_fill());
    assert_eq!(w.get_fill(), -1);
    assert_eq!(format.invoke_hex(format.get_fill()), "#1D4ED8");
    assert!(!apply(&w, "ink", "blue"));
    assert!(!format.get_has_ink());

    assert!(apply(&w, "vertical", "0"));
    assert_eq!(format.get_vertical(), 0);
    assert!(apply(&w, "indent", "2"));
    assert_eq!((format.get_indent(), w.get_alignment()), (2, 1));

    assert!(apply(&w, "number-format", "0.0%"));
    assert!(w.invoke_navigate(-1, -1, false));
    assert_eq!(w.get_display_value(), "123450.0%");
    assert!(!apply(&w, "number-format", "[[["));
    assert_eq!(format.get_code(), "0.0%");

    // Messages are in the language of the window.
    w.set_ui_rtl(true);
    assert!(!apply(&w, "size", "0"));
    assert!(w.get_message().contains("حجم خط"));
}

#[test]
fn borders_use_the_chosen_line_and_reach_the_file() {
    let w = editor(EditSession::new_blank(false));
    let format = w.global::<CellFormat>();
    input(&w, "1");
    assert!(w.invoke_navigate(2, 2, true));
    format.set_line(6);
    assert!(apply(&w, "line", "#b91c1c"));
    assert!(apply(&w, "borders", "outside"));
    let path = std::env::temp_dir().join(format!("jadawel-lines-{}.xlsx", std::process::id()));
    w.set_parameter(path.to_string_lossy().as_ref().into());
    assert!(w.invoke_action(A::Export, 0), "{}", w.get_message());
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let book = parse_bytes(&bytes, Some("lines.xlsx"), &SecurityLimits::default()).unwrap();
    let cell = book.sheets[0].get_cell(2, 2).unwrap();
    let borders = book.style(cell.style_id).borders;
    assert_eq!(borders.right.style, BorderLineStyle::Double);
    let color = borders.bottom.color.unwrap();
    assert_eq!((color.r, color.g, color.b), (0xb9, 0x1c, 0x1c));
    assert_eq!(borders.top.style, BorderLineStyle::None);
    // Saved again, the file is the same.
    let again = parse_bytes(
        &write_xlsx(&book).unwrap(),
        Some("again.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();
    assert_eq!(again.styles, book.styles);
}

#[test]
fn formats_show_the_value_of_the_cell_before_they_are_chosen() {
    let w = editor(EditSession::new_blank(false));
    let format = w.global::<CellFormat>();
    input(&w, "46071");
    let samples: Vec<_> = format.get_samples().iter().collect();
    assert_eq!(samples.len() + 1, format.get_names().row_count());
    assert_eq!(samples[1], "46,071.00");
    assert_eq!(samples[5], "1447-09-01");
    assert_eq!(samples[6], "2026-02-18");
    let sample = |code: &str| format.invoke_sample(code.into(), format.get_revision());
    assert_eq!(sample("0.0").text, "46071.0");
    assert!(!sample("[[[").valid && !sample("").valid);
    for code in format.get_codes().iter() {
        assert!(sample(&code).valid, "{code}");
    }
}

#[test]
fn shortcuts_and_commands_reach_every_format() {
    let w = editor(EditSession::new_blank(false));
    let format = w.global::<CellFormat>();
    input(&w, "12");
    ctrl(&w, "u");
    ctrl(&w, "5");
    assert!(format.get_underline() && format.get_strikethrough());
    ctrl(&w, "1");
    assert_eq!(w.get_dialog(), "number-format");
    ctrl(&w, "a");
    write(&w, "0.000");
    press(&w, Key::Return);
    assert_eq!(w.get_dialog(), "");
    assert_eq!(w.get_display_value(), "12.000");
    assert!(w.get_grid_has_focus());
    command(&w, "Align middle");
    assert_eq!(format.get_vertical(), 1);
    command(&w, "Increase indent");
    assert_eq!(format.get_indent(), 1);
}

#[test]
fn the_colour_dialog_works_with_the_keyboard() {
    let w = editor(EditSession::new_blank(false));
    let format = w.global::<CellFormat>();
    command(&w, "Fill color");
    assert_eq!(w.get_dialog(), "colour");
    // The first colour of the palette, then the one below it.
    press(&w, Key::DownArrow);
    press(&w, Key::DownArrow);
    press(&w, Key::Return);
    assert_eq!(w.get_dialog(), "");
    assert_eq!(format.invoke_hex(format.get_fill()), "#E5E7EB");
    // Tab stays in the dialog, and Escape changes nothing.
    command(&w, "Text color");
    for _ in 0..9 {
        press(&w, Key::Tab);
        assert_eq!(w.get_dialog(), "colour");
    }
    press(&w, Key::Escape);
    assert_eq!(w.get_dialog(), "");
    assert!(!format.get_has_ink());
    assert!(w.get_grid_has_focus());
    // The longer command still opens the shape dialog.
    command(&w, "Insert rectangle");
    command(&w, "Shape text color");
    assert_eq!(w.get_dialog(), "shape");
}

#[test]
fn the_pane_is_reached_and_left_with_the_keyboard() {
    let w = editor(EditSession::new_blank(false));
    input(&w, "12");
    let at = w.get_address();
    command(&w, "Go to the format pane");
    assert!(w.get_in_pane() && !w.get_grid_has_focus());
    // Number format, font, smaller, then the size.
    for _ in 0..3 {
        press(&w, Key::Tab);
    }
    ctrl(&w, "a");
    write(&w, "18");
    press(&w, Key::Return);
    assert_eq!(w.global::<CellFormat>().get_size(), "18");
    assert!(w.get_in_pane());
    assert_eq!(
        w.get_address(),
        at,
        "Tab moves in the pane, not in the sheet"
    );
    press(&w, Key::Escape);
    assert!(!w.get_in_pane() && w.get_grid_has_focus());
    press(&w, Key::Tab);
    assert_ne!(w.get_address(), at);
}

#[test]
fn buttons_work_with_the_pointer_in_both_languages() {
    if !jadawel_slint::ui_has_debug_info() {
        return;
    }
    let w = editor(EditSession::new_blank(false));
    let format = w.global::<CellFormat>();
    input(&w, "12");
    for (rtl, labels) in [
        (false, ["Underline", "Align top", "More fill colors"]),
        (true, ["تسطير", "محاذاة إلى الأعلى", "لون تعبئة آخر"]),
    ] {
        w.set_ui_rtl(rtl);
        let before = format.get_underline();
        click(&w, labels[0]);
        assert_ne!(format.get_underline(), before);
        click(&w, labels[1]);
        assert_eq!(format.get_vertical(), 0);
        assert!(w.get_grid_has_focus());
        click(&w, labels[2]);
        assert_eq!(w.get_dialog(), "colour");
        press(&w, Key::Escape);
    }
    // The tooltip is the name alone.
    w.set_ui_rtl(false);
    click(&w, "Outside borders");
    let element = ElementHandle::find_by_accessible_label(&w, "Dashed line")
        .next()
        .unwrap();
    let (at, size) = (element.absolute_position(), element.size());
    let position = LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
    w.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(1));
    assert_eq!(w.global::<TooltipState>().get_text(), "Dashed line");
}

/// Pictures for the review, at twice the size: the pane, its lists and its dialogs.
#[test]
fn pictures_of_the_pane() {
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
                ["الفرع", "الربع الأول"],
                ["النخيل", "1240.5"],
                ["الواحة", "980"],
            ]
        } else {
            [
                ["Branch", "First quarter"],
                ["Palm", "1240.5"],
                ["Oasis", "980"],
            ]
        };
        for (r, row) in rows.iter().enumerate() {
            for (c, text) in row.iter().enumerate() {
                session
                    .set_cell_input(0, r as u32 + 1, c as u32 + 1, text)
                    .unwrap();
            }
        }
        let w = window(session);
        w.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
        // The test adapter takes the physical size, and the logical one apart.
        let size = LogicalSize::new(1440., 900.);
        w.window().set_size(size.to_physical(2.));
        w.window().dispatch_event(WindowEvent::Resized { size });
        w.set_ui_rtl(rtl);
        w.set_dark_theme(dark);
        let format = w.global::<CellFormat>();
        assert!(w.invoke_navigate(1, 1, false));
        assert!(w.invoke_navigate(2, 1, true));
        assert!(apply(&w, "borders", "inside"));
        format.set_line(1);
        assert!(apply(&w, "borders", "outside"));
        assert!(w.invoke_navigate(-1, 0, false));
        assert!(apply(&w, "size", "14"));
        assert!(apply(&w, "underline", ""));
        assert!(apply(&w, "fill", "#ecfdf5"));
        let save = |state: &str| {
            let picture = w.window().take_snapshot().unwrap();
            let mut pixmap = tiny_skia::Pixmap::new(picture.width(), picture.height()).unwrap();
            pixmap.data_mut().copy_from_slice(picture.as_bytes());
            pixmap
                .save_png(dir.join(format!("format-{state}-{name}-2x.png")))
                .unwrap();
        };
        save("pane");
        assert!(w.invoke_navigate(0, 0, false));
        w.invoke_open_number_format();
        save("numbers");
        press(&w, Key::Escape);
        w.invoke_open_colours("fill".into());
        press(&w, Key::DownArrow);
        save("colours");
        press(&w, Key::Escape);
    }
}

#[test]
fn format_cells_stages_changes_and_undoes_the_whole_dialog() {
    let w = editor(EditSession::new_blank(false));
    input(&w, "عنوان");
    let f = w.global::<CellFormat>();
    command(&w, "Format Cells");
    assert_eq!(w.get_dialog(), "number-format");
    f.set_new_order(2);
    press(&w, Key::Escape);
    assert_eq!(f.get_order(), 0);
    ctrl(&w, "1");
    assert_eq!(f.get_new_order(), -1);
    f.set_new_order(2);
    f.set_new_angle("-45".into());
    f.set_new_indent("٣".into());
    f.set_new_vertical(0);
    f.set_toggle_shrink(true);
    f.set_toggle_bold(true);
    f.set_new_fill("#123456".into());
    f.set_border_mode(1);
    press(&w, Key::Return);
    assert_eq!(w.get_dialog(), "");
    assert_eq!((f.get_order(), f.get_angle(), f.get_indent()), (2, -45, 3));
    assert!(f.get_shrink() && w.get_bold() && f.get_has_fill());
    assert!(w.invoke_action(A::Undo, 0));
    assert_eq!((f.get_order(), f.get_angle(), f.get_indent()), (0, 0, 0));
    assert!(!f.get_shrink() && !w.get_bold() && !f.get_has_fill());
    assert!(w.invoke_action(A::Redo, 0));
    assert_eq!(f.get_angle(), -45);
}

#[test]
fn stacking_warns_before_apply_and_escape_keeps_the_original_cell() {
    if !jadawel_slint::ui_has_debug_info() {
        return;
    }
    let w = editor(EditSession::new_blank(true));
    input(&w, "السلام");
    ctrl(&w, "1");
    click(&w, "Alignment & merge");
    click(&w, "Stacked");
    assert!(w.global::<CellFormat>().get_stacked());
    assert!(ElementHandle::find_by_accessible_label(&w,"Warning: Stacking separates Arabic letters. Rotate up or down 90° to keep Arabic words joined.").next().is_some());
    press(&w, Key::Escape);
    assert_eq!(w.global::<CellFormat>().get_angle(), 0);
}
