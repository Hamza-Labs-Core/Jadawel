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
                value: CellValue::Text(if r == 3050 {
                    "NEEDLE".into()
                } else {
                    "row".into()
                }),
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
    let after_pgdn = ctrl
        .state()
        .lock()
        .unwrap()
        .viewport
        .selection
        .unwrap()
        .focus_row;
    assert!(
        after_pgdn >= 10,
        "expected PageDown to jump >= 10 rows, got {after_pgdn}"
    );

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
        assert!(
            !st.find_complete,
            "expected incremental find to pause after first batch"
        );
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
    assert!(
        generated.len() > 10_000,
        "generated UI code should be present"
    );
    for forbidden in [
        "open_url",
        "OpenUrl",
        "open-url",
        "https://slint.dev",
        "MadeWithSlint",
    ] {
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
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text(Arc::from("top")),
            ..Default::default()
        },
    );
    for r in 1_000..31_000u32 {
        sheet.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text(Arc::clone(&big)),
                ..Default::default()
            },
        );
    }
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    wb.sheets.push(sheet);

    let ctrl = JadawelController::with_clipboard(wb, Arc::new(MemoryClipboard::new()));
    let win = JadawelWindow::new().expect("create JadawelWindow");
    ctrl.bind_window(&win);

    // Hold the worker before its first batch: whatever the callbacks do, they do it
    // without a single cell having been scanned anywhere.
    ctrl.set_find_batch_allowance(Some(0));
    win.invoke_find_changed("needle".into());
    win.invoke_find_next();
    win.invoke_find_next();
    win.invoke_find_prev();
    {
        let st = ctrl.state().lock().unwrap();
        assert_eq!(
            st.find_sync_batches, 0,
            "the find callbacks scanned cells on the calling thread"
        );
        assert!(!st.find_complete, "the search is queued for the worker");
        assert!(st.viewport.find_matches.is_empty());
    }
    assert_eq!(
        ctrl.find_batches_run(),
        0,
        "the callbacks returned before any scan"
    );
    ctrl.set_find_batch_allowance(None);

    settle_find(&ctrl, &win);
    assert_eq!(ctrl.state().lock().unwrap().find_sync_batches, 0);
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
    assert!(ctrl
        .state()
        .lock()
        .unwrap()
        .viewport
        .find_matches
        .is_empty());
}

/// Review round 4, item 11: searches started from several threads at once. Whatever the
/// interleaving, the search that ends up running is the newest one; it used to be
/// possible for an older caller to replace the newest job, leaving the last query
/// without any scan.
#[test]
fn racing_searches_always_finish_the_newest_one() {
    let mut sheet = Sheet::new("Race");
    for r in 0..6_000u32 {
        sheet.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text(format!("q{} row", r % 8).into()),
                ..Default::default()
            },
        );
    }
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    wb.sheets.push(sheet);
    let ctrl = JadawelController::with_clipboard(wb, Arc::new(MemoryClipboard::new()));

    for round in 0..40 {
        let threads: Vec<_> = (0..8u32)
            .map(|t| {
                let ctrl = ctrl.clone();
                std::thread::spawn(move || {
                    for _ in 0..5 {
                        ctrl.find(&format!("q{t} "), None);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().expect("search thread");
        }
        assert!(
            ctrl.wait_for_find(std::time::Duration::from_secs(120)),
            "round {round}: find did not settle"
        );
        let st = ctrl.state().lock().unwrap();
        assert!(
            st.find_complete,
            "round {round}: the newest search ('{}') was dropped and never ran",
            st.find_query
        );
        // 750 cells hold each of the eight texts, and the matches are the ones of the
        // query that is current now.
        let wanted: u32 = st.find_query[1..2].parse().expect("query digit");
        assert_eq!(st.viewport.find_matches.len(), 750, "round {round}");
        assert!(
            st.viewport
                .find_matches
                .iter()
                .all(|&(r, c)| c == 0 && r % 8 == wanted),
            "round {round}: matches belong to another query than '{}'",
            st.find_query
        );
        assert_eq!(st.find_sync_batches, 0);
    }
}

/// Review round 4, item 12: when the find worker thread cannot be started, a search must
/// still finish (scanned in bounded batches by the caller) instead of staying "in
/// progress" forever.
#[test]
fn find_without_a_worker_thread_scans_synchronously_and_completes() {
    let mut sheet = Sheet::new("NoThread");
    for r in 0..5_000u32 {
        sheet.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text(if r % 1_000 == 999 {
                    "needle".into()
                } else {
                    "hay".into()
                }),
                ..Default::default()
            },
        );
    }
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    wb.sheets.push(sheet);
    let ctrl = JadawelController::without_find_thread(wb, Arc::new(MemoryClipboard::new()));

    ctrl.find("needle", None);
    assert!(
        ctrl.wait_for_find(std::time::Duration::from_secs(1)),
        "nothing is pending"
    );
    assert!(
        ctrl.find_scan_thread().is_none(),
        "there is no worker thread"
    );
    {
        let st = ctrl.state().lock().unwrap();
        assert!(st.find_complete, "the search must not stay in progress");
        assert!(!st.find_capped);
        assert_eq!(
            st.viewport.find_matches,
            vec![(999, 0), (1_999, 0), (2_999, 0), (3_999, 0), (4_999, 0)]
        );
        assert!(
            st.find_sync_batches >= 3,
            "5,000 cells take three 2,000-cell batches"
        );
    }

    // An empty query and a cancelled search both read as complete as well.
    ctrl.find("", None);
    assert!(ctrl.state().lock().unwrap().find_complete);
    ctrl.find("hay", None);
    ctrl.cancel_find();
    assert!(ctrl.state().lock().unwrap().find_complete);
}

/// Review round 4, item 13: the documented `ViewerState` behaviour when it is driven
/// without a controller, and `cancel_find`.
#[test]
fn viewer_state_find_primitives_without_a_controller() {
    let mut first = Sheet::new("One");
    let mut second = Sheet::new("Two");
    for r in 0..3u32 {
        first.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text("needle".into()),
                ..Default::default()
            },
        );
        second.set_cell(
            r,
            1,
            Cell {
                value: CellValue::Text("needle".into()),
                ..Default::default()
            },
        );
    }
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    wb.sheets.push(first);
    wb.sheets.push(second);
    let mut st = jadawel_slint::ViewerState::with_clipboard(wb, Arc::new(MemoryClipboard::new()));

    st.set_find_query("needle".to_string());
    assert!(st.find_complete);
    assert_eq!(st.viewport.find_matches.len(), 3);

    // Switching sheets clears the results and scans nothing by itself (documented): the
    // caller continues the scan.
    st.select_sheet(1);
    assert!(st.viewport.find_matches.is_empty());
    assert!(!st.find_complete);
    while st.continue_find_batch() {}
    assert!(st.find_complete);
    assert_eq!(st.viewport.find_matches, vec![(0, 1), (1, 1), (2, 1)]);

    // cancel_find keeps what was found, reads as complete, and refuses late batches.
    let generation = st.begin_find("needle".to_string());
    assert!(!st.find_complete);
    assert!(st.apply_find_batch(generation, vec![(0, 1)], Some((0, 1))));
    let cancelled = st.cancel_find();
    assert_ne!(cancelled, generation);
    assert!(st.find_complete);
    assert_eq!(st.viewport.find_matches, vec![(0, 1)]);
    assert!(!st.apply_find_batch(generation, vec![(1, 1)], None));
    assert_eq!(st.viewport.find_matches, vec![(0, 1)]);
}

/// Review round 4, item 8: toolbar buttons are real buttons for assistive technology and
/// the keyboard (the behaviour itself is exercised in `event_loop_tests.rs`).
#[test]
fn toolbar_buttons_are_declared_focusable_and_accessible() {
    let ui_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let source = std::fs::read_to_string(ui_dir.join("viewer.slint")).expect("viewer.slint");
    let start = source.find("component ToolBtn").expect("ToolBtn component");
    let end = source[start..]
        .find("export component JadawelViewer")
        .expect("viewer component after ToolBtn")
        + start;
    let tool_btn = &source[start..end];
    for needed in [
        "accessible-role: button;",
        "accessible-label:",
        "accessible-action-default =>",
        "forward-focus: fs;",
        "FocusScope",
        "Key.Return",
    ] {
        assert!(tool_btn.contains(needed), "ToolBtn must declare `{needed}`");
    }
    // Symbol-only buttons carry a spoken name.
    for name in [
        "Previous match",
        "Next match",
        "Zoom out",
        "Zoom in",
        "Reset zoom",
    ] {
        assert!(source.contains(name), "missing accessible name `{name}`");
    }
    // The truncation notice is part of the viewer.
    assert!(source.contains("visible: root.frame-truncated"));
    // ...and the probe the tests read follows the chip itself, not the flag.
    assert!(source.contains("notice-chip.visible &&"));
    // The tab list says where the arrow keys are.
    assert!(source.contains("accessible-value: root.tab-cursor-label;"));
    assert!(source.contains("accessible-delegate-focus: root.tab-cursor;"));
    assert!(source.contains("accessible-item-index: idx;"));
    // The sheet tabs are a tab list of tabs with a selected state.
    for needed in [
        "accessible-role: AccessibleRole.tab-list;",
        "accessible-role: AccessibleRole.tab;",
        "accessible-item-selected: tab.active;",
    ] {
        assert!(
            source.contains(needed),
            "the sheet bar must declare `{needed}`"
        );
    }
}

/// A [`jadawel_slint::ThreadSpawner`] that refuses to start the thread called `refused`
/// and starts every other one normally.
struct RefusingSpawner {
    refused: &'static str,
    asked: std::sync::Mutex<Vec<String>>,
}

impl jadawel_slint::ThreadSpawner for RefusingSpawner {
    fn spawn(&self, name: &str, body: Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()> {
        self.asked.lock().unwrap().push(name.to_string());
        if name == self.refused {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "refused by the test",
            ));
        }
        jadawel_slint::OsThreads.spawn(name, body)
    }
}

/// Review round 5, item 4: when the render worker thread cannot be started the grid must
/// keep following the user. Every repaint is then rasterized synchronously.
#[test]
fn a_render_worker_that_cannot_start_falls_back_to_synchronous_frames() {
    i_slint_backend_testing::init_no_event_loop();

    let mut first = Sheet::new("Rows");
    for r in 0..500u32 {
        first.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text(format!("row {r}").into()),
                ..Default::default()
            },
        );
    }
    let mut second = Sheet::new("Other");
    second.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text("the other sheet".into()),
            ..Default::default()
        },
    );
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    wb.sheets.push(first);
    wb.sheets.push(second);

    let spawner = RefusingSpawner {
        refused: jadawel_slint::RENDER_THREAD_NAME,
        asked: std::sync::Mutex::new(Vec::new()),
    };
    let ctrl =
        JadawelController::with_thread_spawner(wb, Arc::new(MemoryClipboard::new()), &spawner);
    assert_eq!(
        *spawner.asked.lock().unwrap(),
        vec![
            jadawel_slint::RENDER_THREAD_NAME.to_string(),
            jadawel_slint::FIND_THREAD_NAME.to_string()
        ],
        "both threads are started through the injected spawner"
    );
    assert!(!ctrl.has_render_thread());

    let win = JadawelWindow::new().expect("create JadawelWindow");
    ctrl.bind_window(&win);
    assert_eq!(ctrl.sync_frames_rendered(), 1, "the first frame");
    let mut frames = ctrl.sync_frames_rendered();
    let mut shown = win.get_grid_image();
    assert!(shown.size().width > 0 && shown.size().height > 0);

    // After each action a new frame must be on screen, painted by the calling thread.
    let mut expect_new_frame = |what: &str| {
        let now = ctrl.sync_frames_rendered();
        assert!(
            now > frames,
            "{what}: no frame was rendered, the grid is frozen"
        );
        assert_eq!(
            ctrl.applied_frame_generation(),
            ctrl.latest_frame_generation(),
            "{what}: the newest frame is not the one on screen"
        );
        let image = win.get_grid_image();
        assert!(image != shown, "{what}: the picture did not change");
        frames = now;
        shown = image;
    };

    // Scroll.
    win.invoke_wheel_scroll(0.0, -400.0, false);
    assert!(ctrl.state().lock().unwrap().viewport.scroll_y > 0.0);
    expect_new_frame("scroll");

    // Zoom.
    win.invoke_zoom_in();
    assert_eq!(win.get_zoom_label().as_str(), "115%");
    expect_new_frame("zoom");

    // Switch sheets.
    win.invoke_select_sheet(1);
    assert_eq!(ctrl.state().lock().unwrap().active_sheet, 1);
    expect_new_frame("sheet switch");

    // A repaint asked for by the host goes the same way.
    win.invoke_toggle_theme();
    expect_new_frame("theme");

    // Nothing ever went through a render worker.
    assert_eq!(ctrl.worker_completed_frames(), 0);
    assert_eq!(ctrl.frames_posted(), 0);

    // With the thread, the same controller type renders in the background.
    let with_thread = JadawelController::with_clipboard(
        jadawel_slint::demo_workbook(),
        Arc::new(MemoryClipboard::new()),
    );
    assert!(with_thread.has_render_thread());
}

/// Review round 5, item 6: the selection statistics are cached for one workbook, and a
/// workbook assigned later must never be mistaken for it, even when the allocator gives
/// it the address the old one had.
#[test]
fn selection_statistics_follow_a_replaced_workbook() {
    fn column_of(value: f64) -> Workbook {
        let mut sheet = Sheet::new("Numbers");
        for r in 0..10u32 {
            sheet.set_cell(
                r,
                0,
                Cell {
                    value: CellValue::Number(value),
                    ..Default::default()
                },
            );
        }
        let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
        wb.sheets.push(sheet);
        wb
    }

    let mut st = jadawel_slint::ViewerState::with_clipboard(
        column_of(1.0),
        Arc::new(MemoryClipboard::new()),
    );
    st.viewport.selection = Some(jadawel_core::layout::SelectionRange {
        anchor_row: 0,
        anchor_col: 0,
        focus_row: 9,
        focus_col: 0,
    });
    assert!(st.status_summary().ends_with("Count: 10 • Sum: 10"));
    assert_eq!(st.selection_stats_computations(), 1);
    // Same workbook, same selection: served from the cache.
    assert!(st.status_summary().ends_with("Count: 10 • Sum: 10"));
    assert_eq!(st.selection_stats_computations(), 1);

    let spare = Arc::new(column_of(0.0));
    for round in 2..40u32 {
        let next = column_of(round as f64);
        // Let go of the current workbook first, so its allocation is free to be handed
        // to the next one (an address-keyed cache then sees "the same" workbook).
        st.workbook = Arc::clone(&spare);
        st.workbook = Arc::new(next);
        let status = st.status_summary();
        assert!(
            status.ends_with(&format!("Count: 10 • Sum: {}", round * 10)),
            "round {round}: stale statistics of an earlier workbook: '{status}'"
        );
        assert_eq!(st.selection_stats_computations(), round as u64);
    }
}

/// Review round 5, item 10: when the synchronous Find fallback stops before the end of
/// the sheet, "no match so far" must not be shown as "0 / 0".
#[test]
fn a_synchronous_find_that_stops_early_says_the_scan_is_incomplete() {
    i_slint_backend_testing::init_no_event_loop();

    // 520,000 cells; the fallback reads 250 batches of 2,000 = 500,000 of them. The
    // only "needle" is in the part it never reaches.
    let hay: Arc<str> = Arc::from("hay");
    let mut sheet = Sheet::new("Long");
    for r in 0..520_000u32 {
        sheet.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text(Arc::clone(&hay)),
                ..Default::default()
            },
        );
    }
    sheet.set_cell(
        519_999,
        0,
        Cell {
            value: CellValue::Text("needle".into()),
            ..Default::default()
        },
    );
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    wb.sheets.push(sheet);
    let ctrl = JadawelController::without_find_thread(wb, Arc::new(MemoryClipboard::new()));
    let win = JadawelWindow::new().expect("create JadawelWindow");
    ctrl.bind_window(&win);

    win.invoke_find_changed("needle".into());
    {
        let st = ctrl.state().lock().unwrap();
        assert_eq!(st.find_sync_batches, 250, "the fallback is bounded");
        assert!(st.viewport.find_matches.is_empty());
        assert!(st.find_complete, "the search does not stay in progress");
        assert!(
            st.find_scan_incomplete,
            "but it did not reach the end of the sheet"
        );
        assert!(!st.find_capped, "the match cap had nothing to do with it");
    }
    assert_eq!(
        win.get_find_status().as_str(),
        "0 / 0+",
        "an incomplete scan without matches must not read as \"0 / 0\""
    );
    assert!(
        win.get_status_text()
            .as_str()
            .contains("Search stopped early"),
        "status was '{}'",
        win.get_status_text()
    );

    // Any other query that is not in the part that was read gets the same answer.
    win.invoke_find_changed("zzz".into());
    assert_eq!(win.get_find_status().as_str(), "0 / 0+");
    // An empty query clears the notice.
    win.invoke_find_changed("".into());
    assert_eq!(win.get_find_status().as_str(), "");
    assert!(!ctrl.state().lock().unwrap().find_scan_incomplete);
    assert!(!win
        .get_status_text()
        .as_str()
        .contains("Search stopped early"));

    // A scan that does reach the end of its sheet still says "0 / 0".
    let mut small = Sheet::new("Short");
    for r in 0..5_000u32 {
        small.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text(Arc::clone(&hay)),
                ..Default::default()
            },
        );
    }
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    wb.sheets.push(small);
    let ctrl = JadawelController::without_find_thread(wb, Arc::new(MemoryClipboard::new()));
    let win = JadawelWindow::new().expect("create JadawelWindow");
    ctrl.bind_window(&win);
    win.invoke_find_changed("needle".into());
    assert_eq!(win.get_find_status().as_str(), "0 / 0");
    assert!(!ctrl.state().lock().unwrap().find_scan_incomplete);
    // Cancelling a search that has not finished marks it incomplete as well.
    {
        let mut st = ctrl.state().lock().unwrap();
        st.begin_find("needle".to_string());
        assert!(!st.find_complete);
        st.cancel_find();
        assert!(st.find_complete && st.find_scan_incomplete);
    }
}
