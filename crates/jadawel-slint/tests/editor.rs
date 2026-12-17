//! Drive the same Slint actions and key capture path as the desktop editor.
use jadawel_core::{parse_file, EditSession, SecurityLimits};
use jadawel_slint::{bind_editor, EditAction as A, JadawelEditor};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, SharedString};

fn editor(session: EditSession) -> JadawelEditor {
    i_slint_backend_testing::init_no_event_loop();
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, session, None).unwrap();
    w.window().set_size(LogicalSize::new(1360., 840.));
    w.show().unwrap();
    w.invoke_focus_grid();
    w
}

fn press(w: &JadawelEditor, key: impl Into<SharedString>) {
    let text = key.into();
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
}

fn ctrl(w: &JadawelEditor, key: &str) {
    let text: SharedString = Key::Control.into();
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    press(w, key);
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
}

fn act(w: &JadawelEditor, action: A, arg: i32) {
    assert!(w.invoke_action(action, arg), "{}", w.get_message());
}

fn input(w: &JadawelEditor, raw: &str) {
    w.set_draft(raw.into());
    act(w, A::Commit, 0);
}

#[test]
fn typing_formula_navigation_recalc_cancel_and_history() {
    let w = editor(EditSession::new_blank(true));
    press(&w, "4");
    assert!(w.get_inline_edit());
    press(&w, Key::Tab);
    assert_eq!(w.get_address(), "B1");
    w.invoke_focus_formula();
    w.set_draft("=A1*3".into());
    press(&w, Key::Return);
    assert_eq!(w.get_address(), "B2");
    press(&w, Key::UpArrow);
    assert_eq!(w.get_draft(), "=A1*3");
    assert_eq!(w.get_display_value(), "12");
    press(&w, Key::RightArrow);
    input(&w, "5");
    assert!(w.get_dirty() && w.get_can_undo());
    press(&w, Key::LeftArrow);
    assert_eq!(w.get_display_value(), "15");
    press(&w, Key::F2);
    w.set_draft("discard".into());
    press(&w, Key::Escape);
    assert_eq!(w.get_draft(), "=A1*3");
    press(&w, Key::Delete);
    assert_eq!(w.get_draft(), "");
    ctrl(&w, "z");
    assert!(w.get_can_redo());
    assert_eq!(w.get_display_value(), "15");
    ctrl(&w, "y");
    assert_eq!(w.get_draft(), "");
    ctrl(&w, "z");
    let shift: SharedString = Key::Shift.into();
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    ctrl(&w, "Z");
    w.window()
        .dispatch_event(WindowEvent::KeyReleased { text: shift });
    assert_eq!(w.get_draft(), "");
}

#[test]
fn ranges_styles_and_structure() {
    let w = editor(EditSession::new_blank(false));
    input(&w, "0.5");
    assert!(w.invoke_navigate(0, 1, true));
    assert_eq!(w.get_count(), "2");
    ctrl(&w, "b");
    ctrl(&w, "i");
    act(&w, A::Fill, 2);
    act(&w, A::Ink, 3);
    act(&w, A::Align, 2);
    act(&w, A::Format, 4);
    assert!(w.get_bold() && w.get_italic());
    assert_eq!((w.get_fill(), w.get_ink(), w.get_alignment()), (2, 3, 2));
    act(&w, A::Merge, 0);
    assert!(w.get_merged());
    act(&w, A::Unmerge, 0);
    assert!(!w.get_merged());
    assert!(w.invoke_navigate(0, -1, false));
    assert!(w.get_display_value().contains("50%"));
    assert!(w.get_bold());
    for (insert, delete) in [(A::InsertRow, A::DeleteRow), (A::InsertCol, A::DeleteCol)] {
        act(&w, insert, 0);
        assert_eq!(w.get_draft(), "");
        act(&w, delete, 0);
        assert_eq!(w.get_draft(), "0.5");
    }
    act(&w, A::Freeze, 0);
    assert!(w.get_frozen());
    act(&w, A::Freeze, 0);
    assert!(!w.get_frozen());
}

#[test]
fn sheet_commands_and_shell() {
    let w = editor(EditSession::new_blank(false));
    act(&w, A::AddSheet, 0);
    assert_eq!(w.get_sheets().row_count(), 2);
    assert_eq!(w.get_active_sheet(), 1);
    w.set_parameter("تكاليف".into());
    act(&w, A::Rename, 0);
    assert_eq!(w.get_sheets().row_data(1).unwrap(), "تكاليف");
    act(&w, A::Direction, 0);
    assert!(w.get_sheet_rtl());
    act(&w, A::DeleteSheet, 0);
    assert_eq!(w.get_active_sheet(), 0);
    assert!(!w.invoke_action(A::DeleteSheet, 0));
    act(&w, A::Undo, 0);
    act(&w, A::SelectSheet, 1);
    assert!(w.get_sheet_rtl());
    let width = w.get_grid_width();
    w.invoke_toggle_rail();
    assert!(!w.get_rail_open());
    w.invoke_toggle_inspector();
    assert!(!w.get_inspector_open());
    assert_eq!(w.get_grid_width(), width + 468.);
    w.set_ui_rtl(false);
    w.set_dark_theme(true);
    assert!(w.get_sheet_rtl());
}

#[test]
fn protected_save_roundtrip_and_exports() {
    let dir = std::env::temp_dir().join(format!("jadawel-ui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("new.xlsx");
    let w = editor(EditSession::new_blank(false));
    input(&w, "=2+3");
    ctrl(&w, "s");
    assert_eq!(w.get_dialog(), "save");
    w.set_parameter(target.to_string_lossy().as_ref().into());
    act(&w, A::Save, 0);
    assert!(!w.get_dirty());
    let book = parse_file(&target, &SecurityLimits::default()).unwrap();
    assert_eq!(
        book.sheets[0].get_cell(0, 0).unwrap().formula.as_deref(),
        Some("2+3")
    );
    input(&w, "10");
    assert!(!w.invoke_action(A::Save, 0));
    assert!(w.get_dirty());
    let copy = JadawelEditor::new().unwrap();
    bind_editor(
        &copy,
        EditSession::from_workbook(book),
        Some(target.clone()),
    )
    .unwrap();
    input(&copy, "11");
    copy.set_parameter(target.to_string_lossy().as_ref().into());
    assert!(!copy.invoke_action(A::Save, 0));
    assert!(!copy.get_message().is_empty());
    for ext in ["csv", "tsv", "xlsx"] {
        let out = dir.join(format!("export.{ext}"));
        copy.set_parameter(out.to_string_lossy().as_ref().into());
        act(&copy, A::Export, 0);
        assert!(copy.get_dirty());
        assert!(std::fs::metadata(&out).unwrap().len() > 3);
        std::fs::remove_file(out).unwrap();
    }
    std::fs::remove_file(target).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn truncation_fails_closed() {
    let mut wb = EditSession::new_blank(false).workbook().clone();
    wb.sheets[0].truncated = true;
    let w = editor(EditSession::from_workbook(wb));
    assert!(w.get_read_only());
    w.set_draft("data".into());
    assert!(!w.invoke_action(A::Commit, 0));
    assert!(!w.get_dirty());
    assert!(!w.invoke_action(A::Save, 0));
}

/// Check the actual rendered rail, grid bounds, and click dispatch in both
/// directions. The optional snapshots also let reviewers inspect CI's output.
#[test]
fn desktop_shell_and_pointer_input() {
    use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
    use slint::{platform::PointerEventButton, LogicalPosition};
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, EditSession::new_blank(true), None).unwrap();
    w.window().set_size(LogicalSize::new(1360., 840.));
    w.show().unwrap();
    w.invoke_redraw(0., 0.);
    assert_eq!(w.get_grid_width(), 844.);
    assert_eq!(w.get_grid_height(), 682.);
    let click = |x, y| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        w.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        w.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        w.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    click(
        w.get_grid_x() + w.get_grid_width() - 160.,
        w.get_grid_y() + 60.,
    );
    assert_eq!(w.get_address(), "B2");
    input(&w, "جداول");
    for (name, dark, rtl) in [
        ("light", false, true),
        ("dark", true, true),
        ("english", false, false),
    ] {
        w.set_ui_rtl(rtl);
        w.set_dark_theme(dark);
        w.invoke_redraw(0., 0.);
        let image = w.window().take_snapshot().unwrap();
        let rail_x = if rtl { 1340 } else { 20 };
        let p = image.as_slice()[400 * image.width() as usize + rail_x];
        assert_eq!((p.r, p.g, p.b), (0, 0, 0));
        if let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut pixmap = tiny_skia::Pixmap::new(image.width(), image.height()).unwrap();
            pixmap.data_mut().copy_from_slice(image.as_bytes());
            pixmap.save_png(dir.join(format!("{name}.png"))).unwrap();
        }
    }
    // The English UI puts the app rail on the left, independently of sheet order.
    click(295., 68.);
    assert!(w.get_bold());
    click(1204., 463.);
    assert_eq!(w.get_fill(), 2);
    click(24., 79.);
    assert!(!w.get_rail_open());
    click(24., 163.);
    assert!(!w.get_inspector_open());
    click(1310., 23.);
    assert_eq!(w.get_dialog(), "export");
    press(&w, Key::Escape);
    assert!(w.get_dialog().is_empty());
}

#[test]
fn number_presets_preserve_raw_input_and_recalculate_after_shifts() {
    let w = editor(EditSession::new_blank(false));
    input(&w, "46071");
    for (preset, expected) in [
        (1, "46,071.00"),
        (2, "46,071.00 SAR"),
        (3, "$46,071.00"),
        (5, "1447-09-01"),
        (6, "2026-02-18"),
        (0, "46071"),
    ] {
        act(&w, A::Format, preset);
        assert_eq!(w.get_display_value(), expected);
        assert_eq!(w.get_draft(), "46071");
    }
    press(&w, Key::Tab);
    input(&w, "=A1+1");
    press(&w, Key::LeftArrow);
    act(&w, A::InsertRow, 0);
    press(&w, Key::DownArrow);
    press(&w, Key::RightArrow);
    assert_eq!(w.get_draft(), "=A2+1");
    assert_eq!(w.get_display_value(), "46072");
    assert!(w.invoke_navigate(100, 30, false));
    input(&w, "=A2");
    assert_eq!(w.get_display_value(), "46071");
}

#[test]
fn bounded_recalculation_warns_about_stale_values() {
    let mut session = EditSession::new_blank(false);
    session.set_eval_limits(jadawel_core::EvalLimits {
        max_duration: std::time::Duration::ZERO,
        ..Default::default()
    });
    let w = editor(session);
    input(&w, "=A2+1");
    assert!(w.get_recalc_incomplete());
    press(&w, Key::DownArrow);
    assert!(w.get_recalc_incomplete());
    assert!(w.get_dirty());
}
