//! Drive the same Slint actions and key capture path as the desktop editor.
#[path = "support/palette.rs"]
mod palette;

use jadawel_core::model::{Hyperlink, ImagePlaceholder, MergedRange};
use jadawel_core::{parse_file, Cell, CellValue, EditSession, SecurityLimits, Sheet, Workbook};
use jadawel_slint::{bind_editor, EditAction as A, FilterForm, JadawelEditor};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, SharedString};

#[path = "../../jadawel-core/tests/package/mod.rs"]
mod package;

#[path = "support/platform.rs"]
mod test_platform;
use test_platform::init_platform;

fn editor(session: EditSession) -> JadawelEditor {
    init_platform(false);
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
fn click_checkbox_changes_its_boolean() {
    let mut s = EditSession::new_blank(false);
    s.set_checkboxes(0, MergedRange::clamped(0, 0, 0, 0), true)
        .unwrap();
    let layout = jadawel_core::GridLayout::for_editor(&s.workbook().sheets[0]);
    let w = editor(s);
    assert!(w.invoke_pick(
        layout.header_col_width() + 10.,
        layout.header_row_height() + 10.,
        false
    ));
    assert!(w.get_control_en().starts_with("Checked"));
}

#[test]
fn checkbox_keyboard_and_bilingual_labels() {
    let w = editor(EditSession::new_blank(true));
    w.set_ui_rtl(false);
    act(&w, A::Checkboxes, 1);
    assert!(w.get_control_en().starts_with("Unchecked"));
    press(&w, " ");
    assert!(w.get_control_en().starts_with("Checked"));
    w.set_ui_rtl(true);
    let label = format!("A1 {} ", w.get_control_ar());
    assert!(label.contains("مربع اختيار محدد"));
    assert!(
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w, &label)
            .next()
            .is_some()
    );
    act(&w, A::Undo, 0);
    assert!(w.get_control_en().starts_with("Unchecked"));
    act(&w, A::Redo, 0);
    act(&w, A::Checkboxes, 0);
    assert!(w.get_control_ar().is_empty());
}

#[test]
fn keyboard_focus_announces_the_read_only_pivot_range_in_both_languages() {
    let file = package::Package::new()
        .part("xl/pivotTables/pivotTable1.xml", "pivotTable", format!(
            r#"<pivotTableDefinition xmlns="{}" name="P" cacheId="1"><location ref="B1:C3" firstHeaderRow="1" firstDataRow="1" firstDataCol="1"/></pivotTableDefinition>"#, package::MAIN))
        .link(package::SALES, "rId1", "pivotTable", "../pivotTables/pivotTable1.xml");
    let w =
        editor(EditSession::open(&file.bytes(), Some("report.xlsx"), &Default::default()).unwrap());
    w.set_ui_rtl(false);
    press(&w, Key::RightArrow);
    assert_eq!(w.get_pivot_range(), "B1:C3");
    for (rtl, label) in [
        (false, "B1 Pivot table B1:C3, read only "),
        (true, "B1 جدول محوري B1:C3 للقراءة فقط "),
    ] {
        w.set_ui_rtl(rtl);
        assert!(
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w, label)
                .next()
                .is_some()
        );
    }
    press(&w, "9");
    press(&w, Key::Return);
    assert!(w.get_message().contains("جدول محوري"));
    assert!(!w.get_dirty());
    press(&w, Key::Escape);
    w.set_ui_rtl(false);
    press(&w, Key::LeftArrow);
    assert_eq!(w.get_pivot_range(), "");
}

#[test]
fn sparkline_controls_announce_edits_and_undo() {
    let w = editor(EditSession::new_blank(false));
    let labelled = |label: &str| {
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w, label)
            .next()
            .is_some()
    };
    assert!(labelled("A1 "));
    w.set_spark_range("B1:D1".into());
    w.set_spark_high(true);
    act(&w, A::Sparkline, 0);
    assert!(w.get_spark_note().contains("B1:D1"));
    assert!(w.get_spark_high());
    assert!(labelled(&format!("A1 {} ", w.get_spark_note())));
    act(&w, A::Sparkline, 3);
    assert!(w.get_spark_note().is_empty());
    assert!(labelled("A1 "));
    act(&w, A::Undo, 0);
    assert!(w.get_spark_note().contains("B1:D1"));
    act(&w, A::Redo, 0);
    assert!(w.get_spark_note().is_empty());
}

#[test]
fn protected_formula_stays_out_of_the_editor_and_keyboard_edits_are_refused() {
    let file = package::Package::new()
        .format(
            package::SALES,
            "",
            "",
            "<border/>",
            r#"<protection hidden="1"/>"#,
        )
        .replace(package::SALES, "<v>1</v>", "<f>2+3</f><v>5</v>")
        .after(
            package::SALES,
            "</sheetData>",
            r#"<sheetProtection sheet="1"/>"#,
        );
    let book =
        jadawel_core::parse_bytes(&file.bytes(), Some("form.xlsx"), &Default::default()).unwrap();
    let w = editor(EditSession::from_workbook(book));
    assert_eq!(w.get_draft(), "");
    assert_eq!(w.get_display_value(), "5");
    press(&w, "9");
    press(&w, Key::Return);
    assert!(w.get_message().contains("مقفلة") || w.get_message().contains("locked"));
    assert!(!w.get_dirty());
    press(&w, Key::Escape);
    assert_eq!(w.get_draft(), "");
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
    assert_eq!(w.get_count(), "");
    assert!(w.invoke_navigate(0, 1, true));
    // The empty cell is not counted.
    assert_eq!(w.get_count(), "1");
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
        assert_eq!(w.get_draft(), "50%");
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
    press(&w, Key::Escape);
    press(&w, Key::F12);
    assert_eq!(w.get_dialog(), "save");
    press(&w, Key::Escape);
    let shift: SharedString = Key::Shift.into();
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    ctrl(&w, "S");
    w.window()
        .dispatch_event(WindowEvent::KeyReleased { text: shift });
    assert_eq!(w.get_dialog(), "save");
    press(&w, Key::Escape);
    ctrl(&w, "s");
    assert!(!w.get_dirty(), "{}", w.get_message());
    act(&w, A::Undo, 0);
    assert!(w.get_dirty());
    act(&w, A::Redo, 0);
    assert!(!w.get_dirty());
    std::fs::write(&target, b"external").unwrap();
    w.invoke_quick_save(false);
    assert!(!w.get_save_warning().is_empty());
    assert_eq!(std::fs::read(&target).unwrap(), b"external");
    press(&w, Key::Return);
    assert_eq!(w.get_dialog(), "save");
    press(&w, Key::Escape);
    ctrl(&w, "s");
    press(&w, Key::Escape);
    assert!(w.get_save_warning().is_empty());
    assert_eq!(std::fs::read(&target).unwrap(), b"external");
    ctrl(&w, "s");
    press(&w, Key::Tab);
    press(&w, Key::Return);
    parse_file(&target, &SecurityLimits::default()).unwrap();
    let copy = JadawelEditor::new().unwrap();
    bind_editor(
        &copy,
        EditSession::from_workbook(book),
        Some(target.clone()),
    )
    .unwrap();
    assert!(!copy.get_can_replace());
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
    use slint::{platform::PointerEventButton, LogicalPosition};
    init_platform(true);
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, EditSession::new_blank(true), None).unwrap();
    w.window().set_size(LogicalSize::new(1360., 840.));
    w.show().unwrap();
    w.invoke_redraw(0., 0.);
    assert_eq!(w.get_grid_width(), 844.);
    // The 40px title bar replaced the 46px header row.
    assert_eq!(w.get_grid_height(), 688.);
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
        // The grid is independent of the toolbar and rail. Check the
        // selection outline and both tinted headers in each editor theme.
        let contains = |x: usize, y: usize, width: usize, height: usize, rgb| {
            image
                .as_slice()
                .chunks_exact(image.width() as usize)
                .skip(y)
                .take(height)
                .any(|row| row[x..x + width].iter().any(|p| (p.r, p.g, p.b) == rgb))
        };
        let x = w.get_grid_x() as usize;
        let y = w.get_grid_y() as usize;
        let header = if dark { (23, 57, 49) } else { (214, 246, 235) };
        assert!(contains(x, y, 844, 24, header));
        assert!(contains(x + 770, y + 24, 74, 100, header));
        assert!(contains(x, y + 24, 768, 100, (16, 185, 129)));
        let rail_x = if rtl { 1340 } else { 20 };
        let p = image.as_slice()[400 * image.width() as usize + rail_x];
        // The rail sits on the Maktab base surface of the current theme.
        let base = if dark { (26, 29, 35) } else { (245, 247, 250) };
        assert_eq!((p.r, p.g, p.b), base);
        // The title bar has its cloth, and under it a card surface.
        let bar = |image: &slint::SharedPixelBuffer<slint::Rgba8Pixel>| {
            let p = image.as_slice()[3 * image.width() as usize + 680];
            (p.r, p.g, p.b)
        };
        let tokens = w.global::<jadawel_slint::Tokens>();
        tokens.set_bar_graphics(false);
        let card = if dark { (27, 30, 36) } else { (255, 255, 255) };
        assert_eq!(bar(&w.window().take_snapshot().unwrap()), card);
        tokens.set_bar_graphics(true);
        assert_ne!(bar(&image), card);
        if let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let save = |image: slint::SharedPixelBuffer<slint::Rgba8Pixel>, file: String| {
                let mut pixmap = tiny_skia::Pixmap::new(image.width(), image.height()).unwrap();
                pixmap.data_mut().copy_from_slice(image.as_bytes());
                pixmap.save_png(dir.join(file)).unwrap();
            };
            save(image, format!("{name}.png"));
            // The review sizes: 1440x900 for each, and a narrow 1000px window.
            let sizes: &[(f32, f32)] = if name == "light" {
                &[(1440., 900.), (1000., 700.)]
            } else {
                &[(1440., 900.)]
            };
            for &(width, height) in sizes {
                w.window().set_size(LogicalSize::new(width, height));
                w.invoke_redraw(0., 0.);
                save(
                    w.window().take_snapshot().unwrap(),
                    format!("{name}-{width}.png"),
                );
            }
            w.window().set_size(LogicalSize::new(1360., 840.));
            w.invoke_redraw(0., 0.);
        }
    }
    if jadawel_slint::ui_has_debug_info() {
        // Bold answers a click where it is drawn, in both languages.
        for (rtl, bold) in [(true, "غامق"), (false, "Bold")] {
            w.set_ui_rtl(rtl);
            for on in [true, false] {
                click_label(&w, bold);
                assert_eq!(w.get_bold(), on, "{bold}");
            }
        }
    } else {
        assert!(std::env::var_os("CI").is_none());
    }
    // The English UI puts the app rail on the left, independently of sheet order.
    if jadawel_slint::ui_has_debug_info() {
        // The first row of colours is the fill.
        click_label(&w, "Blue");
        assert_eq!(w.get_fill(), 2);
    }
    click(24., 67.);
    assert!(!w.get_rail_open());
    click(24., 151.);
    assert!(!w.get_inspector_open());
    // Export stays on the rail beside the sheet.
    click(24., 809.);
    assert_eq!(w.get_dialog(), "export");
    press(&w, Key::Escape);
    assert!(w.get_dialog().is_empty());
}

#[test]
fn date_edits_remain_numeric_and_date_selections_only_count() {
    let w = editor(EditSession::new_blank(false));
    input(&w, "46071");
    act(&w, A::Format, 5);
    input(&w, "2026-02-19");
    assert_eq!(w.get_display_value(), "1447-09-02");
    assert_eq!(w.get_draft(), "2026-02-19");
    assert!(w.invoke_navigate(1, 0, false));
    input(&w, "=A1+1");
    act(&w, A::Format, 6);
    assert_eq!(w.get_display_value(), "2026-02-20");
    assert_eq!(w.get_draft(), "=A1+1");
    assert!(w.invoke_navigate(-1, 0, true));
    assert_eq!(w.get_count(), "2");
    assert_eq!(w.get_selection_sum(), "");
    assert_eq!(w.get_selection_average(), "");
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
        assert_eq!(
            w.get_draft(),
            if matches!(preset, 5 | 6) {
                "2026-02-18"
            } else {
                "46071"
            }
        );
        assert_eq!(w.get_selection_sum(), "");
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
    act(&w, A::Undo, 0);
    assert!(!w.get_recalc_incomplete());
    act(&w, A::Redo, 0);
    assert!(w.get_recalc_incomplete());
    assert!(!w.get_unsupported_formulas());
}

#[test]
fn array_follower_rejection_keeps_draft_focus_and_revision() {
    let mut wb = EditSession::new_blank(false).workbook().clone();
    wb.sheets[0].set_cell(
        0,
        0,
        Cell {
            formula: Some("B1:B2".into()),
            array_range: Some(MergedRange::clamped(0, 0, 1, 0)),
            ..Default::default()
        },
    );
    let w = editor(EditSession::from_workbook(wb));
    w.set_ui_rtl(true);
    press(&w, Key::DownArrow);
    press(&w, "7");
    press(&w, Key::Return);
    assert_eq!(w.get_address(), "A2");
    assert_eq!(w.get_draft(), "7");
    assert!(w.get_inline_edit() && w.get_message().contains("صفيف"));
    assert!(!w.get_dirty() && !w.get_can_undo());
    ctrl(&w, "z");
    assert_eq!(w.get_draft(), "");
    assert!(!w.invoke_action(A::Clear, 0));
    assert!(w.get_message().contains("صفيف"));
}

fn cached_workbook() -> Workbook {
    let mut wb = EditSession::new_blank(false).workbook().clone();
    wb.sheets[0].set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(5.),
            ..Default::default()
        },
    );
    wb.sheets[0].set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(120.),
            formula: Some("CUBEVALUE(\"Sales\",A1)".into()),
            ..Default::default()
        },
    );
    wb
}

#[test]
fn stale_exports_and_save_require_fresh_confirmation_each_time() {
    let w = editor(EditSession::from_workbook(cached_workbook()));
    assert!(!w.get_recalc_incomplete());
    input(&w, "6");
    assert!(w.get_recalc_incomplete() && w.get_unsupported_formulas());
    w.set_ui_rtl(true);
    assert!(w.get_recalc_warning().contains("قديمة"));
    w.set_ui_rtl(false);
    let dir = std::env::temp_dir().join(format!("jadawel-stale-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (kind, ext, action) in [
        ("export", "csv", A::Export),
        ("export", "tsv", A::Export),
        ("export", "xlsx", A::Export),
        ("save", "xlsx", A::Save),
    ] {
        let target = dir.join(format!("{kind}.{ext}"));
        let path = target.to_string_lossy();
        w.set_parameter(path.as_ref().into());
        assert!(!w.invoke_action(action, 0));
        assert!(!target.exists());
        w.invoke_open_dialog(kind.into(), path.as_ref().into());
        press(&w, Key::Return);
        assert!(w.get_confirming_stale());
        assert!(!target.exists());
        press(&w, Key::Escape);
        assert!(!w.get_confirming_stale() && !target.exists());
        w.invoke_open_dialog(kind.into(), path.as_ref().into());
        press(&w, Key::Return);
        assert!(!target.exists());
        press(&w, Key::Tab);
        press(&w, Key::Return);
        assert!(target.exists(), "{}", w.get_message());
        assert!(w.get_dialog().is_empty() && !w.get_confirming_stale());
        assert!(w.get_recalc_incomplete());
        std::fs::remove_file(target).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn sheet_recalculation_warnings_follow_undo_redo_and_style_revisions() {
    let mut wb = cached_workbook();
    wb.sheets.push(Sheet::new("Other"));
    let w = editor(EditSession::from_workbook(wb));
    w.set_parameter("Renamed".into());
    act(&w, A::Rename, 0);
    assert!(w.get_unsupported_formulas());
    act(&w, A::Undo, 0);
    assert!(!w.get_recalc_incomplete());
    act(&w, A::Redo, 0);
    assert!(w.get_unsupported_formulas());
    act(&w, A::Bold, 0);
    assert!(w.get_recalc_incomplete());
    act(&w, A::DeleteSheet, 0);
    assert!(!w.get_recalc_incomplete());
    act(&w, A::Undo, 0);
    assert!(w.get_unsupported_formulas());
    act(&w, A::Redo, 0);
    assert!(!w.get_recalc_incomplete());
}

#[test]
fn selection_avoids_hidden_axes_on_open_switch_and_structural_edits() {
    let mut s = EditSession::new_blank(false);
    s.set_row_height(0, 0, 0.).unwrap();
    s.set_col_width(0, 0, 0.).unwrap();
    s.set_row_height(0, 2, 0.).unwrap();
    s.set_col_width(0, 2, 0.).unwrap();
    s.add_sheet("Other", false).unwrap();
    let mut wb = s.workbook().clone();
    wb.sheets[1].hidden_row_ranges = vec![(0, 9), (11, 12)];
    let w = editor(EditSession::from_workbook(wb));
    assert_eq!(w.get_address(), "B2");
    act(&w, A::SelectSheet, 1);
    assert_eq!(w.get_address(), "A11");
    act(&w, A::DeleteRow, 0);
    assert_eq!(w.get_address(), "A13");
    act(&w, A::SelectSheet, 0);
    assert_eq!(w.get_address(), "B2");
    act(&w, A::DeleteRow, 0);
    act(&w, A::DeleteCol, 0);
    assert_eq!(w.get_address(), "C3");
    input(&w, "visible");
    assert_eq!(w.get_display_value(), "visible");
    act(&w, A::Undo, 0);
    act(&w, A::Undo, 0);
    // The column was deleted from there.
    assert_eq!(w.get_address(), "B3");
}

#[test]
fn undo_cancels_draft_even_above_history_limit_and_reports_barrier() {
    let mut wb = EditSession::new_blank(false).workbook().clone();
    for row in 1000..1513 {
        // Each one is different, so that moving them changes every cell.
        let large = Cell {
            value: CellValue::text(format!("{row}{}", "x".repeat(32763))),
            ..Default::default()
        };
        wb.sheets[0].set_cell(row, 0, large);
    }
    let w = editor(EditSession::from_workbook(wb));
    input(&w, "original");
    assert!(w.get_can_undo() && !w.get_history_limited());
    // This moves all of the texts, which is more than the history has room for.
    act(&w, A::InsertRow, 0);
    assert!(!w.get_can_undo() && w.get_history_limited());
    w.invoke_focus_formula();
    w.set_draft("pending".into());
    ctrl(&w, "z");
    assert_eq!(w.get_draft(), "");
    assert!(w.get_message().is_empty());
    w.set_ui_rtl(false);
    ctrl(&w, "z");
    assert!(w.get_message().contains("16 MiB"));
    w.set_ui_rtl(true);
    ctrl(&w, "z");
    assert!(w.get_message().contains("التراجع"));
    assert_eq!(w.get_display_value(), "");
}

#[test]
fn draft_undo_leaves_prior_history_and_redo_intact() {
    let w = editor(EditSession::new_blank(false));
    input(&w, "one");
    input(&w, "two");
    act(&w, A::Undo, 0);
    press(&w, "3");
    ctrl(&w, "z");
    assert_eq!(w.get_draft(), "one");
    assert!(w.get_can_redo() && w.get_can_undo());
    act(&w, A::Redo, 0);
    assert_eq!(w.get_draft(), "two");
}

#[test]
fn save_lists_only_features_present_across_the_workbook() {
    let mut wb = EditSession::new_blank(false).workbook().clone();
    let mut other = Sheet::new("Other");
    other.charts.push(Default::default());
    other.images.push(ImagePlaceholder {
        name: "Image".into(),
        description: None,
        ..Default::default()
    });
    other.set_cell(
        2,
        3,
        Cell {
            hyperlink: Some(
                Hyperlink {
                    target: "#A1".into(),
                    display: None,
                    tooltip: None,
                    is_external: false,
                }
                .into(),
            ),
            ..Default::default()
        },
    );
    wb.sheets.push(other);
    let w = editor(EditSession::from_workbook(wb));
    w.set_ui_rtl(false);
    ctrl(&w, "s");
    let en = w.get_omissions();
    assert!(
        en.contains("Pictures, charts or shapes that cannot be kept: \u{2068}Other\u{2069}"),
        "{en}"
    );
    assert!(!en.contains("Links in cells"), "{en}");
    press(&w, Key::Escape);
    w.set_ui_rtl(true);
    ctrl(&w, "s");
    let ar = w.get_omissions();
    assert!(
        ar.contains("صور أو مخططات أو أشكال لا يمكن الاحتفاظ بها: \u{2068}Other\u{2069}"),
        "{ar}"
    );
    assert!(!ar.contains("الروابط في الخلايا"), "{ar}");
    press(&w, Key::Escape);
    act(&w, A::SelectSheet, 1);
    act(&w, A::DeleteSheet, 0);
    ctrl(&w, "s");
    assert!(w.get_omissions().is_empty());
}

#[test]
fn save_does_not_warn_about_pictures_that_are_kept() {
    let session = EditSession::open(
        include_bytes!("../../jadawel-core/tests/fixtures/mixed.xlsx"),
        Some("mixed.xlsx"),
        &Default::default(),
    )
    .unwrap();
    assert!(!session.workbook().sheets[0].images.is_empty());
    let w = editor(session);
    w.set_ui_rtl(false);
    ctrl(&w, "s");
    // The theme and margins stay too, although the model does not have them.
    assert_eq!(w.get_omissions(), "");
}

#[test]
fn save_warns_about_pictures_that_could_not_be_read() {
    // Change one byte of the only picture, which breaks its checksum.
    let mut bytes = include_bytes!("../../jadawel-core/tests/fixtures/mixed.xlsx").to_vec();
    let name = b"xl/media/image1.png";
    let entry = bytes.windows(name.len()).position(|w| w == name).unwrap();
    bytes[entry + name.len() + 20] ^= 0xff;
    let session = EditSession::open(&bytes, Some("mixed.xlsx"), &Default::default()).unwrap();
    let w = editor(session);
    w.set_ui_rtl(true);
    ctrl(&w, "s");
    assert!(w.get_omissions().contains("صور أو مخططات"));
    press(&w, Key::Escape);
    w.set_ui_rtl(false);
    ctrl(&w, "s");
    assert!(w
        .get_omissions()
        .contains("• Pictures, charts or shapes that cannot be kept: \u{2068}"));
}

/// A workbook with macros and a signature, one of whose sheets has a new name.
fn macro_book() -> EditSession {
    let package = package::Package::new()
        .part("_xmlsignatures/sig1.xml", "application/xml", "<x/>")
        .part(
            "xl/vbaProject.bin",
            "application/vnd.ms-office.vbaProject",
            vec![1],
        )
        .link(
            "xl/workbook.xml",
            "rId9",
            "http://schemas.microsoft.com/office/2006/relationships/vbaProject",
            "vbaProject.bin",
        );
    let name = Some("macros.xlsm");
    let mut session = EditSession::open(&package.bytes(), name, &Default::default()).unwrap();
    session.rename_sheet(0, "Income").unwrap();
    session
}

#[test]
fn a_file_with_macros_can_keep_them() {
    let w = editor(macro_book());
    let text = |rtl, name: &str| {
        w.set_ui_rtl(rtl);
        w.invoke_open_dialog("save".into(), name.into());
        let text = w.get_omissions().to_string();
        press(&w, Key::Escape);
        text
    };
    assert!(text(false, "a.xlsx").contains("• Macros"));
    assert!(text(true, "a.xlsx").contains("• وحدات الماكرو"));
    let kept = text(false, "a.XLSM");
    assert!(!kept.contains("• Macros") && kept.contains("• The digital signature"));
    assert!(kept.contains("The macros stay") && kept.contains("Sales"));
    assert!(text(true, "a.xlsm").contains("تبقى وحدات الماكرو"));
}

/// Sheets in both languages that lose much more than the dialog can show at once.
fn losing_book() -> EditSession {
    let everything = r#"<customProperties/><scenarios/><conditionalFormatting/><dataValidations/><dataConsolidate/><customSheetViews/><cellWatches/><ignoredErrors/><oleObjects/><controls/>"#;
    let mut book = package::Package::new();
    for sheet in [package::SALES, package::ARABIC] {
        book = book.after(sheet, "</sheetData>", everything);
    }
    for path in ["xl/vbaProject.bin", "xl/theme/theme1.xml", "xl/new.xml"] {
        book = book.part(path, "application/octet-stream", "<x/>");
    }
    let name = Some("losses.xlsx");
    let mut wb = jadawel_core::parse_bytes(&book.bytes(), name, &Default::default()).unwrap();
    // A save that starts from the file keeps most of this.
    wb.forget_source();
    EditSession::from_workbook(wb)
}

#[test]
fn a_long_list_of_losses_scrolls_by_keyboard_and_leaves_the_buttons_in_reach() {
    init_platform(true);
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, losing_book(), None).unwrap();
    w.show().unwrap();
    w.invoke_focus_grid();
    // The test window keeps its size in pixels, so set both sizes.
    let resize = |(width, height), scale_factor| {
        let size = LogicalSize::new(width, height);
        let window = w.window();
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        window.set_size(size.to_physical(scale_factor));
        window.dispatch_event(WindowEvent::Resized { size });
    };
    resize((860., 540.), 1.);
    for (rtl, dark) in [(false, true), (true, true), (true, false)] {
        w.set_ui_rtl(rtl);
        w.set_dark_theme(dark);
        ctrl(&w, "s");
        let text = w.get_omissions();
        assert!(text.lines().count() > 12, "{text}");
        assert!(text.contains("\u{2068}Sales\u{2069}"));
        assert!(text.contains("\u{2068}المبيعات\u{2069}"));
        assert_eq!(w.get_losses_scrolled(), 0.);
        for size in [(860., 540.), (1360., 840.)] {
            if let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                resize(size, 2.);
                w.invoke_redraw(0., 0.);
                let image = w.window().take_snapshot().unwrap();
                let mut pixmap = tiny_skia::Pixmap::new(image.width(), image.height()).unwrap();
                pixmap.data_mut().copy_from_slice(image.as_bytes());
                let name = format!(
                    "losses-{}-{}-{}-2x.png",
                    if rtl { "ar" } else { "en" },
                    if dark { "dark" } else { "light" },
                    size.0
                );
                pixmap.save_png(dir.join(name)).unwrap();
            }
            resize(size, 1.);
        }
        press(&w, Key::PageDown);
        let first = w.get_losses_scrolled();
        assert!(first > 0.);
        for _ in 0..20 {
            press(&w, Key::PageDown);
        }
        let end = w.get_losses_scrolled();
        press(&w, Key::PageDown);
        assert!(end >= first && w.get_losses_scrolled() == end);
        press(&w, Key::PageUp);
        assert!(w.get_losses_scrolled() < end);
        // The file name still has the keyboard.
        assert_eq!(w.get_dialog(), "save");
        press(&w, Key::Escape);
        assert!(w.get_dialog().is_empty() && w.get_omissions().is_empty());
    }

    // The same dialog for a file that can have macros.
    if let Some(dir) = std::env::var_os("JADAWEL_SNAPSHOT_DIR") {
        bind_editor(&w, macro_book(), None).unwrap();
        resize((1360., 840.), 2.);
        for (name, rtl, dark) in [("ar-dark", true, true), ("en-light", false, false)] {
            w.set_ui_rtl(rtl);
            w.set_dark_theme(dark);
            w.invoke_open_dialog("save".into(), "macros-1.xlsm".into());
            w.invoke_redraw(0., 0.);
            let image = w.window().take_snapshot().unwrap();
            let mut pixmap = tiny_skia::Pixmap::new(image.width(), image.height()).unwrap();
            pixmap.data_mut().copy_from_slice(image.as_bytes());
            let path = std::path::Path::new(&dir).join(format!("macros-{name}-2x.png"));
            pixmap.save_png(path).unwrap();
            press(&w, Key::Escape);
        }
    }
}

#[test]
fn a_screen_reader_can_read_what_would_be_lost() {
    let w = editor(losing_book());
    w.set_ui_rtl(false);
    ctrl(&w, "s");
    let text = w.get_omissions();
    let label = i_slint_backend_testing::ElementQuery::from_root(&w)
        .match_predicate(move |e| e.accessible_label().is_some_and(|l| l == text))
        .find_first();
    assert!(label.is_some());
}

#[test]
fn destructive_dialogs_cycle_keyboard_focus_and_default_to_cancel() {
    let w = editor(EditSession::new_blank(false));
    act(&w, A::AddSheet, 0);
    let open = |kind: &str| w.invoke_open_dialog(kind.into(), "".into());
    open("delete");
    press(&w, Key::Return);
    assert!(w.get_dialog().is_empty());
    assert_eq!(w.get_sheets().row_count(), 2);
    open("delete");
    press(&w, Key::Tab);
    press(&w, Key::Backtab);
    press(&w, " ");
    assert!(w.get_dialog().is_empty());
    assert_eq!(w.get_sheets().row_count(), 2);
    open("delete");
    press(&w, Key::Backtab);
    press(&w, Key::Return);
    assert_eq!(w.get_sheets().row_count(), 1);
    open("discard");
    press(&w, Key::Tab);
    press(&w, Key::Escape);
    assert!(w.get_dialog().is_empty());
    let discarded = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = discarded.clone();
    w.on_discard(move || flag.set(true));
    // Save has the focus. Then come Keep editing and Discard changes.
    open("discard");
    press(&w, Key::Tab);
    press(&w, " ");
    assert!(w.get_dialog().is_empty() && !discarded.get());
    open("discard");
    press(&w, Key::Backtab);
    press(&w, " ");
    assert!(discarded.get());
}

#[test]
fn arabic_errors_cover_merges_extensions_limits_and_sheet_operations() {
    let w = editor(EditSession::new_blank(false));
    w.set_ui_rtl(true);
    assert!(!w.invoke_action(A::Merge, 0));
    assert!(w.get_message().contains("للدمج"));
    w.set_parameter("file.bad".into());
    for action in [A::Save, A::Export] {
        assert!(!w.invoke_action(action, 0));
        assert!(w.get_message().contains("امتداد"));
    }
    assert!(!w.invoke_action(A::DeleteSheet, 0));
    assert!(w.get_message().contains("الورقة"));
    w.set_draft("a".repeat(32768).into());
    assert!(!w.invoke_action(A::Commit, 0));
    assert!(w.get_message().contains("الأحرف"));
    act(&w, A::Cancel, 0);
    assert!(w.invoke_navigate(500, 500, true));
    assert!(!w.invoke_action(A::Bold, 0));
    assert!(w.get_message().contains("نطاق التنسيق"));
}

#[test]
fn array_activated_unsupported_and_oversized_arrays_flag_stale_exports() {
    // 1. Array B1:B2 = A1:A2, C1 = IF(B2, CUBEVALUE("Sales",5), 0) cached as 0.
    // Changing A2 from 0 to 1 activates the unsupported CUBEVALUE branch in pass 2.
    let mut wb = EditSession::new_blank(false).workbook().clone();
    wb.sheets[0].set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(0.),
            ..Default::default()
        },
    );
    wb.sheets[0].set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(0.),
            ..Default::default()
        },
    );
    wb.sheets[0].set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(0.),
            formula: Some("A1:A2".into()),
            array_range: Some(MergedRange::clamped(0, 1, 1, 1)),
            ..Default::default()
        },
    );
    wb.sheets[0].set_cell(
        0,
        2,
        Cell {
            value: CellValue::Number(0.),
            formula: Some("IF(B2,CUBEVALUE(\"Sales\",5),0)".into()),
            ..Default::default()
        },
    );
    let w = editor(EditSession::from_workbook(wb));
    press(&w, Key::DownArrow);
    assert_eq!(w.get_address(), "A2");
    input(&w, "1");
    assert!(
        w.get_recalc_incomplete() && w.get_unsupported_formulas(),
        "second-pass unsupported formula must trigger stale recalculation warning"
    );
    let dir = std::env::temp_dir().join(format!("jadawel-stale-arr-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("out.csv");
    w.set_parameter(target.to_string_lossy().as_ref().into());
    assert!(
        !w.invoke_action(A::Export, 0),
        "CSV export must require confirmation when pass-2 unsupported formula is stale"
    );
    assert!(!target.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oversized_array_skipped_during_recalc_flags_stale_exports() {
    let mut big_wb = EditSession::new_blank(false).workbook().clone();
    big_wb.sheets[0].set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(1.),
            ..Default::default()
        },
    );
    big_wb.sheets[0].set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(1.),
            formula: Some("A1:A4097".into()),
            array_range: Some(MergedRange::clamped(0, 1, 4096, 1)),
            ..Default::default()
        },
    );
    let w = editor(EditSession::from_workbook(big_wb));
    input(&w, "2");
    assert!(
        w.get_recalc_incomplete() && w.get_unsupported_formulas(),
        "skipped >4096-cell array must mark recalculation incomplete"
    );
}

#[test]
fn hidden_merged_anchor_click_preserves_merge_identity() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "keep").unwrap();
    s.set_cell_input(0, 0, 1, "merged").unwrap();
    s.merge_cells(0, 0, 1, 0, 3).unwrap();
    s.set_col_width(0, 1, 0.).unwrap();
    s.set_col_width(0, 2, 0.).unwrap();

    let layout = jadawel_core::GridLayout::for_editor(&s.workbook().sheets[0]);
    let x_in_a1 = layout.header_col_width() + 10.;
    let x_in_d1 = layout.header_col_width() + layout.col_offset(3) as f32 + 10.;
    let y_in_row1 = layout.header_row_height() + 10.;

    let w = editor(s);
    assert_eq!(w.get_address(), "A1");
    assert!(w.invoke_pick(x_in_d1, y_in_row1, false));
    assert_eq!(
        w.get_address(),
        "B1",
        "clicking visible D1 of B1:D1 with hidden B/C must keep merge anchor B1"
    );
    input(&w, "updated-merge");
    assert_eq!(w.get_display_value(), "updated-merge");
    // Move left to A1 and confirm A1 was untouched.
    assert!(w.invoke_pick(x_in_a1, y_in_row1, false));
    assert_eq!(w.get_address(), "A1");
    assert_eq!(w.get_display_value(), "keep");
    // Click visible D1 again and press Enter: must stay in visible column D (D2), not jump to A2.
    assert!(w.invoke_pick(x_in_d1, y_in_row1, false));
    assert_eq!(w.get_address(), "B1");
    press(&w, Key::Return);
    assert_eq!(
        w.get_address(),
        "D2",
        "Enter from visible D1 of B1:D1 with hidden B/C must land on D2, not A2"
    );
}

#[test]
fn hidden_merged_row_anchor_tab_preserves_visible_row() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 1, 0, "merged-rows").unwrap();
    s.merge_cells(0, 1, 0, 3, 0).unwrap();
    s.set_row_height(0, 1, 0.).unwrap();
    s.set_row_height(0, 2, 0.).unwrap();

    let layout = jadawel_core::GridLayout::for_editor(&s.workbook().sheets[0]);
    let x_in_col_a = layout.header_col_width() + 10.;
    let y_in_a4 = layout.header_row_height() + layout.row_offset(3) as f32 + 10.;

    let w = editor(s);
    assert!(w.invoke_pick(x_in_col_a, y_in_a4, false));
    assert_eq!(w.get_address(), "A2");
    press(&w, Key::Tab);
    assert_eq!(
        w.get_address(),
        "B4",
        "Tab from visible A4 of A2:A4 with hidden rows 2/3 must land on B4"
    );
}

#[test]
fn pass2_range_limit_marks_recalc_incomplete() {
    let mut wb = EditSession::new_blank(false).workbook().clone();
    let sh = &mut wb.sheets[0];
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(1.),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(0.),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(1.),
            formula: Some("A1:A2".into()),
            array_range: Some(MergedRange::clamped(0, 1, 1, 1)),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        1,
        Cell {
            value: CellValue::Number(0.),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        2,
        Cell {
            value: CellValue::Number(0.),
            formula: Some("IF(B2,SUMPRODUCT(D1:D200001*1),0)".into()),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        3,
        Cell {
            value: CellValue::Number(7.),
            ..Default::default()
        },
    );
    let w = editor(EditSession::from_workbook(wb));
    assert!(!w.get_recalc_incomplete());
    assert!(w.invoke_navigate(1, 0, false));
    assert_eq!(w.get_address(), "A2");
    input(&w, "1");
    assert!(
        w.get_recalc_incomplete() && w.get_unsupported_formulas(),
        "pass-2 range limit retaining cached C1=0 must require export confirmation"
    );
}

#[test]
fn unparseable_array_with_empty_anchor_marks_recalc_incomplete() {
    let mut wb = EditSession::new_blank(false).workbook().clone();
    let sh = &mut wb.sheets[0];
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(2.),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Empty,
            formula: Some("A1*{1;2".into()),
            array_range: Some(MergedRange::clamped(0, 1, 1, 1)),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        1,
        Cell {
            value: CellValue::Number(4.),
            ..Default::default()
        },
    );
    let w = editor(EditSession::from_workbook(wb));
    assert_eq!(w.get_address(), "A1");
    input(&w, "3");
    assert!(
        w.get_recalc_incomplete() && w.get_unsupported_formulas(),
        "unparseable multi-cell array with empty anchor and cached follower must mark recalc incomplete"
    );
}

#[test]
fn nested_iferror_range_limit_marks_recalc_incomplete() {
    let mut wb = EditSession::new_blank(false).workbook().clone();
    let sh = &mut wb.sheets[0];
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(1.),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(0.),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(1.),
            formula: Some("A1:A2".into()),
            array_range: Some(MergedRange::clamped(0, 1, 1, 1)),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        1,
        Cell {
            value: CellValue::Number(0.),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        2,
        Cell {
            value: CellValue::Number(0.),
            formula: Some("IF(B2,IFERROR(SUMPRODUCT(D1:D200001*1),0),0)".into()),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        3,
        Cell {
            value: CellValue::Number(7.),
            ..Default::default()
        },
    );
    let w = editor(EditSession::from_workbook(wb));
    assert!(!w.get_recalc_incomplete());
    assert!(w.invoke_navigate(1, 0, false));
    assert_eq!(w.get_address(), "A2");
    input(&w, "1");
    assert!(
        w.get_recalc_incomplete() && w.get_unsupported_formulas(),
        "IFERROR swallowing a nested pass-2 range limit must still mark recalculation incomplete"
    );
}

#[test]
fn literal_limit_error_in_iferror_updates_without_incomplete_flag() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "5").unwrap();
    s.set_cell_input(0, 0, 1, "=IFERROR(A1,0)").unwrap();
    let w = editor(s);
    assert!(!w.get_recalc_incomplete());
    assert_eq!(w.get_address(), "A1");
    input(&w, "#LIMIT!");
    assert!(
        !w.get_recalc_incomplete() && !w.get_unsupported_formulas(),
        "literal #LIMIT! handled by IFERROR must not mark recalculation incomplete"
    );
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(w.get_address(), "B1");
    assert_eq!(w.get_display_value(), "0");
}

/// The same workbook as a file that another program saved. Its results are kept when there
/// are no better ones. Those that Jadawel worked out itself are not: they were for the cells
/// as they were before.
fn saved_elsewhere(s: &EditSession) -> EditSession {
    let mut book = s.workbook().clone();
    for cell in book.sheets[0].cells.values_mut() {
        cell.worked_out = Default::default();
    }
    EditSession::from_workbook(book)
}

fn a_limit_behind_a_reference_book() -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 3, "5").unwrap();
    s.set_cell_input(0, 0, 0, "=D1").unwrap();
    s.set_cell_input(0, 0, 1, "=A1").unwrap();
    s.set_cell_input(0, 0, 2, "=IFERROR(A1,0)").unwrap();
    s
}

fn a_limit_behind_a_reference(expected: &str, w: JadawelEditor) {
    assert_eq!(w.get_address(), "A1");
    input(&w, "=SUMPRODUCT(D1:D200001*1)");
    assert!(w.get_recalc_incomplete() && w.get_unsupported_formulas());
    // Dependent B1 (=A1) and C1 (=IFERROR(A1,0)) must both preserve their cached 5.
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(w.get_address(), "B1");
    assert_eq!(w.get_display_value(), expected);
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(w.get_address(), "C1");
    assert_eq!(w.get_display_value(), expected);
}

#[test]
fn genuine_limit_error_preserves_dependent_cached_values() {
    a_limit_behind_a_reference(
        "5",
        editor(saved_elsewhere(&a_limit_behind_a_reference_book())),
    );
}

#[test]
fn a_limit_behind_a_reference_does_not_keep_a_result_of_our_own() {
    a_limit_behind_a_reference("#LIMIT!", editor(a_limit_behind_a_reference_book()));
}

fn a_limit_behind_a_lookup_book() -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 3, "5").unwrap();
    s.set_cell_input(0, 0, 0, "=D1").unwrap();
    s.set_cell_input(0, 0, 1, "=INDEX(A1:A1,1)").unwrap();
    s.set_cell_input(0, 0, 2, "=IFERROR(INDEX(A1:A1,1),0)")
        .unwrap();
    // E1 (col 4) is blank; F1 (col 5) uses blank-matching SUMIF against A1:A1.
    s.set_cell_input(0, 0, 5, r#"=SUMIF(E1:E1,"",A1:A1)"#)
        .unwrap();
    s
}

fn a_limit_behind_a_lookup(expected: &str, w: JadawelEditor) {
    assert_eq!(w.get_address(), "A1");
    input(&w, "=SUMPRODUCT(D1:D200001*1)");
    assert!(w.get_recalc_incomplete() && w.get_unsupported_formulas());
    for (col_step, addr) in [(1, "B1"), (1, "C1"), (3, "F1")] {
        for _ in 0..col_step {
            assert!(w.invoke_navigate(0, 1, false));
        }
        assert_eq!(w.get_address(), addr);
        assert_eq!(
            w.get_display_value(),
            expected,
            "{addr} must only preserve a 5 of the file when A1 hits range limit"
        );
    }
}

#[test]
fn lookup_and_aggregate_dependents_preserve_cached_values_on_limit() {
    a_limit_behind_a_lookup(
        "5",
        editor(saved_elsewhere(&a_limit_behind_a_lookup_book())),
    );
}

#[test]
fn a_limit_behind_a_lookup_does_not_keep_a_result_of_our_own() {
    a_limit_behind_a_lookup("#LIMIT!", editor(a_limit_behind_a_lookup_book()));
}

#[test]
fn array_clearing_limit_triggers_pass2_recalc_for_dependents() {
    let mut wb = EditSession::new_blank(false).workbook().clone();
    let sh = &mut wb.sheets[0];
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(10.),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(0.),
            formula: Some("SUMPRODUCT(D1:D200001*1)".into()),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(10.),
            formula: Some("A1:A2".into()),
            array_range: Some(MergedRange::clamped(0, 1, 1, 1)),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        1,
        Cell {
            value: CellValue::Number(0.),
            ..Default::default()
        },
    );
    // C1 = B1 + E1 (cached 11 with E1 = 1); changing E1 to 2 must recompute C1 = 12.
    sh.set_cell(
        0,
        2,
        Cell {
            value: CellValue::Number(11.),
            formula: Some("B1+E1".into()),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        4,
        Cell {
            value: CellValue::Number(1.),
            ..Default::default()
        },
    );
    let w = editor(EditSession::from_workbook(wb));
    for _ in 0..4 {
        assert!(w.invoke_navigate(0, 1, false));
    }
    assert_eq!(w.get_address(), "E1");
    input(&w, "2");
    assert!(w.invoke_navigate(0, -1, false));
    assert!(w.invoke_navigate(0, -1, false));
    assert_eq!(w.get_address(), "C1");
    assert_eq!(
        w.get_display_value(),
        "12",
        "C1=B1+E1 must recompute to 12 when B1 clears Pass-1 limit during array projection"
    );
}

#[test]
fn unmaterialized_limited_follower_preserves_countblank_and_dependent_cache() {
    // Omitting B2 (unmaterialized follower) while A2 hits a range limit:
    // - C1 = COUNTBLANK(B1:B2)+E1 (cached 10) must see unmaterialized limited B2 and keep 10.
    // - F1 = B2+E1 (cached 1) must not keep Pass-1's provisional 2 once Pass 2 sees B2 limited.
    let mut wb = EditSession::new_blank(false).workbook().clone();
    let sh = &mut wb.sheets[0];
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(10.),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(0.),
            formula: Some("SUMPRODUCT(D1:D200001*1)".into()),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(10.),
            formula: Some("A1:A2".into()),
            array_range: Some(MergedRange::clamped(0, 1, 1, 1)),
            ..Default::default()
        },
    );
    // B2 intentionally omitted (unmaterialized follower).
    sh.set_cell(
        0,
        2,
        Cell {
            value: CellValue::Number(10.),
            formula: Some("COUNTBLANK(B1:B2)+E1".into()),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        4,
        Cell {
            value: CellValue::Number(1.),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        5,
        Cell {
            value: CellValue::Number(1.),
            formula: Some("B2+E1".into()),
            ..Default::default()
        },
    );
    let w = editor(EditSession::from_workbook(wb));
    for _ in 0..4 {
        assert!(w.invoke_navigate(0, 1, false));
    }
    assert_eq!(w.get_address(), "E1");
    input(&w, "2");
    assert!(w.get_recalc_incomplete());
    assert!(w.invoke_navigate(0, -1, false));
    assert!(w.invoke_navigate(0, -1, false));
    assert_eq!(w.get_address(), "C1");
    assert_eq!(
        w.get_display_value(),
        "10",
        "COUNTBLANK over unmaterialized limited follower B2 must preserve cached 10"
    );
    for _ in 0..3 {
        assert!(w.invoke_navigate(0, 1, false));
    }
    assert_eq!(w.get_address(), "F1");
    assert_eq!(
        w.get_display_value(),
        "1",
        "F1=B2+E1 must restore original cached 1 instead of provisional Pass-1 value 2"
    );
}

#[test]
fn sumif_updates_when_limited_sum_row_is_excluded_by_criteria() {
    // A1:A2 = {1, 0}, B1 = 10, B2 hits range limit (excluded by A2 = 0 != 1).
    // Changing B1 from 10 to 25 must update C1 = SUMIF(A1:A2,1,B1:B2) to 25!
    let mut wb = EditSession::new_blank(false).workbook().clone();
    let sh = &mut wb.sheets[0];
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(1.),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(0.),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(10.),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        1,
        Cell {
            value: CellValue::Number(0.),
            formula: Some("SUMPRODUCT(D1:D200001*1)".into()),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        2,
        Cell {
            value: CellValue::Number(10.),
            formula: Some("SUMIF(A1:A2,1,B1:B2)".into()),
            ..Default::default()
        },
    );
    let w = editor(EditSession::from_workbook(wb));
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(w.get_address(), "B1");
    input(&w, "25");
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(w.get_address(), "C1");
    assert_eq!(
        w.get_display_value(),
        "25",
        "excluded limited row B2 must not freeze SUMIF(A1:A2,1,B1:B2)"
    );
}

#[test]
fn dependent_array_anchor_restores_original_cache_on_follower_limit() {
    // F1:F2 is an array formula `B2+E1` cached at 1; when E1 changes 1->2 and unmaterialized
    // B2 acquires a limit from A2, F1 must restore original cached 1 rather than Pass-1's 2.
    let mut wb = EditSession::new_blank(false).workbook().clone();
    let sh = &mut wb.sheets[0];
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(10.),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(0.),
            formula: Some("SUMPRODUCT(D1:D200001*1)".into()),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(10.),
            formula: Some("A1:A2".into()),
            array_range: Some(MergedRange::clamped(0, 1, 1, 1)),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        4,
        Cell {
            value: CellValue::Number(1.),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        5,
        Cell {
            value: CellValue::Number(1.),
            formula: Some("B2+E1".into()),
            array_range: Some(MergedRange::clamped(0, 5, 1, 5)),
            ..Default::default()
        },
    );
    let mut session = EditSession::from_workbook(wb.clone());
    session.set_cell_input(0, 0, 4, "2").unwrap();
    assert_eq!(
        session.workbook().sheets[0]
            .get_cell(0, 5)
            .map(|c| &c.value),
        Some(&CellValue::Number(1.)),
        "dependent array anchor F1 must restore original cached 1 when B2 becomes limited"
    );
    assert!(
        session.workbook().sheets[0].get_cell(1, 5).is_none(),
        "originally absent array follower F2 must remain unmaterialized when B2 becomes limited"
    );
    let w = editor(EditSession::from_workbook(wb));
    for _ in 0..4 {
        assert!(w.invoke_navigate(0, 1, false));
    }
    assert_eq!(w.get_address(), "E1");
    input(&w, "2");
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(w.get_address(), "F1");
    assert_eq!(
        w.get_display_value(),
        "1",
        "dependent array anchor F1 must restore original cached 1 when B2 becomes limited"
    );
    assert!(w.invoke_navigate(1, 0, false));
    assert_eq!(w.get_address(), "F2");
    assert_eq!(
        w.get_display_value(),
        "",
        "originally absent array follower F2 must not retain provisional value 2"
    );
}

fn assert_uncached_pass2_wrapped_unsupported_flags_incomplete(is_array: bool) {
    // Uncached ordinary formula C1 = IF(B2,IFERROR(CUBEVALUE("Sales",5),-1),0) and uncached array
    // formula C1:C2 = IF(B2,IFERROR(CUBEVALUE("Sales",5),-1),0) must both report unsupported_formulas
    // when Pass 2 activates CUBEVALUE("Sales",5) after replacing provisional 0 with -1.
    let mut wb = EditSession::new_blank(false).workbook().clone();
    wb.sheets[0].set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(0.),
            ..Default::default()
        },
    );
    wb.sheets[0].set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(0.),
            ..Default::default()
        },
    );
    wb.sheets[0].set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(0.),
            formula: Some("A1:A2".into()),
            array_range: Some(MergedRange::clamped(0, 1, 1, 1)),
            ..Default::default()
        },
    );
    wb.sheets[0].set_cell(
        0,
        2,
        Cell {
            value: CellValue::Empty,
            formula: Some("IF(B2,IFERROR(CUBEVALUE(\"Sales\",5),-1),0)".into()),
            array_range: is_array.then(|| MergedRange::clamped(0, 2, 1, 2)),
            ..Default::default()
        },
    );
    let w = editor(EditSession::from_workbook(wb));
    press(&w, Key::DownArrow);
    assert_eq!(w.get_address(), "A2");
    input(&w, "1");
    assert!(
        w.get_recalc_incomplete() && w.get_unsupported_formulas(),
        "uncached Pass-2 wrapped unsupported formula (is_array={is_array}) must flag stale export warning"
    );
    assert!(w.invoke_navigate(-1, 2, false));
    assert_eq!(w.get_address(), "C1");
    // The -1 is no result: Excel can work the formula out.
    assert_eq!(w.get_display_value(), "#UNKNOWN!");
    w.set_ui_rtl(false);
    assert!(w.get_cell_note().contains("cannot work out"));
    w.set_cell_error("#LIMIT!".into());
    assert!(w.get_cell_note().contains("too large"));
}

#[test]
fn uncached_pass2_wrapped_unsupported_formula_flags_incomplete_recalc() {
    assert_uncached_pass2_wrapped_unsupported_flags_incomplete(false);
}

#[test]
fn uncached_pass2_wrapped_unsupported_array_flags_incomplete_recalc() {
    assert_uncached_pass2_wrapped_unsupported_flags_incomplete(true);
}

/// The title bar lists the editor's own commands and only claims "saved" when
/// a file on this device holds every change.
#[test]
fn title_bar_commands_and_saved_state() {
    let w = editor(EditSession::new_blank(true));
    assert!(!w.get_on_disk());
    assert_eq!(w.get_titlebar_height(), 40.);
    let all: Vec<_> = (0..33)
        .map(|id| jadawel_slint::PaletteItem {
            id,
            ar: "".into(),
            en: "".into(),
            keys: "".into(),
        })
        .collect();
    let items = slint::ModelRc::new(slint::VecModel::from(all));
    assert_eq!(w.invoke_filter(items.clone(), "".into()).row_count(), 33);
    let named = slint::ModelRc::new(slint::VecModel::from(vec![
        jadawel_slint::PaletteItem {
            id: 14,
            ar: "دمج الخلايا".into(),
            en: "Merge cells".into(),
            keys: "".into(),
        },
        jadawel_slint::PaletteItem {
            id: 4,
            ar: "غامق".into(),
            en: "Bold".into(),
            keys: "Ctrl+B".into(),
        },
    ]));
    let hits = w.invoke_filter(named.clone(), "merge".into());
    assert_eq!(hits.row_count(), 1);
    assert_eq!(hits.row_data(0).unwrap().id, 14);
    assert_eq!(
        w.invoke_filter(named.clone(), "ctrl+b".into()).row_count(),
        1
    );
    assert_eq!(w.invoke_filter(named, "chart".into()).row_count(), 0);
    // Ctrl+Shift+K and F6 leave the grid's editing state alone.
    w.invoke_open_palette();
    press(&w, Key::Escape);
    press(&w, Key::F6);
    w.invoke_focus_grid();
    press(&w, "7");
    assert_eq!(w.get_draft(), "7");
    // The suite switcher always knows this app is installed.
    assert!(w.get_installed().row_data(2).unwrap());
}

/// Click a point of the window as the pointer would, through the window's event API.
fn click_at(w: &JadawelEditor, x: f32, y: f32) {
    use slint::{platform::PointerEventButton, LogicalPosition};
    let position = LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    w.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    w.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    w.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
}

/// Click the centre of the element that assistive technology reads as `label`.
fn click_label(w: &JadawelEditor, label: &str) {
    let element = i_slint_backend_testing::ElementHandle::find_by_accessible_label(w, label)
        .find(|e| e.size().width > 0.)
        .unwrap_or_else(|| panic!("no visible element labelled {label:?}"));
    let (at, size) = (element.absolute_position(), element.size());
    click_at(w, at.x + size.width / 2., at.y + size.height / 2.);
}

/// Click a row of the open File menu. The menu is its own surface: its rows
/// report positions inside it. It hangs 32px below the top of its button, 340px
/// wide, flush with the button's outer edge.
fn click_file_row(w: &JadawelEditor, label: &str) {
    let find = |label: &str| {
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(w, label)
            .find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button))
            .unwrap_or_else(|| panic!("no button labelled {label:?}"))
    };
    let rtl = w.get_ui_rtl();
    let file = find(if rtl { "ملف" } else { "File" });
    let (at, size) = (file.absolute_position(), file.size());
    let left = if rtl { at.x + size.width - 340. } else { at.x };
    let row = find(label);
    let (place, size) = (row.absolute_position(), row.size());
    click_at(
        w,
        left + place.x + size.width / 2.,
        at.y + 32. + place.y + size.height / 2.,
    );
}

fn has_label(w: &JadawelEditor, label: &str) -> bool {
    i_slint_backend_testing::ElementHandle::find_by_accessible_label(w, label)
        .any(|e| e.size().width > 0.)
}

/// Every control of the shared Maktab title bar answers a pointer click, in Arabic
/// and in English: the suite switcher and its apps, quick save, the command field
/// and a command in it, the appearance and language buttons, the window buttons and a
/// double-click on empty bar space.
#[test]
fn every_title_bar_control_answers_a_click() {
    use std::cell::RefCell;
    use std::rc::Rc;
    let w = editor(EditSession::new_blank(true));
    if !jadawel_slint::ui_has_debug_info() {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must build the tests with SLINT_EMIT_DEBUG_INFO=1"
        );
        eprintln!("SKIPPED: this build of the UI has no Slint debug info");
        return;
    }
    // Record the window actions and launches instead of acting on the test window.
    let chrome = Rc::new(RefCell::new(Vec::<String>::new()));
    let sink = chrome.clone();
    w.on_chrome(move |action| sink.borrow_mut().push(action.to_string()));
    let launched = Rc::new(RefCell::new(Vec::<i32>::new()));
    let sink = launched.clone();
    w.on_launch(move |index| sink.borrow_mut().push(index));
    let nosos_installed = w.get_installed().row_data(1).unwrap_or(false);

    for rtl in [true, false] {
        w.set_ui_rtl(rtl);
        chrome.borrow_mut().clear();
        launched.borrow_mut().clear();
        let t = |ar: &'static str, en: &'static str| if rtl { ar } else { en };

        // The app icon opens the suite switcher; an app in it is launched.
        click_label(
            &w,
            t(
                "جداول · التبديل بين تطبيقات مكتب",
                "Jadawel · Switch Maktab apps",
            ),
        );
        let nosos = match (rtl, nosos_installed) {
            (true, true) => "نصوص".to_string(),
            (false, true) => "Nosos".to_string(),
            (true, false) => "نصوص · غير مثبت، افتح maktab.hamzalabs.dev".to_string(),
            (false, false) => "Nosos · not installed, open maktab.hamzalabs.dev".to_string(),
        };
        // The switcher is its own surface: its elements report positions inside
        // it. It hangs 38px below the bar, 236px wide, flush with the start
        // zone's outer edge (10px from the window's start edge).
        let row = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w, &nosos)
            .next()
            .expect("Nosos row in the switcher");
        let (at, size) = (row.absolute_position(), row.size());
        let left = if rtl { 1360. - 10. - 236. } else { 10. };
        click_at(
            &w,
            left + at.x + size.width / 2.,
            38. + at.y + size.height / 2.,
        );
        assert_eq!(*launched.borrow(), [1]);

        click_label(&w, t("ملف", "File"));
        assert!(has_label(&w, t("حفظ باسم", "Save as")));
        click_file_row(
            &w,
            t(
                "تصدير المصنف أو الورقة النشطة",
                "Export workbook or active sheet",
            ),
        );
        assert_eq!(w.get_dialog(), "export");
        w.set_dialog("".into());
        w.invoke_focus_grid();

        // The first row is a new workbook. This one stays as it is.
        let started = Rc::new(std::cell::Cell::new(0));
        let count = started.clone();
        w.on_new_workbook(move || {
            count.set(count.get() + 1);
            true
        });
        click_label(&w, t("ملف", "File"));
        click_file_row(&w, t("مصنف جديد", "New workbook"));
        assert_eq!(started.get(), 1);
        assert!(w.get_dialog().is_empty() && w.get_message().is_empty());
        for key in ["n", "ى"] {
            ctrl(&w, key);
        }
        assert_eq!(started.get(), 3);
        w.on_new_workbook(|| false);
        ctrl(&w, "n");
        assert_eq!(
            w.get_message(),
            t("تعذّر فتح نافذة جديدة.", "Could not open a new window.")
        );
        w.set_message("".into());

        // A gallery opens separately. It can also switch the template language.
        let chosen = Rc::new(std::cell::Cell::new(None));
        let selection = chosen.clone();
        w.on_new_template(move |index, arabic| {
            selection.set(Some((index, arabic)));
            true
        });
        click_label(&w, t("ملف", "File"));
        click_file_row(&w, t("جديد من قالب", "New from Template"));
        assert_eq!(w.get_dialog(), "templates");
        assert!(has_label(&w, t("الميزانية الشهرية", "Monthly Budget")));
        press(&w, Key::DownArrow);
        press(&w, Key::Return);
        assert_eq!(chosen.get(), Some((1, rtl)));
        assert_eq!(w.get_dialog(), "");
        w.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Shift.into(),
        });
        ctrl(&w, "n");
        w.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Shift.into(),
        });
        assert_eq!(w.get_dialog(), "templates");
        assert!(has_label(&w, t("فاتورة", "Invoice")));
        press(&w, Key::UpArrow);
        press(&w, Key::Return);
        press(&w, Key::Return);
        assert_eq!(chosen.get(), Some((0, !rtl)));
        assert_eq!(w.get_dialog(), "");

        // Open asks for a file, as does Ctrl+O.
        let asked = Rc::new(std::cell::Cell::new(0));
        let count = asked.clone();
        w.on_open_files(move || count.set(count.get() + 1));
        click_label(&w, t("ملف", "File"));
        click_file_row(&w, t("فتح…", "Open…"));
        for key in ["o", "خ"] {
            ctrl(&w, key);
        }
        assert_eq!(asked.get(), 3);

        // Quick save opens the save dialog.
        click_label(&w, t("حفظ", "Save"));
        assert_eq!(w.get_dialog(), "save");
        w.set_dialog("".into());
        w.invoke_focus_grid();

        // The command field opens the palette, and a command in it runs.
        click_label(&w, palette::command_label(&w));
        assert!(has_label(&w, t("اكتب أمرًا…", "Type a command…")));
        let rail = w.get_rail_open();
        // Narrow the list to the command, as a user types it.
        for c in t("لوحة الأوراق", "sheets pane").chars() {
            press(&w, c.to_string());
        }
        // The palette is its own surface too: 440px wide, centred, 44px down.
        let row = i_slint_backend_testing::ElementHandle::find_by_accessible_label(
            &w,
            t(
                "إظهار لوحة الأوراق أو إخفاؤها",
                "Show or hide the sheets pane",
            ),
        )
        .next()
        .expect("sheets pane command in the palette");
        let (at, size) = (row.absolute_position(), row.size());
        click_at(
            &w,
            (1360. - 440.) / 2. + at.x + size.width / 2.,
            44. + at.y + size.height / 2.,
        );
        assert_eq!(w.get_rail_open(), !rail);
        assert!(!has_label(&w, t("اكتب أمرًا…", "Type a command…")));

        // Language and theme are in Settings.
        for old in ["Appearance", "Language", "المظهر", "اللغة"] {
            assert!(!has_label(&w, old), "no button {old:?} left");
        }

        // The window buttons.
        click_label(&w, t("تصغير", "Minimize"));
        click_label(&w, t("تكبير", "Maximize"));
        click_label(&w, t("إغلاق", "Close"));
        // Two plain clicks on empty bar space; the kit pairs them into maximize.
        click_at(&w, 680., 37.);
        click_at(&w, 680., 37.);
        assert_eq!(
            *chrome.borrow(),
            ["minimize", "maximize", "close", "click", "click"]
        );
    }
}

/// F6 moves the keyboard focus from the grid to the title bar's first button
/// (the grid keeps Tab), and Escape from the palette hands the keys back to the grid.
#[test]
fn f6_reaches_the_title_bar_and_escape_returns_to_the_grid() {
    let w = editor(EditSession::new_blank(true));
    // Escape closes the palette and the keys go back to the grid.
    w.invoke_open_palette();
    press(&w, Key::Escape);
    press(&w, "7");
    assert_eq!(w.get_draft(), "7");
    press(&w, Key::Escape);
    // F6 focuses the suite switcher; Return opens it, and types nothing in the grid.
    press(&w, Key::F6);
    slint::platform::update_timers_and_animations();
    assert!(!w.get_title_bar_entry_has_focus());
    press(&w, Key::Return);
    if jadawel_slint::ui_has_debug_info() {
        assert!(
            has_label(&w, "التبديل بين تطبيقات مكتب")
                || i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w, "مكتب")
                    .next()
                    .is_some()
                || i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &w,
                    "مكتب · غير مثبت، افتح maktab.hamzalabs.dev"
                )
                .next()
                .is_some()
        );
    }
    assert!(!w.get_inline_edit());
}

#[test]
fn editing_quoted_text_keeps_the_leading_apostrophe() {
    let w = editor(EditSession::new_blank(false));
    for (typed, shown, edited, after) in [
        ("'=SUM(A1)", "=SUM(A1)", "'=SUM(A12)", "=SUM(A12)"),
        ("'123", "123", "'1234", "1234"),
        ("'plain", "plain", "'plainer", "plainer"),
    ] {
        input(&w, typed);
        assert_eq!(w.get_draft(), typed);
        assert_eq!(w.get_display_value(), shown);
        press(&w, Key::F2);
        assert_eq!(w.get_draft(), typed);
        input(&w, edited);
        assert_eq!(w.get_draft(), edited);
        assert_eq!(w.get_display_value(), after);
    }
    // Deleting the apostrophe is still how text becomes a formula.
    input(&w, "=1+1");
    assert_eq!(w.get_draft(), "=1+1");
    assert_eq!(w.get_display_value(), "2");
}

#[test]
fn text_that_looks_like_a_formula_is_edited_as_text() {
    let mut sheet = Sheet::new("S");
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::text("=SUM(A1)"),
            ..Default::default()
        },
    );
    let mut book = Workbook::new("T", jadawel_core::SourceFormat::Xlsx);
    book.sheets.push(sheet);
    let w = editor(EditSession::from_workbook(book));
    assert_eq!(w.get_draft(), "'=SUM(A1)");
}

/// The optional directory adds external samples without redistributing them.
#[test]
fn save_corpus_round_trip_or_warning() {
    init_platform(false);
    let mut dirs = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs")];
    if let Some(dir) = std::env::var_os("MAKTAB_SAVE_SAMPLES") {
        dirs.push(dir.into());
    }
    for dir in dirs {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let src = entry.path();
            let name = src.file_name().unwrap().to_str().unwrap();
            if name.starts_with("out-") || !name.ends_with(".xlsx") {
                continue;
            }
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join(name);
            let bytes = std::fs::read(&src).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            let ui = JadawelEditor::new().unwrap();
            if jadawel_slint::open_editor_file(&ui, path.clone()).is_err() {
                println!("refused {name}");
                continue;
            }
            ui.set_ui_rtl(false);
            ui.invoke_quick_save(false);
            let warning = ui.get_save_warning();
            let output = std::fs::read(&path).unwrap();
            if warning.is_empty() {
                assert!(ui.get_message().is_empty(), "{name}: {}", ui.get_message());
                let book = parse_file(&src, &SecurityLimits::default()).unwrap();
                assert_eq!(jadawel_core::losses::losses_on_save(&book), [], "{name}");
                println!("retained {name}");
            } else {
                assert_eq!(output, bytes, "{name}");
                println!("warned {name}: {warning}");
                ui.invoke_quick_save(true);
                assert!(ui.get_message().is_empty(), "{name}: {}", ui.get_message());
                assert!(ui.get_save_warning().is_empty(), "{name}");
                ui.invoke_quick_save(false);
                assert!(ui.get_save_warning().is_empty(), "{name}");
            }
            // Reopen the writer's output as a new document and make a real edit.
            let second = JadawelEditor::new().unwrap();
            jadawel_slint::open_editor_file(&second, path.clone()).unwrap();
            act(&second, A::AddSheet, 0);
            assert!(second.get_dirty(), "{name}");
            second.invoke_quick_save(false);
            if !second.get_save_warning().is_empty() {
                second.invoke_quick_save(true);
            }
            assert!(
                second.get_save_warning().is_empty(),
                "{name}: {}",
                second.get_save_warning()
            );
            assert!(!second.get_dirty(), "{name}");
        }
    }
}

#[test]
fn hidden_sheet_navigation_and_exports() {
    use std::io::{Cursor, Read, Write};
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    zip.start_file("xl/workbook.xml", opts).unwrap();
    zip.write_all(br#"<workbook><sheets><sheet name="Deep" state="veryHidden"/><sheet name="Private" state="hidden"/><sheet name="Public"/></sheets><definedNames><definedName name="Bad" localSheetId="x">A1</definedName><definedName name="Outside" localSheetId="9">B2</definedName><definedName name="Good" localSheetId="2">C3</definedName></definedNames></workbook>"#).unwrap();
    for i in 1..=3 {
        zip.start_file(format!("xl/worksheets/sheet{i}.xml"), opts)
            .unwrap();
        zip.write_all(b"<worksheet><sheetData/></worksheet>")
            .unwrap();
    }
    let data = zip.finish().unwrap().into_inner();
    let mut session = EditSession::open(&data, Some("sheets.xlsx"), &Default::default()).unwrap();
    assert!(session.workbook().omitted_names);
    assert!(session.show_sheet(0).is_err());
    assert!(session.delete_sheet(2).is_err());
    assert!(
        jadawel_core::write::write_delimited(session.workbook(), 1, Default::default()).is_err()
    );
    let saved = jadawel_core::write_xlsx(session.workbook()).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(saved)).unwrap();
    let mut xml = String::new();
    archive
        .by_name("xl/workbook.xml")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    assert!(xml.contains("Good") && !xml.contains("Bad") && !xml.contains("Outside"));
    assert!(xml.contains(r#"activeTab="2""#));
    let w = editor(session);
    assert_eq!(w.get_sheet_name(), "Public");
    assert_eq!(w.get_sheets().row_count(), 1);
    assert_eq!(w.get_hidden_sheets().row_count(), 1);
    assert_eq!(w.get_hidden_sheets().row_data(0).unwrap(), "Private");
    assert!(w.get_very_hidden());
    assert!(!w.invoke_action(A::DeleteSheet, 0));
    act(&w, A::ShowSheet, 0);
    assert_eq!(w.get_sheet_name(), "Private");
    act(&w, A::Undo, 0);
    assert_eq!(w.get_sheet_name(), "Public");
    assert_eq!(w.get_active_sheet(), 0);
}

#[test]
fn linked_workbooks_command_lists_files_in_both_languages() {
    let w = editor(EditSession::new_blank(false));
    for (rtl, empty) in [
        (false, "No linked workbooks."),
        (true, "لا توجد مصنفات مرتبطة."),
    ] {
        w.set_ui_rtl(rtl);
        w.invoke_run_command(128);
        assert_eq!(w.get_omissions().as_str(), empty);
        assert!(!w.invoke_update_link("1".into()));
        w.invoke_dismiss();
    }
}

#[test]
fn pivot_command_offers_a_keyboard_example_in_both_languages() {
    let w = editor(EditSession::new_blank(false));
    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        w.invoke_run_command(155);
        assert_eq!(w.get_parameter(), "rows=1 values=2:sum");
        assert!(!w.invoke_pivot("1 2".into()));
        assert!(!w.get_message().is_empty());
        w.invoke_dismiss();
    }
}

#[test]
fn queries_require_confirmation_and_keep_cached_data_on_failure() {
    let w = editor(EditSession::new_blank(false));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("data.csv");
    std::fs::write(&file, b"name,value\nA,1").unwrap();
    w.invoke_run_command(170);
    assert!(w.invoke_run_query(true, file.to_str().unwrap().into()));
    w.invoke_dismiss();
    std::fs::remove_file(file).unwrap();
    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        w.invoke_run_command(172);
        assert!(w.get_omissions().contains("data.csv"));
        assert!(w.get_omissions().contains("A1:B2"));
        assert!(!w.invoke_run_query(false, w.get_parameter()));
        assert!(!w.get_message().is_empty());
        w.invoke_dismiss();
    }
}

#[test]
fn toolbar_preserves_quick_commands() {
    let w = editor(EditSession::new_blank(true));
    let expected = [
        (49, "New workbook"),
        (229, "New from Template"),
        (230, "Insert Picture"),
        (231, "Edit Picture Alt Text"),
        (0, "Save"),
        (101, "Save as"),
        (202, "Default save format: Excel (.xlsx)"),
        (205, "Save with password"),
        (210, "Protect Sheet"),
        (211, "Protect Workbook Structure"),
        (212, "Lock Cells"),
        (213, "Unlock Cells"),
        (214, "Hide Formulas When Protected"),
        (215, "Show Formulas When Protected"),
        (1, "Export workbook or active sheet"),
        (2, "Undo"),
        (3, "Redo"),
        (157, "Cell styles and workbook themes"),
        (4, "Bold"),
        (5, "Italic"),
        (6, "Align left"),
        (7, "Align center"),
        (8, "Align right"),
        (9, "Number format"),
        (260, "Insert cells"),
        (261, "Delete cells"),
        (262, "Clear all"),
        (263, "Clear formats"),
        (264, "Clear comments and notes"),
        (265, "Clear hyperlinks"),
        (10, "Insert row"),
        (11, "Delete row"),
        (12, "Insert column"),
        (13, "Delete column"),
        (14, "Merge cells"),
        (15, "Unmerge"),
        (16, "Clear contents"),
        (17, "Switch sheet direction (RTL ↔ LTR)"),
        (173, "Gridlines"),
        (174, "Row and column headings"),
        (175, "Zero values"),
        (177, "Split horizontally"),
        (178, "Split vertically"),
        (179, "Split into four panes"),
        (180, "Remove split"),
        (181, "Next pane"),
        (182, "Move split left"),
        (183, "Move split right"),
        (184, "Move split up"),
        (185, "Move split down"),
        (186, "Normal view"),
        (187, "Page Break Preview"),
        (188, "Page Layout"),
        (189, "Full Screen"),
        (190, "New Window"),
        (18, "Freeze or unfreeze panes"),
        (19, "Add sheet"),
        (20, "Rename sheet"),
        (90, "Duplicate sheet"),
        (91, "Move sheet up"),
        (92, "Move sheet down"),
        (93, "Hide sheet"),
        (94, "Sheet color"),
        (123, "Toggle sheet for group typing"),
        (124, "Ungroup sheets"),
        (125, "Copy sheet to another workbook"),
        (126, "Paste sheet"),
        (127, "Cut sheet to another workbook"),
        (270, "Group"),
        (271, "Ungroup"),
        (272, "Show Detail"),
        (273, "Hide Detail"),
        (274, "Clear Outline"),
        (275, "Auto Outline"),
        (276, "Subtotal"),
        (277, "Remove All Subtotals"),
        (278, "Consolidate"),
        (279, "Group Columns"),
        (280, "Ungroup Columns"),
        (281, "Show Column Detail"),
        (282, "Hide Column Detail"),
        (290, "Goal Seek"),
        (291, "Scenario Manager"),
        (292, "Data Table"),
        (293, "Forecast Sheet"),
        (155, "Create pivot table"),
        (156, "Show pivot details"),
        (320, "Record sheet actions"),
        (321, "Save recording"),
        (322, "Inspect and run recording"),
        (323, "Cancel recording"),
        (324, "PivotTable setup"),
        (325, "Slicers and timelines"),
        (326, "Query editor"),
        (327, "Custom views"),
        (170, "Get Data"),
        (171, "Queries & Connections"),
        (172, "Refresh All"),
        (128, "Linked workbooks"),
        (21, "Delete sheet"),
        (22, "Zoom in"),
        (23, "Zoom out"),
        (24, "Reset zoom to 100%"),
        (25, "Show or hide the sheets pane"),
        (26, "Show or hide the format pane"),
        (27, "Focus grid"),
        (28, "Edit cell"),
        (29, "Formula bar"),
        (30, "Switch dark / light appearance"),
        (48, "White page"),
        (31, "Switch to Arabic · العربية"),
        (32, "Move to the title bar"),
        (33, "Check for updates"),
        (34, "Sort and filter"),
        (310, "Remove Duplicates"),
        (311, "Text to Columns"),
        (312, "Flash Fill"),
        (121, "Reapply filter"),
        (122, "Copy matching rows"),
        (35, "Insert chart"),
        (300, "Insert Waterfall"),
        (301, "Insert Histogram"),
        (302, "Insert Pareto"),
        (303, "Insert Box and whisker"),
        (304, "Insert Treemap"),
        (305, "Insert Sunburst"),
        (306, "Insert Funnel"),
        (307, "Insert Region map"),
        (200, "Open a file"),
        (40, "Find in sheet"),
        (206, "Page setup…"),
        (110, "Print or save as PDF…"),
        (111, "Set print area"),
        (112, "Clear print area"),
        (47, "Cut selected cells"),
        (41, "Copy selected cells"),
        (43, "Paste"),
        (44, "Paste values only"),
        (250, "Paste Special"),
        (45, "Fill down"),
        (240, "Fill Series"),
        (46, "Fill left"),
        (42, "About Jadawel"),
        (50, "Underline"),
        (51, "Strikethrough"),
        (52, "Custom number format"),
        (216, "Format Cells"),
        (53, "Fill color"),
        (54, "Text color"),
        (55, "Align top"),
        (56, "Align middle"),
        (57, "Align bottom"),
        (58, "Increase indent"),
        (59, "Decrease indent"),
        (60, "All borders"),
        (61, "Outside borders"),
        (62, "Inside borders"),
        (63, "No borders"),
        (64, "Go to the format pane"),
        (65, "Wrap text"),
        (66, "Column width"),
        (67, "Best fit columns"),
        (68, "Hide columns"),
        (69, "Unhide columns"),
        (70, "Row height"),
        (71, "Best fit rows"),
        (72, "Hide rows"),
        (73, "Unhide rows"),
        (74, "Select column"),
        (75, "Select row"),
        (76, "Select all"),
        (77, "Find and replace"),
        (78, "Format as table"),
        (79, "Convert table to range"),
        (80, "Conditional formatting"),
        (158, "Check accessibility"),
        (220, "Trace Precedents"),
        (221, "Trace Dependents"),
        (222, "Remove Arrows"),
        (223, "Evaluate Formula"),
        (224, "Error Checking"),
        (225, "Circular References"),
        (226, "Watch Window"),
        (227, "Add Watch"),
        (235, "Cell hyperlink"),
        (236, "Cell comment or note"),
        (228, "Show Formulas"),
        (81, "Results that may be out of date"),
        (82, "Copy formatting"),
        (83, "Go to a cell or name"),
        (84, "Go to special: blank cells"),
        (85, "Go to special: constants"),
        (86, "Go to special: formulas"),
        (87, "Go to special: errors"),
        (88, "Go to special: visible cells only"),
        (89, "Go to special: last cell"),
        (151, "Go to special: comments and notes"),
        (152, "Go to special: conditional formats"),
        (153, "Go to special: data validation"),
        (154, "Go to special: current region"),
        (161, "Check spelling"),
        (165, "Name Manager"),
        (166, "Create Names from Selection"),
        (162, "Calculation options"),
        (163, "Calculate workbook"),
        (164, "Calculate sheet"),
        (159, "Insert checkboxes"),
        (160, "Remove checkboxes"),
        (130, "Next shape"),
        (131, "Insert rectangle"),
        (132, "Insert ellipse"),
        (133, "Insert arrow"),
        (134, "Insert line"),
        (135, "Insert text box"),
        (136, "Move shape to active cell"),
        (137, "Resize shape"),
        (138, "Edit shape text"),
        (139, "Shape fill"),
        (140, "Shape outline"),
        (141, "Shape text color"),
        (142, "Delete shape"),
        (143, "Custom sort"),
        (118, "Next picture"),
        (119, "Next chart"),
        (120, "Change chart"),
        (95, "AutoSum"),
        (96, "Insert function"),
        (113, "Data validation"),
        (114, "Circle values that do not fit"),
        (115, "Next value that does not fit"),
        (116, "Clear circles"),
        (117, "Open the list of the cell"),
    ];
    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        for width in [1024., 1440.] {
            w.window().set_size(LogicalSize::new(width, 700.));
            let commands = w.get_commands();
            let mut remaining = std::collections::BTreeMap::from(expected);
            assert_eq!(
                remaining.len(),
                expected.len(),
                "duplicate expected command id"
            );
            for command in commands.iter() {
                let name = remaining
                    .remove(&command.id)
                    .unwrap_or_else(|| panic!("unexpected or duplicate command id {}", command.id));
                assert_eq!(command.en.as_str(), name);
                assert!(!command.ar.is_empty());
                match command.id {
                    18 => assert_eq!(command.ar.as_str(), "تجميد الأجزاء أو إلغاء تجميدها"),
                    165 => assert_eq!(command.ar.as_str(), "إدارة الأسماء"),
                    166 => assert_eq!(command.ar.as_str(), "إنشاء أسماء من التحديد"),
                    290 => assert_eq!(command.ar.as_str(), "البحث عن الهدف"),
                    291 => assert_eq!(command.ar.as_str(), "إدارة السيناريوهات"),
                    292 => assert_eq!(command.ar.as_str(), "جدول البيانات"),
                    293 => assert_eq!(command.ar.as_str(), "ورقة التنبؤ"),
                    202 => assert_eq!(command.ar.as_str(), "صيغة الحفظ الافتراضية: Excel (.xlsx)"),
                    320 => assert_eq!(command.ar.as_str(), "بدء تسجيل إجراءات الورقة"),
                    321 => assert_eq!(command.ar.as_str(), "حفظ التسجيل"),
                    322 => assert_eq!(command.ar.as_str(), "مراجعة تسجيل وتشغيله"),
                    323 => assert_eq!(command.ar.as_str(), "إلغاء التسجيل"),
                    _ => {}
                }
            }
            assert!(remaining.is_empty(), "missing commands: {remaining:?}");
        }
    }
}

/// Two commands with one id would run the same thing. The files opened last
/// take the ids from `first-command` on.
#[test]
fn every_command_has_an_id_of_its_own() {
    let w = editor(EditSession::new_blank(false));
    let files = w.global::<jadawel_slint::RecentFiles>().get_first_command();
    assert!(files > 327);
    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        // The caption handles CSV and the Kit adds Settings and Help.
        let mut names = std::collections::BTreeMap::from([
            (201, SharedString::from("CSV decimal comma")),
            (9200, SharedString::from("Settings")),
            (9201, SharedString::from("Help")),
        ]);
        for command in w.get_commands().iter() {
            assert!((0..files).contains(&command.id), "{}", command.en);
            if let Some(other) = names.insert(command.id, command.en.clone()) {
                panic!("{} is both {other} and {}", command.id, command.en);
            }
        }
        // These commands also have direct callers that depend on the numeric ID.
        for (id, label) in [
            (143, "Custom sort"),
            (165, "Name Manager"),
            (166, "Create Names from Selection"),
            (216, "Format Cells"),
            (202, "Default save format: Excel (.xlsx)"),
            (220, "Trace Precedents"),
            (228, "Show Formulas"),
            (229, "New from Template"),
            (230, "Insert Picture"),
            (231, "Edit Picture Alt Text"),
            (235, "Cell hyperlink"),
            (236, "Cell comment or note"),
            (240, "Fill Series"),
            (250, "Paste Special"),
            (260, "Insert cells"),
            (261, "Delete cells"),
            (262, "Clear all"),
            (263, "Clear formats"),
            (264, "Clear comments and notes"),
            (265, "Clear hyperlinks"),
            (270, "Group"),
            (276, "Subtotal"),
            (278, "Consolidate"),
            (282, "Hide Column Detail"),
            (290, "Goal Seek"),
            (291, "Scenario Manager"),
            (292, "Data Table"),
            (293, "Forecast Sheet"),
            (310, "Remove Duplicates"),
            (311, "Text to Columns"),
            (312, "Flash Fill"),
            (320, "Record sheet actions"),
            (321, "Save recording"),
            (322, "Inspect and run recording"),
            (323, "Cancel recording"),
            (324, "PivotTable setup"),
            (325, "Slicers and timelines"),
            (326, "Query editor"),
            (327, "Custom views"),
        ] {
            assert_eq!(names[&id].as_str(), label);
        }
    }
}

#[test]
fn csv_save_preserves_csv_in_place() {
    init_platform(false);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("data.csv");
    std::fs::write(&path, b"a,b\r\n1,2\r\n").unwrap();
    let ui = JadawelEditor::new().unwrap();
    jadawel_slint::open_editor_file(&ui, path.clone()).unwrap();
    assert!(ui.get_can_replace());
    assert!(ui.get_save_path().ends_with(".csv"));
    input(&ui, "updated");
    ui.invoke_quick_save(false);
    assert_eq!(ui.get_dialog(), "");
    assert!(!ui.get_dirty(), "{}", ui.get_message());
    let saved = parse_file(&path, &SecurityLimits::default()).unwrap();
    assert_eq!(saved.source_format, jadawel_core::SourceFormat::Csv);
    assert_eq!(
        saved.sheets[0]
            .get_cell(0, 0)
            .unwrap()
            .value
            .to_plain_string(),
        "updated"
    );
}

/// Real workbooks have formulas. Changing a number behind one is an everyday
/// save: no question, and the parts the editor does not know stay.
#[test]
fn a_formula_workbook_with_unknown_parts_saves_without_a_question() {
    use std::io::{Cursor, Write};
    init_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("مبيعات.xlsx");
    let mut session = EditSession::new_blank(true);
    session.set_cell_input(0, 0, 0, "2").unwrap();
    session.set_cell_input(0, 0, 1, "=A1*10").unwrap();
    let bytes = jadawel_core::write_xlsx(session.workbook()).unwrap();
    let mut zip = zip::ZipWriter::new_append(Cursor::new(bytes)).unwrap();
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("customXml/item9.xml", options).unwrap();
    zip.write_all(b"<kept/>").unwrap();
    std::fs::write(&path, zip.finish().unwrap().into_inner()).unwrap();

    let ui = JadawelEditor::new().unwrap();
    jadawel_slint::open_editor_file(&ui, path.clone()).unwrap();
    ui.show().unwrap();
    ui.invoke_focus_grid();
    for (typed, result) in [("5", 50.), ("6", 60.)] {
        input(&ui, typed);
        ctrl(&ui, "s");
        assert!(
            ui.get_save_warning().is_empty(),
            "{}",
            ui.get_save_warning()
        );
        assert!(!ui.get_dirty(), "{}", ui.get_message());
        let book = parse_file(&path, &SecurityLimits::default()).unwrap();
        let cell = book.sheets[0].get_cell(0, 1).unwrap();
        assert_eq!(cell.value, jadawel_core::model::CellValue::Number(result));
        let file = std::fs::File::open(&path).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        assert!(zip.by_name("customXml/item9.xml").is_ok());
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn an_interrupted_save_is_offered_once() {
    init_platform(false);
    let bytes = |text: &str| {
        let mut session = EditSession::new_blank(false);
        session.set_cell_input(0, 0, 0, text).unwrap();
        jadawel_core::write_xlsx(session.workbook()).unwrap()
    };
    for (rtl, tabs, opens, stays) in [
        (false, 0, true, true),
        (true, 1, false, false),
        (true, 2, false, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.xlsx");
        maktab_kit::store::simulate_interrupted(&path, &bytes("now"), &bytes("other")).unwrap();
        let ui = JadawelEditor::new().unwrap();
        ui.set_ui_rtl(rtl);
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let log = opened.clone();
        ui.on_open_file(move |path| {
            log.borrow_mut().push(path.into());
            true
        });
        jadawel_slint::open_editor_file(&ui, path.clone()).unwrap();
        ui.show().unwrap();
        // The app puts the keyboard on the grid last. The question keeps it.
        ui.invoke_focus_grid();
        let label = if rtl {
            "نسخة مستردة"
        } else {
            "recovered"
        };
        let other = dir.path().join(format!("book ({label}).xlsx"));
        assert!(ui.get_save_warning().contains(label));
        assert_eq!(std::fs::read(&other).unwrap(), bytes("other"));
        for _ in 0..tabs {
            press(&ui, Key::Tab);
        }
        press(&ui, Key::Return);
        assert!(ui.get_save_warning().is_empty());
        assert!(ui.get_message().is_empty(), "{}", ui.get_message());
        assert_eq!(opened.borrow().len(), usize::from(opens));
        assert_eq!(other.exists(), stays);
        let again = JadawelEditor::new().unwrap();
        jadawel_slint::open_editor_file(&again, path.clone()).unwrap();
        assert!(again.get_save_warning().is_empty());
        // It does not stand in the way of a save.
        input(&again, "next");
        // Closing takes the place of an open question.
        again.show().unwrap();
        again.set_save_warning("a question".into());
        again.window().dispatch_event(WindowEvent::CloseRequested);
        assert!(again.get_save_warning().is_empty() && again.get_dialog() == "discard");
        press(&again, Key::Escape);
        again.invoke_quick_save(false);
        assert!(!again.get_dirty(), "{}", again.get_save_warning());
    }
}

#[test]
fn selection_statistics_follow_edits_and_ignore_text_and_empty_cells() {
    let w = editor(EditSession::new_blank(false));
    input(&w, "1000");
    assert!(w.invoke_navigate(0, 1, false));
    input(&w, "label");
    assert_eq!(w.get_selection_sum(), "");
    assert!(w.invoke_navigate(1, 0, false));
    input(&w, "=A1+1");
    assert!(w.invoke_navigate(-1, -1, true));
    assert_eq!(w.get_selection_sum(), "2,001");
    assert_eq!(w.get_selection_average(), "1,000.50");
}

#[test]
fn selection_statistics_round_halves_like_excel() {
    let w = editor(EditSession::new_blank(false));
    input(&w, "1.005");
    assert!(w.invoke_navigate(1, 0, false));
    input(&w, "0");
    assert!(w.invoke_navigate(-1, 0, true));
    assert_eq!(w.get_selection_sum(), "1.01");
    assert_eq!(w.get_selection_average(), "0.50");
}

#[test]
fn toolbar_shortcuts_act_on_the_selection_at_compact_width() {
    if !jadawel_slint::ui_has_debug_info() {
        return;
    }
    let w = editor(EditSession::new_blank(false));
    w.window().set_size(LogicalSize::new(1024., 700.));
    input(&w, "45500");
    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        w.set_inspector_open(false);
        click_label(&w, if rtl { "صيغة" } else { "Formula" });
        assert!(w.get_editing_active());
        w.invoke_focus_grid();
        click_label(
            &w,
            if rtl {
                "تاريخ هجري"
            } else {
                "Hijri date"
            },
        );
        assert_eq!(w.get_format_index(), 5);
        click_label(
            &w,
            if rtl {
                "ريال سعودي"
            } else {
                "Saudi riyal"
            },
        );
        assert_eq!(w.get_format_index(), 2);
        click_label(
            &w,
            if rtl {
                "تنسيق الرقم"
            } else {
                "Number format"
            },
        );
        assert!(w.get_inspector_open());
    }
}

#[test]
fn alexandria_selection_survives_export_and_undo() {
    let w = editor(EditSession::new_blank(true));
    input(&w, "المبيعات");
    let previous = w.get_font_name();
    assert_eq!(w.get_families().row_data(0).unwrap(), "Alexandria");
    act(&w, A::FontFamily, 0);
    assert_eq!(w.get_font_name(), "Alexandria");
    let file = std::env::temp_dir().join(format!("jadawel-font-{}.xlsx", std::process::id()));
    w.set_parameter(file.to_string_lossy().as_ref().into());
    act(&w, A::Export, 0);
    let book = parse_file(&file, &SecurityLimits::default()).unwrap();
    std::fs::remove_file(file).unwrap();
    let cell = book.sheets[0].get_cell(0, 0).unwrap();
    assert_eq!(book.style(cell.style_id).font.family.as_ref(), "Alexandria");
    act(&w, A::Undo, 0);
    assert_eq!(w.get_font_name(), previous);
}

#[test]
fn filter_keyboard_and_sort_actions_keep_full_rows_in_both_directions() {
    let mut session = EditSession::new_blank(true);
    for (r, value) in ["Region", "West", "East", "West"].iter().enumerate() {
        session.set_cell_input(0, r as u32, 0, value).unwrap();
    }
    let w = editor(session);
    for rtl in [true, false] {
        w.set_ui_rtl(rtl);
        w.invoke_focus_grid();
        filter_shortcut(&w);
        assert_eq!(w.get_dialog(), "filter");
        assert_eq!(w.global::<FilterForm>().get_rows().row_count(), 2);
        press(&w, " ");
        press(&w, Key::Return);
        assert!(w.get_filter_active());
        assert_eq!(w.get_dialog(), "");
        act(&w, A::ClearFilter, 0);
        assert!(!w.get_filter_active());
        act(&w, A::PrepareFilter, 0);
        act(&w, A::SortRows, 1);
        assert!(w.invoke_navigate(1, 0, false));
        assert_eq!(w.get_draft(), "East");
        assert!(w.invoke_navigate(-1, 0, false));
    }
}

/// The page is dark in the dark appearance until the user makes it white, with
/// the button or the keys. Exports are the same either way.
#[test]
fn the_page_can_be_white_in_the_dark_appearance() {
    let w = editor(EditSession::new_blank(false));
    w.set_ui_rtl(false);
    // How many pixels of the grid are white, and how many dark.
    let page = || {
        w.invoke_redraw(0., 0.);
        let image = w.get_grid_image().to_rgba8_premultiplied().unwrap();
        let count = |rgb| {
            image
                .as_slice()
                .iter()
                .filter(|p| (p.r, p.g, p.b) == rgb)
                .count()
        };
        (count((255, 255, 255)), count((57, 58, 60)))
    };
    let export = |name: &str| {
        let file =
            std::env::temp_dir().join(format!("jadawel-page-{name}-{}.xlsx", std::process::id()));
        w.set_parameter(file.to_string_lossy().as_ref().into());
        act(&w, A::Export, 0);
        let bytes = std::fs::read(&file).unwrap();
        std::fs::remove_file(file).unwrap();
        bytes
    };
    let keys = || {
        let text: SharedString = Key::Shift.into();
        w.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ctrl(&w, "9");
        w.window().dispatch_event(WindowEvent::KeyReleased { text });
    };
    let (white, night) = page();
    assert!(white > 100_000 && night < 1000, "{white} {night}");
    // In the light appearance there is nothing to switch.
    keys();
    assert!(!w.get_white_page());

    w.set_dark_theme(true);
    let (white, night) = page();
    assert!(night > 100_000 && white < 1000, "{white} {night}");
    let dark = export("dark");
    keys();
    assert!(w.get_white_page());
    let (white, night) = page();
    assert!(white > 100_000 && night < 1000, "{white} {night}");
    assert!(export("white") == dark);
    if jadawel_slint::ui_has_debug_info() {
        click_label(&w, "Dark page");
        assert!(w.get_page_dark());
        click_label(&w, "White page");
        assert!(!w.get_page_dark());
        w.set_dark_theme(false);
        assert!(!has_label(&w, "White page") && !has_label(&w, "Dark page"));
    }
}

fn filter_shortcut(w: &JadawelEditor) {
    w.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    ctrl(w, "l");
    w.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
}

#[test]
fn preserved_filter_only_offers_clear_and_cancel() {
    let data = include_bytes!("../../jadawel-core/tests/filters/icon.xlsx");
    let w = editor(EditSession::open(data, Some("icon.xlsx"), &SecurityLimits::default()).unwrap());
    assert!(w.get_filter_active() && w.get_filter_preserved());
    filter_shortcut(&w);
    assert_eq!(w.get_dialog(), "filter");
    assert_eq!(w.global::<FilterForm>().get_rows().row_count(), 0);
    press(&w, Key::Escape);
    assert!(w.get_filter_active());
    filter_shortcut(&w);
    press(&w, Key::Return);
    assert_eq!(w.get_dialog(), "");
    assert!(!w.get_filter_active());
    act(&w, A::Undo, 0);
    assert!(w.get_filter_preserved());
}

#[test]
fn filtered_selection_totals_only_visible_rows() {
    let mut s = EditSession::new_blank(false);
    for (row, flag, number) in [
        (0, "Flag", "Qty"),
        (1, "keep", "10"),
        (2, "drop", "200"),
        (3, "keep", "30"),
    ] {
        s.set_cell_input(0, row, 0, flag).unwrap();
        s.set_cell_input(0, row, 1, number).unwrap();
    }
    s.filter_values(
        0,
        jadawel_core::model::MergedRange::clamped(0, 0, 3, 1),
        0,
        ["keep".into()].into_iter().collect(),
    )
    .unwrap();
    let w = editor(s);
    assert!(w.invoke_navigate(1, 1, false));
    assert!(w.invoke_navigate(2, 0, true));
    assert_eq!(w.get_selection_sum(), "40");
    assert_eq!(w.get_selection_average(), "20");
}

#[test]
fn insert_chart_from_keyboard_in_both_languages() {
    let mut session = EditSession::new_blank(true);
    for (row, label, n) in [(0, "Month", "Sales"), (1, "Jan", "15"), (2, "Feb", "18")] {
        session.set_cell_input(0, row, 0, label).unwrap();
        session.set_cell_input(0, row, 1, n).unwrap();
    }
    init_platform(true);
    let w = JadawelEditor::new().unwrap();
    bind_editor(&w, session, None).unwrap();
    w.window().set_size(LogicalSize::new(1360., 840.));
    w.show().unwrap();
    w.invoke_focus_grid();
    for rtl in [true, false] {
        w.set_ui_rtl(rtl);
        assert!(w.invoke_navigate(2, 1, true));
        w.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Alt.into(),
        });
        press(&w, Key::F1);
        w.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Alt.into(),
        });
        assert_eq!(w.get_dialog(), "chart");
        w.set_dark_theme(rtl);
        w.invoke_redraw(0., 0.);
        let dialog = w.window().take_snapshot().unwrap();
        press(&w, Key::Tab);
        let focused = w.window().take_snapshot().unwrap();
        assert!(dialog.as_bytes() != focused.as_bytes());
        if let Some(dir) = std::env::var_os("JADAWEL_CHART_SAMPLES") {
            let mut pixmap = tiny_skia::Pixmap::new(focused.width(), focused.height()).unwrap();
            pixmap.data_mut().copy_from_slice(focused.as_bytes());
            pixmap
                .save_png(std::path::Path::new(&dir).join(format!("keyboard-{rtl}.png")))
                .unwrap();
        }
        press(&w, Key::Return);
        assert_eq!(w.get_dialog(), "", "{}", w.get_message());
        assert!(w.get_chart_summary().contains("Sales"));
        let path =
            std::env::temp_dir().join(format!("jadawel-chart-{}-{rtl}.xlsx", std::process::id()));
        w.set_parameter(path.to_string_lossy().as_ref().into());
        act(&w, A::Export, 0);
        assert_eq!(
            parse_file(&path, &SecurityLimits::default())
                .unwrap()
                .sheets[0]
                .charts
                .len(),
            1
        );
        std::fs::remove_file(path).unwrap();
        act(&w, A::Undo, 0);
        assert!(w.invoke_navigate(-100, -100, false));
    }
}

/// The platform starts once for each thread, so each case is a test of its own.
fn grows_at_once(is_frozen: bool) {
    let w = editor(EditSession::new_blank(false));
    if is_frozen {
        press(&w, Key::RightArrow);
        act(&w, A::Freeze, 0);
        assert!(w.get_frozen());
        press(&w, Key::LeftArrow);
    }
    press(&w, Key::RightArrow);
    let before = w.get_cell_x();
    press(&w, Key::LeftArrow);
    for c in "31 December 2026".chars() {
        press(&w, SharedString::from(c));
    }
    press(&w, Key::Tab);
    assert_eq!(w.get_address(), "B1");
    assert!(w.get_cell_x() > before);
    // Taking it back makes the column narrow again.
    act(&w, A::Undo, 0);
    assert!(w.invoke_navigate(-100, -100, false));
    press(&w, Key::RightArrow);
    assert_eq!(w.get_cell_x(), before);
}

#[test]
fn a_column_that_grew_is_drawn_wider_at_once() {
    grows_at_once(false);
}

#[test]
fn a_frozen_column_that_grew_is_drawn_wider_at_once() {
    grows_at_once(true);
}

#[test]
fn style_dialog_works_in_both_directions() {
    let w = editor(EditSession::new_blank(false));
    let format = w.global::<jadawel_slint::CellFormat>();
    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        w.invoke_run_command(157);
        assert_eq!(w.get_dialog(), "styles");
        assert_eq!(format.get_gallery().row_data(4).unwrap(), "Input");
        assert_eq!(format.get_gallery_ar().row_data(4).unwrap(), "إدخال");
        press(&w, Key::Tab);
        press(&w, Key::Escape);
        assert!(w.get_dialog().is_empty());
    }
    assert!(format.invoke_apply("named".into(), "Output".into()));
    assert!(w.get_bold());
    act(&w, A::Undo, 0);
    assert!(!w.get_bold());
}

#[test]
fn protected_save_as_and_overwrite_keep_the_password() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("salary.xlsx");
    let w = editor(EditSession::new_blank(true));
    let password = "رواتب-2026";
    w.invoke_protect(password.into());
    w.set_parameter(path.to_str().unwrap().into());
    act(&w, A::Save, 0);
    let first = std::fs::read(&path).unwrap();
    assert!(msoffice_crypto::is_cfb_office(&first));
    input(&w, "1234");
    w.invoke_quick_save(false);
    let saved = std::fs::read(&path).unwrap();
    assert_ne!(first, saved);
    let plain = msoffice_crypto::decrypt_ooxml(&saved, password).unwrap();
    assert!(EditSession::open(&plain, Some("book.xlsx"), &Default::default()).is_ok());
    w.set_parameter(folder.path().join("salary.csv").to_str().unwrap().into());
    assert!(!w.invoke_action(A::Export, 0));
    assert!(!folder.path().join("salary.csv").exists());
}

#[test]
fn ignoring_one_word_or_all_lasts_only_for_this_review() {
    let mut session = EditSession::new_blank(false);
    session
        .set_cell_input(0, 0, 0, "recieve recieve recieve المدرصة")
        .unwrap();
    let w = editor(session);
    press(&w, Key::F7);
    let first = w.get_spell_prompt();
    for _ in 0..3 {
        press(&w, Key::Tab);
    }
    press(&w, Key::Return);
    assert_ne!(first, w.get_spell_prompt());
    assert!(w.get_spell_prompt().contains("recieve"));
    for _ in 0..4 {
        press(&w, Key::Tab);
    }
    press(&w, Key::Return);
    assert!(w.get_spell_prompt().contains("المدرصة"));
    press(&w, Key::Escape);
    press(&w, Key::F7);
    assert_eq!(first, w.get_spell_prompt());
}

#[test]
fn spelling_by_keyboard_announces_mixed_text_and_changes_all_in_one_step() {
    use i_slint_backend_testing::{AccessibleLiveness, ElementHandle};
    let mut s = EditSession::new_blank(true);
    let original = "recieve الكتاب المدرصة recieve";
    s.set_cell_input(0, 0, 0, original).unwrap();
    let w = editor(s);
    w.set_ui_rtl(false);
    press(&w, Key::F7);
    assert_eq!(w.get_dialog(), "spelling");
    assert!(w.get_spell_prompt().contains("recieve"));
    let label = format!("Replace with · {}", w.get_spell_prompt());
    assert!(ElementHandle::find_by_accessible_label(&w, &label)
        .next()
        .is_some());
    w.set_spell_replacement("receive".into());
    press(&w, Key::Tab);
    press(&w, Key::Tab);
    press(&w, Key::Return);
    assert!(w.get_spell_prompt().contains("المدرصة"));
    press(&w, Key::Escape);
    assert_eq!(w.get_dialog(), "");
    assert_eq!(w.get_draft(), "receive الكتاب المدرصة receive");
    act(&w, A::Undo, 0);
    assert_eq!(w.get_draft(), original);
    act(&w, A::Redo, 0);
    w.set_ui_rtl(true);
    w.invoke_run_command(161);
    assert!(ElementHandle::find_by_accessible_label(&w, "تجاهل الكل")
        .next()
        .is_some());
    w.set_spell_replacement("المدرسة".into());
    press(&w, Key::Return);
    assert_eq!(w.get_dialog(), "");
    assert_eq!(w.get_draft(), "receive الكتاب المدرسة receive");
    assert_eq!(w.get_notice(), "اكتمل التدقيق الإملائي.");
    if jadawel_slint::ui_has_debug_info() {
        let notice = w.get_notice();
        let announcements = ElementHandle::find_by_accessible_label(&w, notice.as_str())
            .filter(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite))
            .count();
        assert_eq!(announcements, 1);
    }
}

#[test]
fn checker_navigates_in_both_languages_and_repairs_the_selected_sheet() {
    use jadawel_slint::Accessibility;
    let mut session = EditSession::new_blank(false);
    session.add_sheet("المبيعات", false).unwrap();
    let w = editor(session);
    w.set_ui_rtl(false);
    w.invoke_run_command(158);
    let pane = w.global::<Accessibility>();
    assert!(pane.get_open());
    assert_eq!(pane.get_count(), 2);
    assert!(pane.get_summary().contains("Sheet1"));
    press(&w, Key::DownArrow);
    assert!(pane.get_summary().contains("المبيعات"));
    assert_eq!(w.get_sheet_name(), "المبيعات");
    w.set_ui_rtl(true);
    w.invoke_run_command(158);
    assert!(pane.get_summary().contains("اسم الورقة"));
    assert!(pane.invoke_visit(1, false, "".into()));
    assert!(pane.invoke_visit(0, true, "".into()));
    assert_eq!(pane.get_count(), 1);
    assert!(w.get_can_undo());
}

#[test]
fn protection_commands_work_from_the_keyboard_and_announce_changes() {
    use i_slint_backend_testing::ElementHandle;
    let w = editor(EditSession::new_blank(false));
    w.set_ui_rtl(false);
    w.invoke_run_command(213);
    assert_eq!(w.get_info(), "Cells unlocked");
    w.invoke_run_command(210);
    assert_eq!(w.get_dialog(), "sheet-lock");
    for label in ["Select locked cells", "Format rows", "Edit scenarios"] {
        assert!(ElementHandle::find_by_accessible_label(&w, label)
            .next()
            .is_some());
    }
    press(&w, Key::Tab);
    press(&w, " ");
    assert_eq!(w.get_rights().row_data(0), Some(false));
    press(&w, Key::Backtab);
    press(&w, Key::Return);
    assert!(w.get_sheet_protected());
    assert_eq!(w.get_info(), "Sheet protected");
    input(&w, "42");
    w.invoke_run_command(212);
    assert!(w.get_message().contains("protected"));
    w.invoke_run_command(210);
    press(&w, Key::Return);
    assert!(!w.get_sheet_protected());
    w.set_ui_rtl(true);
    w.invoke_run_command(210);
    assert!(ElementHandle::find_by_accessible_label(&w, "تنسيق الصفوف")
        .next()
        .is_some());
    press(&w, Key::Escape);
    assert!(!w.get_sheet_protected());
    w.invoke_run_command(211);
    let digit = std::process::id() % 10;
    let entry = digit.to_string();
    let other = ((digit + 1) % 10).to_string();
    press(&w, entry.as_str());
    press(&w, Key::Return);
    assert!(w.get_book_protected());
    w.invoke_run_command(211);
    press(&w, other.as_str());
    press(&w, Key::Return);
    assert!(w.get_book_protected());
    assert!(w.get_message().contains("كلمة مرور"));
    press(&w, entry.as_str());
    press(&w, Key::Return);
    assert!(!w.get_book_protected());
    assert_eq!(w.get_info(), "أُلغيت حماية بنية المصنف");
}

#[test]
fn manual_and_circular_announcements_follow_keyboard_calculation() {
    fn assert_announced_once(w: &JadawelEditor) {
        use i_slint_backend_testing::{AccessibleLiveness, ElementHandle};
        if jadawel_slint::ui_has_debug_info() {
            let note = w.get_calculation_note();
            let announcements = ElementHandle::find_by_accessible_label(w, note.as_str())
                .filter(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite))
                .count();
            assert_eq!(announcements, 1);
        }
    }

    let w = editor(EditSession::new_blank(false));
    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        w.invoke_run_command(162);
        assert_eq!(w.get_dialog(), "calculation");
        w.set_calculation_mode(2);
        w.set_iteration(false);
        w.set_iteration_count("0".into());
        assert!(!w.invoke_calculate("settings".into()));
        w.set_iteration_count("100".into());
        assert!(w.invoke_calculate("settings".into()));
        w.invoke_dismiss();
        input(&w, "=A1+1");
        assert!(w
            .get_calculation_note()
            .contains(if rtl { "احسب" } else { "Calculate" }));
        assert_announced_once(&w);
        w.invoke_focus_grid();
        press(&w, Key::F9);
        assert!(w.get_calculation_note().contains("A1 -> A1"));
        assert!(w.get_calculation_note().contains(if rtl {
            "مرجع دائري"
        } else {
            "Circular reference"
        }));
        assert_announced_once(&w);
        input(&w, "1");
        let shift: SharedString = Key::Shift.into();
        w.window().dispatch_event(WindowEvent::KeyPressed {
            text: shift.clone(),
        });
        press(&w, Key::F9);
        w.window()
            .dispatch_event(WindowEvent::KeyReleased { text: shift });
        assert!(w.get_calculation_note().is_empty());
    }
}

#[test]
fn outline_commands_expose_bilingual_fold_controls_and_dialogs() {
    let w = editor(EditSession::new_blank(true));
    w.invoke_run_command(270);
    w.invoke_redraw(0., 0.);
    let fold = w
        .get_outline_buttons()
        .iter()
        .find(|b| b.action == "collapse-rows")
        .unwrap();
    assert!(!fold.ar.is_empty() && !fold.en.is_empty());
    assert!(w
        .global::<jadawel_slint::CellSize>()
        .invoke_apply(fold.action, fold.target));
    assert!(w
        .get_outline_buttons()
        .iter()
        .any(|b| b.action == "expand-rows"));
    w.invoke_run_command(274);
    assert_eq!(w.get_outline_buttons().row_count(), 0);
    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        for (id, kind) in [(276, "subtotal"), (278, "consolidate")] {
            w.invoke_run_command(id);
            assert_eq!(w.get_dialog(), kind);
            assert!(!w.get_parameter().is_empty());
            w.invoke_dismiss();
        }
    }
}

#[test]
fn fill_series_dialog_and_drag_use_the_same_undoable_action() {
    let w = editor(EditSession::new_blank(false));
    input(&w, "2");
    assert!(w.invoke_navigate(3, 0, true));
    w.invoke_run_command(240);
    assert_eq!(w.get_dialog(), "series");
    w.set_series_kind(1);
    w.set_series_step("٣".into());
    w.set_series_limit("١١".into());
    w.invoke_apply_series();
    assert_eq!(w.get_dialog(), "");
    assert_eq!(w.get_display_value(), "11");
    act(&w, A::Undo, 0);
    assert_eq!(w.get_display_value(), "");
    act(&w, A::Redo, 0);
    assert_eq!(w.get_display_value(), "11");
    w.set_ui_rtl(true);
    w.invoke_open_series();
    press(&w, Key::Escape);
    assert_eq!(w.get_dialog(), "");
}

#[test]
fn drag_fill_months_from_a_single_seed() {
    let w = editor(EditSession::new_blank(false));
    input(&w, "يناير");
    assert!(w.invoke_drag_series(
        w.get_series_x() - 8.,
        w.get_series_y() + (w.get_series_y() - w.get_cell_y()) * 1.5
    ));
    assert_eq!(w.get_display_value(), "مارس");
}

#[test]
fn sheet_view_commands_are_local_and_mirror_the_vertical_divider() {
    let w = editor(EditSession::new_blank(true));
    for id in [173, 174, 175, 228] {
        w.invoke_run_command(id);
    }
    assert_eq!(
        w.get_view_flags().iter().collect::<Vec<_>>(),
        vec![false, false, false, true]
    );
    assert!(!w.get_view_note().is_empty());
    w.invoke_run_command(179);
    assert_eq!(w.get_other_panes().row_count(), 3);
    let x = w.get_bar_x();
    w.invoke_run_command(182);
    assert!(w.get_bar_x() < x);
    w.invoke_run_command(181);
    assert!(w.get_pane_left() < w.get_bar_x());
    w.invoke_run_command(180);
    assert_eq!(w.get_other_panes().row_count(), 0);
    w.invoke_run_command(19);
    assert_eq!(
        w.get_view_flags().iter().collect::<Vec<_>>(),
        vec![true, true, true, false]
    );
}

#[test]
fn custom_sort_keyboard_and_levels() {
    let mut s = EditSession::new_blank(false);
    for (r, v) in ["Heading", "z", "a"].iter().enumerate() {
        s.set_cell_input(0, r as u32, 0, v).unwrap();
    }
    let w = editor(s);
    w.on_next_saved_list(|_| "z،a".into());
    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        w.invoke_run_command(143);
        assert_eq!(w.get_dialog(), "custom-sort");
        w.set_sort_kind(8);
        w.invoke_choose_saved_list();
        assert_eq!(w.get_sort_detail(), "z،a");
        w.set_sort_desc(true);
        act(&w, A::CustomSort, 2);
        assert_eq!(w.get_sort_count(), 2);
        assert_eq!(w.get_sort_detail(), "z،a");
        assert!(w.get_sort_desc());
        act(&w, A::CustomSort, 4);
        assert_eq!(w.get_sort_index(), 0);
        act(&w, A::CustomSort, 3);
        assert_eq!(w.get_sort_count(), 1);
        press(&w, Key::Escape);
        assert_eq!(w.get_dialog(), "");
    }
}

#[test]
fn keyboard_cell_details_are_accessible_and_return_to_grid() {
    let w = editor(EditSession::new_blank(true));
    w.set_ui_rtl(true);
    ctrl(&w, "k");
    assert_eq!(w.get_dialog(), "cell-link");
    assert!(
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w, "عنوان الرابط")
            .next()
            .is_some()
    );
    w.set_detail_text("https://example.org".into());
    press(&w, Key::Tab);
    w.set_detail_label("رابط".into());
    press(&w, Key::Return);
    assert_eq!(w.get_dialog(), "");
    w.invoke_run_command(235);
    assert_eq!(w.get_detail_text(), "https://example.org");
    press(&w, Key::Escape);
    let text: SharedString = Key::Shift.into();
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    press(&w, Key::F2);
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
    assert_eq!(w.get_dialog(), "cell-note");
    assert!(
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w, "نص التعليق")
            .next()
            .is_some()
    );
    w.set_detail_text("ملاحظة".into());
    press(&w, Key::Tab);
    press(&w, Key::Return);
    assert_eq!(w.get_discussion(), "ملاحظة");
    w.invoke_run_command(236);
    assert_eq!(w.get_detail_text(), "ملاحظة");
    press(&w, Key::Escape);
    ctrl(&w, "z");
    assert_eq!(w.get_discussion(), "");
    ctrl(&w, "y");
    assert_eq!(w.get_discussion(), "ملاحظة");
    w.invoke_run_command(264);
    assert_eq!(w.get_discussion(), "");
    w.invoke_run_command(236);
    assert!(!w.get_detail_exists());
    press(&w, Key::Escape);
    ctrl(&w, "z");
    assert_eq!(w.get_discussion(), "ملاحظة");
    w.invoke_run_command(265);
    w.invoke_run_command(235);
    assert!(!w.get_detail_exists());
    press(&w, Key::Escape);
    assert_eq!(w.get_discussion(), "ملاحظة");
    ctrl(&w, "z");
    w.invoke_run_command(235);
    assert_eq!(w.get_detail_text(), "https://example.org");
    press(&w, Key::Escape);
}

#[test]
fn opening_links_confirms_only_external_addresses() {
    let w = editor(EditSession::new_blank(false));
    w.set_ui_rtl(false);
    let open = |address: &str| {
        w.invoke_run_command(235);
        w.set_detail_text(address.into());
        for _ in 0..3 {
            press(&w, Key::Tab);
        }
        press(&w, Key::Return);
    };
    open("javascript:alert(1)");
    assert_eq!(w.get_dialog(), "cell-link");
    press(&w, Key::Escape);
    open("mailto:hello@example.org");
    assert_eq!(w.get_dialog(), "online");
    assert_eq!(w.get_online_address(), "mailto:hello@example.org");
    press(&w, Key::Escape);
    open("Sheet1!B3");
    assert_eq!(w.get_dialog(), "");
    assert_eq!(w.get_address(), "B3");
}

#[test]
fn pivot_keyboard_uses_logical_field_order_and_announces_the_zones() {
    for rtl in [false, true] {
        let mut e = EditSession::new_blank(rtl);
        for (c, name) in ["Region", "Sales", "Product"].into_iter().enumerate() {
            e.set_cell_input(0, 0, c as u32, name).unwrap();
        }
        let w = editor(e);
        w.set_ui_rtl(rtl);
        assert!(w.invoke_navigate(1, 2, true));
        w.invoke_run_command(155);
        let labels = if rtl {
            ["الصفوف", "الأعمدة", "القيم", "عوامل التصفية"]
        } else {
            ["Rows", "Columns", "Values", "Filters"]
        };
        let positions = labels.map(|label| {
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w, label)
                .find(|e| e.size().width > 0.)
                .unwrap_or_else(|| panic!("missing {label}"))
                .absolute_position()
                .x
        });
        assert_eq!(positions[0] > positions[3], rtl);
        let input = if rtl {
            "حقل الصفوف والقيمة والخيارات"
        } else {
            "Row field, measure and options"
        };
        assert!(
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w, input)
                .next()
                .is_some()
        );
        press(&w, Key::UpArrow);
        ctrl(&w, "1");
        assert_eq!(w.get_parameter(), "rows=1,3 values=2:sum");
        press(&w, Key::DownArrow);
        ctrl(&w, "1");
        assert_eq!(w.get_parameter(), "rows=3,1 values=2:sum");
        ctrl(&w, "2");
        assert_eq!(w.get_parameter(), "rows=3 columns=1 values=2:sum");
        press(&w, Key::Escape);
    }
}

#[test]
fn cell_dialog_follows_sheet_direction_and_traps_focus() {
    for rtl in [false, true] {
        let w = editor(EditSession::new_blank(rtl));
        w.set_ui_rtl(rtl);
        input(&w, "42");
        ctrl(&w, "+");
        assert_eq!(w.get_dialog(), "insert-cells");
        assert_eq!(
            w.get_sideways_label(),
            if rtl {
                "إزاحة الخلايا لليسار"
            } else {
                "Shift cells right"
            }
        );
        press(&w, Key::Backtab);
        press(&w, Key::Return);
        assert_eq!(w.get_dialog(), "");
        assert_eq!(w.get_draft(), "42");
        w.invoke_run_command(260);
        press(&w, Key::Tab);
        press(&w, Key::Return);
        assert_eq!(w.get_draft(), "");
        assert!(w.invoke_navigate(0, 1, false));
        assert_eq!(w.get_draft(), "42");
        assert!(w.invoke_navigate(0, -1, false));
        ctrl(&w, "-");
        assert_eq!(w.get_dialog(), "delete-cells");
        assert_eq!(
            w.get_sideways_label(),
            if rtl {
                "إزاحة الخلايا لليمين"
            } else {
                "Shift cells left"
            }
        );
        press(&w, Key::DownArrow);
        press(&w, Key::Return);
        assert_eq!(w.get_draft(), "42");
        w.invoke_run_command(262);
        assert_eq!(w.get_draft(), "");
        act(&w, A::Undo, 0);
        assert_eq!(w.get_draft(), "42");
        act(&w, A::Redo, 0);
        assert_eq!(w.get_draft(), "");
    }
}

#[test]
fn what_if_dialogs_are_keyboard_accessible_and_goal_cancel_is_inert() {
    use jadawel_slint::WhatIf;
    let mut session = EditSession::new_blank(false);
    session.set_cell_input(0, 0, 0, "2").unwrap();
    session.set_cell_input(0, 0, 1, "=A1*3").unwrap();
    let w = editor(session);
    let original = w.get_original();
    for rtl in [false, true] {
        w.set_ui_rtl(rtl);
        for (command, kind) in [
            (290, "goal-seek"),
            (291, "scenarios"),
            (292, "data-table"),
            (293, "forecast"),
        ] {
            w.invoke_run_command(command);
            assert_eq!(w.get_dialog(), kind);
            press(&w, Key::Tab);
            if command == 290 {
                let form = w.global::<WhatIf>();
                form.set_set_cell("B1".into());
                form.set_target("١٢".into());
                form.set_changing("A1".into());
                assert!(!form.invoke_run("seek".into()));
                assert!(form.get_solved());
                assert!(form
                    .get_status()
                    .contains(if rtl { "المقترحة" } else { "Input" }));
            }
            press(&w, Key::Escape);
            assert_eq!(w.get_dialog(), "");
            assert_eq!(w.get_original(), original);
        }
    }
}

#[test]
fn cleanup_keyboard_and_result_announcements() {
    use i_slint_backend_testing::{AccessibleLiveness, ElementHandle};
    init_platform(true);
    for arabic in [false, true] {
        let mut s = EditSession::new_blank(false);
        for (r, name) in ["Name", "علي", "علي", "هند"].iter().enumerate() {
            s.set_cell_input(0, r as u32, 0, name).unwrap();
        }
        let w = editor(s);
        w.set_ui_rtl(arabic);
        assert!(w.invoke_navigate(3, 0, true));
        w.invoke_run_command(310);
        assert_eq!(w.get_dialog(), "dedup");
        // Render the lazy dialog before sending keys to its first focus stop.
        w.window().take_snapshot().unwrap();
        press(&w, Key::Backtab);
        press(&w, Key::Return);
        assert_eq!(w.get_dialog(), "");
        let label = if arabic {
            "عدد الصفوف المكررة المحذوفة 1، وعدد الصفوف الفريدة المتبقية 2."
        } else {
            "Duplicate rows removed: 1. Unique rows remaining: 2."
        };
        assert_eq!(w.get_info(), label);
        if jadawel_slint::ui_has_debug_info() {
            assert!(ElementHandle::find_by_accessible_label(&w, label)
                .any(|e| e.accessible_live_region() == Some(AccessibleLiveness::Polite)));
        }
        act(&w, A::Undo, 0);
        w.invoke_run_command(311);
        assert_eq!(w.get_dialog(), "split");
        w.window().take_snapshot().unwrap();
        press(&w, Key::Escape);
        assert_eq!(w.get_dialog(), "");
    }
}

#[test]
fn ctrl_e_fills_adjacent_english_and_arabic_names() {
    for (first, next, example, want, key) in [
        ("Ada Lane", "John Doe", "Ada", "John", "e"),
        ("علي زيد", "هند عمر", "علي", "هند", "ث"),
    ] {
        let mut s = EditSession::new_blank(false);
        s.set_cell_input(0, 0, 0, first).unwrap();
        s.set_cell_input(0, 1, 0, next).unwrap();
        s.set_cell_input(0, 0, 1, example).unwrap();
        let w = editor(s);
        assert!(w.invoke_navigate(0, 1, false));
        w.invoke_focus_grid();
        ctrl(&w, key);
        assert!(w.invoke_navigate(1, 0, false));
        assert_eq!(w.get_draft(), want);
    }
}

#[test]
fn split_preview_changes_with_separator_and_waits_for_overwrite() {
    use jadawel_slint::CleanupForm;
    let mut s = EditSession::new_blank(true);
    s.set_cell_input(0, 0, 0, "007؛هند").unwrap();
    s.set_cell_input(0, 0, 1, "keep").unwrap();
    let w = editor(s);
    w.set_ui_rtl(false);
    w.invoke_run_command(311);
    let form = w.global::<CleanupForm>();
    assert_eq!(form.get_columns().row_count(), 1);
    form.set_separator("؛".into());
    act(&w, A::PreviewSplit, 0);
    assert_eq!(form.get_columns().row_count(), 2);
    assert_eq!(
        form.get_columns()
            .row_data(1)
            .unwrap()
            .samples
            .row_data(0)
            .unwrap(),
        "هند"
    );
    form.invoke_choose(0, 3);
    assert!(!w.invoke_action(A::SplitColumns, 0));
    assert!(form.get_confirming());
    assert_eq!(w.get_draft(), "007؛هند");
    act(&w, A::SplitColumns, 0);
    w.invoke_dismiss();
    assert!(w.invoke_navigate(0, 1, false));
    assert_eq!(w.get_draft(), "هند");
    act(&w, A::Undo, 0);
    assert_eq!(w.get_draft(), "007؛هند");
}

#[test]
fn recorded_commands_can_be_inspected_and_replayed_in_either_language() {
    for rtl in [false, true] {
        let w = editor(EditSession::new_blank(rtl));
        w.set_ui_rtl(rtl);
        w.invoke_run_command(320);
        input(&w, "hello");
        act(&w, A::Bold, 0);
        assert!(
            w.invoke_sheet_script("save".into(), "demo".into()),
            "{}",
            w.get_message()
        );
        input(&w, "other");
        act(&w, A::Bold, 0);
        w.invoke_run_command(322);
        assert!(w.get_omissions().contains("demo"));
        assert!(w
            .get_omissions()
            .contains(if rtl { "غامق" } else { "Bold" }));
        assert!(w.invoke_sheet_script("run".into(), "demo".into()));
        w.invoke_dismiss();
        assert!(w.get_bold());
        assert_eq!(w.get_draft(), "hello");
        act(&w, A::Undo, 0);
        assert!(!w.get_bold());
        assert_eq!(w.get_draft(), "other");
    }
}

#[test]
fn transformed_json_refresh_is_explicit_and_rejects_network_locations() {
    let w = editor(EditSession::new_blank(false));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data.json");
    std::fs::write(&path, br#"[{"a":"  first "},{"a":"first"}]"#).unwrap();
    let command = format!(
        r#"{}||[{{"TrimClean":{{"column":"a"}}}},{{"RemoveDuplicates":{{"columns":["a"]}}}}]"#,
        path.display()
    );
    assert!(
        w.invoke_run_query(true, command.into()),
        "{}",
        w.get_message()
    );
    assert!(w.invoke_query_list(false).contains("A1:A2"));
    std::fs::write(&path, br#"[{"a":"second"},{"a":"third"}]"#).unwrap();
    assert!(w.invoke_run_query(false, "1".into()));
    assert!(w.invoke_query_list(true).contains("A1:A3"));
    for path in [
        "https://example.invalid/x.csv",
        r"\\invalid\share\x.csv",
        "//invalid/share/x.csv",
    ] {
        assert!(!w.invoke_run_query(true, path.into()));
    }
}

#[test]
fn a_header_that_is_too_long_is_refused_in_both_languages() {
    let mut s = EditSession::new_blank(false);
    for (row, text) in [(0, "Price"), (1, "3")] {
        s.set_cell_input(0, row, 0, text).unwrap();
    }
    s.create_table(0, 0, 0, 1, 0, Default::default()).unwrap();
    let w = editor(s);
    let long = "n".repeat(256);
    for (rtl, why) in [(false, "up to 255 characters"), (true, "255 حرفًا")] {
        w.set_ui_rtl(rtl);
        w.set_draft(long.as_str().into());
        assert!(!w.invoke_action(A::Commit, 0));
        assert!(w.get_message().contains(why), "{}", w.get_message());
        // What was typed is still there to be shortened.
        assert_eq!(w.get_draft(), long.as_str());
    }
    w.set_draft("Cost".into());
    act(&w, A::Commit, 0);
}
