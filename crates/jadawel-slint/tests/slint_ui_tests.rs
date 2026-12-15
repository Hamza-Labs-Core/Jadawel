use std::sync::Arc;

use slint::Model;

use jadawel_core::model::{Cell, CellValue, ColumnSpec, RowSpec, Sheet, SourceFormat, Workbook};
use jadawel_slint::{demo_workbook, JadawelController, JadawelWindow, MemoryClipboard};

#[test]
fn slint_viewer_tabs_formula_bar_selection_tsv_clipboard_find_zoom_theme_rtl_about() {
    i_slint_backend_testing::init_no_event_loop();

    let clip = Arc::new(MemoryClipboard::new());
    let wb = demo_workbook();
    let ctrl = JadawelController::with_clipboard(wb, clip.clone());
    let win = JadawelWindow::new().expect("create JadawelWindow");
    ctrl.bind_window(&win);

    // 1. Initial Arabic RTL sheet state
    assert_eq!(win.get_sheet_tabs().row_count(), 2);
    assert!(win.get_ui_rtl());
    assert!(win.get_sheet_rtl());
    assert!(!win.get_dark_theme());
    assert!(!win.get_show_about());
    assert_eq!(win.get_zoom_label().as_str(), "100%");
    assert!(win.get_grid_image().size().width > 0);

    // 2. About dialog toggle (displays AboutSlint)
    win.set_show_about(true);
    assert!(win.get_show_about());
    win.set_show_about(false);

    // 3. Find "الدمام" -> jumps to match and updates find counter
    win.invoke_find_changed("الدمام".into());
    assert_eq!(win.get_find_status().as_str(), "1 / 1");
    assert_eq!(win.get_active_cell_ref().as_str(), "A5");
    assert_eq!(win.get_formula_text().as_str(), "فرع الدمام");
    assert!(!win.get_is_formula());

    // 4. Navigate left on RTL sheet -> moves to col B
    win.invoke_key_navigate("left".into(), false);
    assert_eq!(win.get_active_cell_ref().as_str(), "B5");
    assert!(win.get_is_formula());
    assert_eq!(win.get_formula_text().as_str(), "=HIJRI.DATE(1447, 9, 10)");

    // 5. Extend selection with Shift+Arrow and copy TSV -> verifies REAL ClipboardProvider write!
    win.invoke_key_navigate("left".into(), true);
    win.invoke_copy_tsv();
    let tsv = win.get_last_copied_tsv();
    assert!(tsv.as_str().contains('\t'), "expected tab in TSV: '{tsv}'");
    assert!(
        tsv.as_str().contains("94,750.00"),
        "expected formatted SAR in TSV: '{tsv}'"
    );
    assert_eq!(clip.write_count(), 1, "clipboard provider must be invoked");
    assert_eq!(
        clip.last().as_deref(),
        Some(tsv.as_str()),
        "clipboard text must match exported TSV"
    );

    // 6. Switch to second sheet (English LTR) -> sheet-rtl flips to false
    win.invoke_select_sheet(1);
    assert!(!win.get_sheet_rtl());
    assert_eq!(win.get_active_cell_ref().as_str(), "A1");
    win.invoke_find_changed("B3-C3".into());
    assert_eq!(win.get_active_cell_ref().as_str(), "D3");
    assert!(win.get_is_formula());
    assert_eq!(win.get_formula_text().as_str(), "=B3-C3");

    // 7. Zoom + Dark theme + UI RTL toggles
    win.invoke_zoom_in();
    assert_eq!(win.get_zoom_label().as_str(), "115%");
    win.invoke_zoom_reset();
    assert_eq!(win.get_zoom_label().as_str(), "100%");
    win.invoke_toggle_theme();
    assert!(win.get_dark_theme());
    win.invoke_toggle_ui_rtl();
    assert!(!win.get_ui_rtl());
}

#[test]
fn slint_navigation_skips_hidden_supports_home_end_page_ctrl_arrow_and_incremental_find() {
    i_slint_backend_testing::init_no_event_loop();

    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    let mut sh = Sheet::new("Nav");
    // Hide row 1 (Excel row 2) and col 1 (col B)
    sh.rows.insert(
        1,
        RowSpec {
            height_px: None,
            hidden: true,
            default_style_id: None,
        },
    );
    sh.columns.insert(
        1,
        ColumnSpec {
            width_px: None,
            hidden: true,
            default_style_id: None,
        },
    );
    for r in [0u32, 2, 3, 40] {
        sh.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text(format!("R{r}").into()),
                ..Default::default()
            },
        );
    }
    sh.set_cell(
        0,
        2,
        Cell {
            value: CellValue::Text("C1".into()),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        5,
        Cell {
            value: CellValue::Text("F1".into()),
            ..Default::default()
        },
    );
    // Add 3,000 rows for incremental find testing (batch size = 2,000)
    for r in 100..3100u32 {
        sh.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text(if r == 3050 { "NEEDLE".into() } else { "row".into() }),
                ..Default::default()
            },
        );
    }
    wb.sheets.push(sh);

    let clip = Arc::new(MemoryClipboard::new());
    let ctrl = JadawelController::with_clipboard(wb, clip);
    let win = JadawelWindow::new().expect("create JadawelWindow");
    ctrl.bind_window(&win);

    // Down from A1 skips hidden row 2 -> lands on A3
    win.invoke_key_navigate("down".into(), false);
    assert_eq!(win.get_active_cell_ref().as_str(), "A3");

    // Up from A3 skips hidden row 2 -> lands on A1
    win.invoke_key_navigate("up".into(), false);
    assert_eq!(win.get_active_cell_ref().as_str(), "A1");

    // Right from A1 skips hidden col B -> lands on C1
    win.invoke_key_navigate("right".into(), false);
    assert_eq!(win.get_active_cell_ref().as_str(), "C1");

    // End moves to last populated col in row 1 -> F1
    win.invoke_key_navigate("end".into(), false);
    assert_eq!(win.get_active_cell_ref().as_str(), "F1");

    // Home moves back to A1
    win.invoke_key_navigate("home".into(), false);
    assert_eq!(win.get_active_cell_ref().as_str(), "A1");

    // PageDown moves down by visible page rows
    win.invoke_key_navigate("page_down".into(), false);
    let after_pgdn = ctrl.state().lock().unwrap().viewport.selection.unwrap().focus_row;
    assert!(after_pgdn >= 10, "expected PageDown to jump >= 10 rows, got {after_pgdn}");

    // Ctrl+Home jumps back to A1
    win.invoke_key_navigate("ctrl_home".into(), false);
    assert_eq!(win.get_active_cell_ref().as_str(), "A1");

    // Ctrl+Down jumps along contiguous populated A1->A3->A4 (skipping hidden A2)
    win.invoke_key_navigate("ctrl_down".into(), false);
    assert_eq!(win.get_active_cell_ref().as_str(), "A4");

    // Incremental find: first batch scans 2,000 cells (doesn't finish yet), second batch finds NEEDLE at A3051!
    win.invoke_find_changed("NEEDLE".into());
    {
        let mut st = ctrl.state().lock().unwrap();
        assert!(!st.find_complete, "expected incremental find to pause after first batch");
        while st.continue_find_batch() {}
        assert!(st.find_complete);
        assert_eq!(st.viewport.find_matches, vec![(3050, 0)]);
    }

    // TSV truncation is reported explicitly in status_text when selection exceeds cell budget.
    {
        let mut st = ctrl.state().lock().unwrap();
        st.viewport.selection = Some(jadawel_core::layout::SelectionRange {
            anchor_row: 0,
            anchor_col: 0,
            focus_row: 999,
            focus_col: 300,
        });
    }
    win.invoke_copy_tsv();
    assert!(
        ctrl.state().lock().unwrap().last_copy_truncated,
        "expected >250k cell TSV export to report truncated"
    );
    assert!(
        win.get_status_text().as_str().contains("truncated"),
        "expected status_text to mention truncation, got '{}'",
        win.get_status_text()
    );
}
