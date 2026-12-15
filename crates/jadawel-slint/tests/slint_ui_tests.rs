use slint::Model;

use jadawel_slint::{demo_workbook, JadawelController, JadawelWindow};

#[test]
fn slint_viewer_tabs_formula_bar_selection_tsv_find_zoom_theme_rtl() {
    i_slint_backend_testing::init_no_event_loop();

    let wb = demo_workbook();
    let ctrl = JadawelController::new(wb);
    let win = JadawelWindow::new().expect("create JadawelWindow");
    ctrl.bind_window(&win);

    // 1. Initial Arabic RTL sheet state
    assert_eq!(win.get_sheet_tabs().row_count(), 2);
    assert!(win.get_ui_rtl());
    assert!(!win.get_dark_theme());
    assert_eq!(win.get_zoom_label().as_str(), "100%");
    assert!(win.get_grid_image().size().width > 0);

    // 2. Find "الدمام" -> jumps to match and updates find counter
    win.invoke_find_changed("الدمام".into());
    assert_eq!(win.get_find_status().as_str(), "1 / 1");
    assert_eq!(win.get_active_cell_ref().as_str(), "A5");
    assert_eq!(win.get_formula_text().as_str(), "فرع الدمام");
    assert!(!win.get_is_formula());

    // 3. Navigate right (which in RTL sheet moves to col B? Wait: in RTL, left moves col+1!)
    win.invoke_key_navigate("left".into(), false);
    assert_eq!(win.get_active_cell_ref().as_str(), "B5");
    assert!(win.get_is_formula());
    assert_eq!(win.get_formula_text().as_str(), "=HIJRI.DATE(1447, 9, 10)");

    // 4. Extend selection with Shift+Arrow and copy TSV
    win.invoke_key_navigate("left".into(), true);
    win.invoke_copy_tsv();
    let tsv = win.get_last_copied_tsv();
    assert!(tsv.as_str().contains('\t'), "expected tab in TSV: '{tsv}'");
    assert!(tsv.as_str().contains("94,750.00"), "expected formatted SAR in TSV: '{tsv}'");

    // 5. Switch to second sheet (English LTR)
    win.invoke_select_sheet(1);
    assert_eq!(win.get_active_cell_ref().as_str(), "A1");
    win.invoke_find_changed("B3-C3".into());
    assert_eq!(win.get_active_cell_ref().as_str(), "D3");
    assert!(win.get_is_formula());
    assert_eq!(win.get_formula_text().as_str(), "=B3-C3");

    // 6. Zoom + Dark theme + UI RTL toggles
    win.invoke_zoom_in();
    assert_eq!(win.get_zoom_label().as_str(), "115%");
    win.invoke_zoom_reset();
    assert_eq!(win.get_zoom_label().as_str(), "100%");
    win.invoke_toggle_theme();
    assert!(win.get_dark_theme());
    win.invoke_toggle_ui_rtl();
    assert!(!win.get_ui_rtl());
}
