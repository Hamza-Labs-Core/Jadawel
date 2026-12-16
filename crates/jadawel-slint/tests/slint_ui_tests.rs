use std::sync::Arc;

use slint::Model;

use jadawel_core::model::{Cell, CellValue, ColumnSpec, RowSpec, Sheet, SourceFormat, Workbook};
use jadawel_slint::{demo_workbook, JadawelController, JadawelWindow, MemoryClipboard};

/// Find runs on a worker thread: wait for it, then refresh the window properties (the
/// headless test backend has no event loop to deliver the worker's repaint request).
fn settle_find(ctrl: &JadawelController, win: &JadawelWindow) {
    assert!(
        ctrl.wait_for_find(std::time::Duration::from_secs(60)),
        "background find did not finish"
    );
    ctrl.sync_properties_to_window(win);
}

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

    // 2. About dialog toggle (static "Made with Slint" attribution text)
    win.set_show_about(true);
    assert!(win.get_show_about());
    win.set_show_about(false);

    // 3. Find "الدمام" -> jumps to match and updates find counter
    win.invoke_find_changed("الدمام".into());
    settle_find(&ctrl, &win);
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
    settle_find(&ctrl, &win);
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

    // Find scans in 2,000-cell batches on the find worker thread: NEEDLE at A3051 is in a
    // later batch than the first one.
    win.invoke_find_changed("NEEDLE".into());
    settle_find(&ctrl, &win);
    {
        let st = ctrl.state().lock().unwrap();
        assert!(st.find_complete);
        assert_eq!(st.viewport.find_matches, vec![(3050, 0)]);
    }
    assert_eq!(win.get_find_status().as_str(), "1 / 1");

    // The synchronous primitives still pause after each 2,000-cell batch.
    {
        let mut st = ctrl.state().lock().unwrap();
        st.set_find_query("NEEDLE".to_string());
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

/// Review round 3, item 1: the About dialog must not be able to start a browser.
#[test]
fn about_dialog_attribution_is_static_text_without_any_url_opening_code() {
    // The Rust code Slint generated for this crate's UI: no builtin that opens a URL, and
    // nothing left of the `AboutSlint` widget (its link target and its logo images).
    let generated = include_str!(env!("SLINT_INCLUDE_GENERATED"));
    assert!(generated.len() > 10_000, "generated UI code should be present");
    for forbidden in ["open_url", "OpenUrl", "open-url", "https://slint.dev", "MadeWithSlint"] {
        assert!(
            !generated.contains(forbidden),
            "generated UI code must not contain `{forbidden}`"
        );
    }
    // The royalty-free attribution itself stays, as plain text.
    assert!(generated.contains("Made with Slint"));

    // Same rule at the source level, for every .slint file of the component.
    let ui_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut checked = 0;
    for entry in std::fs::read_dir(&ui_dir).expect("ui directory") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("slint") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("read .slint source");
        for forbidden in ["AboutSlint", "open-url", "http://", "https://"] {
            assert!(
                !source.contains(forbidden),
                "{} must not contain `{forbidden}`",
                path.display()
            );
        }
        checked += 1;
    }
    assert!(checked >= 2, "expected viewer.slint and jadawel.slint");
}

/// Review round 3, item 2: typing in Find and stepping through matches must return
/// immediately, with the scan running on the find worker thread.
#[test]
fn find_callbacks_return_immediately_and_scan_on_the_worker_thread() {
    i_slint_backend_testing::init_no_event_loop();

    // 30,000 cells that all reference one 1 MiB string, well below the first screen.
    let big: Arc<str> = Arc::from("x".repeat(1 << 20));
    let mut sheet = Sheet::new("Big");
    sheet.set_cell(0, 0, Cell {
        value: CellValue::Text(Arc::from("top")),
        ..Default::default()
    });
    for r in 1_000..31_000u32 {
        sheet.set_cell(r, 0, Cell {
            value: CellValue::Text(Arc::clone(&big)),
            ..Default::default()
        });
    }
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    wb.sheets.push(sheet);

    let ctrl = JadawelController::with_clipboard(wb, Arc::new(MemoryClipboard::new()));
    let win = JadawelWindow::new().expect("create JadawelWindow");
    ctrl.bind_window(&win);

    let started = std::time::Instant::now();
    win.invoke_find_changed("needle".into());
    win.invoke_find_next();
    win.invoke_find_next();
    win.invoke_find_prev();
    let on_ui_thread = started.elapsed();
    assert!(
        on_ui_thread < std::time::Duration::from_secs(2),
        "find callbacks blocked the calling thread for {on_ui_thread:?}"
    );

    settle_find(&ctrl, &win);
    let scan_thread = ctrl.find_scan_thread().expect("a scan ran");
    assert_ne!(
        scan_thread,
        std::thread::current().id(),
        "cells must be scanned off the UI thread"
    );
    assert_eq!(win.get_find_status().as_str(), "0 / 0");

    // A query that matches: results arrive from the worker and stepping cycles them.
    win.invoke_find_changed("TOP".into());
    settle_find(&ctrl, &win);
    assert_eq!(win.get_find_status().as_str(), "1 / 1");
    assert_eq!(win.get_active_cell_ref().as_str(), "A1");
    win.invoke_find_next();
    assert_eq!(win.get_find_status().as_str(), "1 / 1");

    // Clearing the query stops any scan and clears the results without one.
    win.invoke_find_changed("".into());
    settle_find(&ctrl, &win);
    assert_eq!(win.get_find_status().as_str(), "");
    assert!(ctrl.state().lock().unwrap().viewport.find_matches.is_empty());
}
