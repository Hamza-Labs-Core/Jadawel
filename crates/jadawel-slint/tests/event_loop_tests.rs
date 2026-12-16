//! Review round 4: the viewer driven through a real event loop.
//!
//! The other UI tests use the headless backend without an event loop and refresh the
//! window by hand, which skips the path results really take: worker thread ->
//! `invoke_from_event_loop` -> UI thread. Here the testing backend runs with its event
//! loop, so everything a worker sends is delivered the way it is in the application.
//!
//! The backend with an event loop can be installed once per process, so this file has a
//! single `#[test]` that runs the scenarios one after another.
//!
//! Nothing here asserts on elapsed time. The timeouts below only stop a broken build from
//! hanging; scans are paused and resumed with the find worker's batch allowance, so every
//! "mid-scan" state is reached deterministically.

use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, SharedString};

use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_slint::{JadawelController, JadawelWindow, MemoryClipboard, MAX_FIND_MATCHES};

const PATIENCE: Duration = Duration::from_secs(180);

/// Runs everything queued on the event loop (worker results, change callbacks) and
/// returns. `quit_event_loop` queues a quit behind what is already there, so the loop
/// handles the queued events and then stops instead of waiting for more.
fn pump() {
    for _ in 0..3 {
        slint::quit_event_loop().expect("queue quit");
        slint::run_event_loop().expect("run event loop");
    }
}

/// Pumps the event loop until `done` holds.
fn pump_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        pump();
        if done() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Waits for `done` without touching the event loop (what is queued stays queued).
fn wait_without_pumping(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn text_cell(text: &str) -> Cell {
    Cell {
        value: CellValue::Text(Arc::from(text)),
        ..Default::default()
    }
}

fn number_cell(n: f64) -> Cell {
    Cell {
        value: CellValue::Number(n),
        ..Default::default()
    }
}

fn workbook(sheets: Vec<Sheet>) -> Workbook {
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    for sheet in sheets {
        wb.sheets.push(sheet);
    }
    wb
}

fn open(wb: Workbook) -> (JadawelController, JadawelWindow) {
    open_sized(wb, 1_100.0, 700.0)
}

fn open_sized(wb: Workbook, width: f32, height: f32) -> (JadawelController, JadawelWindow) {
    let ctrl = JadawelController::with_clipboard(wb, Arc::new(MemoryClipboard::new()));
    let win = JadawelWindow::new().expect("create JadawelWindow");
    win.window().set_size(LogicalSize::new(width, height));
    ctrl.bind_window(&win);
    // Deliver the window size to the viewer the way a real window does.
    pump();
    (ctrl, win)
}

fn status(win: &JadawelWindow) -> String {
    win.get_find_status().to_string()
}

fn matches(ctrl: &JadawelController) -> Vec<(u32, u32)> {
    ctrl.state().lock().unwrap().viewport.find_matches.clone()
}

fn press(win: &JadawelWindow, key: impl Into<SharedString>) {
    let text: SharedString = key.into();
    win.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    win.window().dispatch_event(WindowEvent::KeyReleased { text });
}

fn press_with_shift(win: &JadawelWindow, key: impl Into<SharedString>) {
    let shift: SharedString = Key::Shift.into();
    win.window().dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    press(win, key);
    win.window()
        .dispatch_event(WindowEvent::KeyReleased { text: shift });
}

/// Makes the window walk its item tree, which is what creates (and runs `init` of) the
/// elements behind an `if`, as a rendered frame does in the application.
fn settle_items(win: &JadawelWindow) {
    win.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(2.0, 2.0),
    });
    win.window().dispatch_event(WindowEvent::PointerExited);
    pump();
}

/// 10,000 cells in column A that contain "common", three of which also say "special".
fn big_sheet(name: &str) -> Sheet {
    let mut sheet = Sheet::new(name);
    for r in 0..10_000u32 {
        let text = if matches!(r, 9_000 | 9_500 | 9_999) {
            format!("common special {r}")
        } else {
            format!("common {r}")
        };
        sheet.set_cell(r, 0, text_cell(&text));
    }
    sheet
}

#[test]
fn viewer_through_a_real_event_loop() {
    i_slint_backend_testing::init_integration_test_with_system_time();

    partial_results_arrive_and_a_new_query_replaces_the_scan();
    switching_sheets_mid_scan_restarts_on_the_new_sheet();
    closing_the_viewer_stops_the_scan_and_frees_the_workbook();
    find_keeps_keyboard_focus_and_shift_enter_goes_back();
    match_cap_is_reached_through_the_worker();
    a_queued_frame_never_lands_on_a_newer_request();
    truncated_frames_show_a_notice();
    selection_statistics_are_not_recomputed_on_repaint();
    toolbar_and_about_dialog_work_from_the_keyboard();
}

/// Test 17: partial results, and replacing the query mid-scan.
fn partial_results_arrive_and_a_new_query_replaces_the_scan() {
    let (ctrl, win) = open(workbook(vec![big_sheet("Big")]));

    // Let the worker scan exactly one 2,000-cell batch, then hold it.
    ctrl.set_find_batch_allowance(Some(1));
    win.invoke_find_changed("common".into());
    assert!(ctrl.wait_for_find_batches(1, PATIENCE), "first batch");
    // Nothing refreshes the window by hand: the batch has to come through the loop.
    pump_until("the first batch on screen", || status(&win) == "1 / 2000+");
    {
        let st = ctrl.state().lock().unwrap();
        assert!(!st.find_complete, "the scan is paused, not finished");
        assert_eq!(st.viewport.find_matches.len(), 2_000);
        assert_eq!(st.viewport.find_matches[0], (0, 0));
        assert_eq!(st.viewport.find_matches[1_999], (1_999, 0));
        assert_eq!(st.find_sync_batches, 0, "no batch ran on the UI thread");
    }
    assert_eq!(win.get_active_cell_ref().as_str(), "A1");
    assert_ne!(
        ctrl.find_scan_thread().expect("a scan ran"),
        std::thread::current().id()
    );

    // Stepping works on the matches known so far while the scan is still open.
    win.invoke_find_next();
    assert_eq!(status(&win), "2 / 2000+");
    assert_eq!(win.get_active_cell_ref().as_str(), "A2");

    // Replace the query while the first scan is still in progress.
    let old_generation = ctrl.state().lock().unwrap().find_generation;
    win.invoke_find_changed("special".into());
    {
        let mut st = ctrl.state().lock().unwrap();
        assert_ne!(st.find_generation, old_generation);
        assert!(st.viewport.find_matches.is_empty(), "old matches are gone at once");
        // A batch of the replaced search that is still on its way is refused.
        assert!(!st.apply_find_batch(old_generation, vec![(5, 0)], Some((5, 0))));
        assert!(st.viewport.find_matches.is_empty());
    }
    ctrl.set_find_batch_allowance(None);
    assert!(ctrl.wait_for_find(PATIENCE));
    pump_until("the replacement results on screen", || status(&win) == "1 / 3");
    assert_eq!(matches(&ctrl), vec![(9_000, 0), (9_500, 0), (9_999, 0)]);
    assert!(ctrl.state().lock().unwrap().find_complete);
    assert_eq!(win.get_active_cell_ref().as_str(), "A9001");
}

/// Test 17: switching sheets mid-scan.
fn switching_sheets_mid_scan_restarts_on_the_new_sheet() {
    let mut second = Sheet::new("Small");
    for r in 0..5u32 {
        second.set_cell(r, 2, text_cell("common, on the second sheet"));
        second.set_cell(r, 0, text_cell("other"));
    }
    let (ctrl, win) = open(workbook(vec![big_sheet("Big"), second]));

    ctrl.set_find_batch_allowance(Some(1));
    win.invoke_find_changed("common".into());
    assert!(ctrl.wait_for_find_batches(1, PATIENCE));
    pump_until("the first batch of sheet 1", || status(&win) == "1 / 2000+");

    win.invoke_select_sheet(1);
    {
        let st = ctrl.state().lock().unwrap();
        assert_eq!(st.active_sheet, 1);
        assert!(st.viewport.find_matches.is_empty(), "sheet 1 matches are dropped");
    }
    ctrl.set_find_batch_allowance(None);
    assert!(ctrl.wait_for_find(PATIENCE));
    pump_until("the matches of sheet 2", || status(&win) == "1 / 5");
    assert_eq!(
        matches(&ctrl),
        (0..5u32).map(|r| (r, 2)).collect::<Vec<_>>(),
        "only cells of the new sheet, none left over from the scan of the old one"
    );
    assert_eq!(win.get_active_cell_ref().as_str(), "C1");
    assert_eq!(ctrl.state().lock().unwrap().find_sync_batches, 0);
}

/// Test 17 and item 10: closing the viewer while a scan is running.
fn closing_the_viewer_stops_the_scan_and_frees_the_workbook() {
    let (ctrl, win) = open(workbook(vec![big_sheet("Big")]));
    ctrl.set_find_batch_allowance(Some(1));
    win.invoke_find_changed("common".into());
    assert!(ctrl.wait_for_find_batches(1, PATIENCE));
    pump();

    let state = Arc::downgrade(ctrl.state());
    let wb = Arc::downgrade(&ctrl.state().lock().unwrap().workbook);
    assert!(wb.upgrade().is_some());

    // Close: the window (with the callbacks that hold controllers) and the controller.
    drop(win);
    drop(ctrl);

    // The paused search holds only weak references, so nothing keeps the state alive...
    assert_eq!(
        state.strong_count(),
        0,
        "a running find must not keep a closed viewer alive"
    );
    // ...and the worker threads notice, stop, and release the workbook they were given.
    pump();
    wait_without_pumping("the workers to let go of the workbook", || {
        wb.strong_count() == 0
    });
}

/// Test 17 (keeping focus) and item 8 (Shift+Enter).
fn find_keeps_keyboard_focus_and_shift_enter_goes_back() {
    let mut sheet = Sheet::new("S");
    for r in 0..3u32 {
        sheet.set_cell(r * 10, 1, text_cell("needle"));
    }
    sheet.set_cell(50, 0, text_cell("hay"));
    let (ctrl, win) = open(workbook(vec![sheet]));

    win.invoke_focus_find();
    assert!(win.get_find_has_focus());

    win.invoke_find_changed("needle".into());
    assert!(ctrl.wait_for_find(PATIENCE));
    pump_until("results", || status(&win) == "1 / 3");
    assert_eq!(win.get_active_cell_ref().as_str(), "B1");
    // Results arrived, the selection jumped, frames were painted: focus stays in Find.
    pump_until("the frame for the results", || ctrl.frames_posted() > 0);
    assert!(win.get_find_has_focus(), "typing must be able to continue");
    assert!(!win.get_grid_has_focus());

    // Enter: next match.
    press(&win, Key::Return);
    assert_eq!(status(&win), "2 / 3");
    assert_eq!(win.get_active_cell_ref().as_str(), "B11");
    // Shift+Enter: previous match (it used to go forward like Enter).
    press_with_shift(&win, Key::Return);
    assert_eq!(status(&win), "1 / 3");
    press_with_shift(&win, Key::Return);
    assert_eq!(status(&win), "3 / 3", "Shift+Enter wraps backwards");
    assert_eq!(win.get_active_cell_ref().as_str(), "B21");
    assert!(win.get_find_has_focus());
    pump();
}

/// Test 17: the 50,000 match cap, reached by the worker.
fn match_cap_is_reached_through_the_worker() {
    let mut sheet = Sheet::new("Many");
    for r in 0..60_000u32 {
        sheet.set_cell(r, 0, text_cell("m"));
    }
    let (ctrl, win) = open(workbook(vec![sheet]));

    win.invoke_find_changed("m".into());
    assert!(ctrl.wait_for_find(PATIENCE));
    pump_until("the capped result", || {
        status(&win) == format!("1 / {MAX_FIND_MATCHES}+")
    });
    let st = ctrl.state().lock().unwrap();
    assert_eq!(MAX_FIND_MATCHES, 50_000);
    assert_eq!(st.viewport.find_matches.len(), MAX_FIND_MATCHES);
    assert_eq!(st.viewport.find_matches[MAX_FIND_MATCHES - 1], (49_999, 0));
    assert!(st.find_capped);
    assert!(st.find_complete, "a capped scan stops");
    assert_eq!(st.find_sync_batches, 0);
    drop(st);
    // 50,000 matches fit in 25 batches of 2,000 cells: the worker stopped at the cap
    // instead of walking the remaining 10,000 cells.
    assert_eq!(ctrl.find_batches_run(), 26);
}

/// Item 7: a frame that waited in the event queue must not be painted over a newer one.
fn a_queued_frame_never_lands_on_a_newer_request() {
    let mut first = Sheet::new("First");
    first.set_cell(0, 0, text_cell("first sheet"));
    let mut second = Sheet::new("Second");
    second.set_cell(0, 0, text_cell("second sheet"));
    let (ctrl, win) = open(workbook(vec![first, second]));
    pump();
    let posted = ctrl.frames_posted();
    let stale = ctrl.stale_frames_discarded();

    // A frame of the first sheet is rasterized and queued for the UI thread, but the
    // event loop is not running, so it is not delivered yet.
    ctrl.request_render(&win);
    wait_without_pumping("a frame of the first sheet to be queued", || {
        ctrl.frames_posted() > posted
    });
    let queued = ctrl.frames_posted();

    // Meanwhile the user switches sheets: a newer frame is requested and queued too.
    win.invoke_select_sheet(1);
    wait_without_pumping("the frame of the second sheet to be queued", || {
        ctrl.frames_posted() > queued
    });
    assert_eq!(ctrl.stale_frames_discarded(), stale, "nothing was delivered yet");

    // Now the event loop delivers them in order. The frame of the first sheet is stale
    // by then and must be dropped instead of being painted over the second sheet.
    pump();
    assert!(
        ctrl.stale_frames_discarded() > stale,
        "the frame of the old sheet was shown over the new one"
    );
    assert_eq!(ctrl.state().lock().unwrap().active_sheet, 1);
}

/// Item 5: a frame cut short by the cell budget says so on screen.
fn truncated_frames_show_a_notice() {
    let mut sheet = Sheet::new("Tiny");
    sheet.default_col_width_px = 3.0;
    sheet.default_row_height_px = 3.0;
    sheet.set_cell(0, 0, number_cell(1.0));
    sheet.set_cell(3_000, 3_000, number_cell(2.0));
    let (ctrl, win) = open_sized(workbook(vec![sheet]), 800.0, 500.0);
    pump_until("the first frame", || ctrl.frames_posted() > 0 || !win.get_frame_truncated());
    assert!(
        !win.get_frame_truncated(),
        "an 800 x 500 window of 3 px cells is below the frame budget"
    );

    // About 520 x 390 cells of 3 px: far more than one frame lays out.
    win.window().set_size(LogicalSize::new(1_700.0, 1_300.0));
    pump();
    win.invoke_viewport_resized(1_600.0, 1_200.0);
    pump_until("the truncation notice", || win.get_frame_truncated());

    // Zooming in brings the frame back under the budget and the notice goes away.
    for _ in 0..12 {
        win.invoke_zoom_in();
    }
    assert_eq!(win.get_zoom_label().as_str(), "250%");
    pump_until("the notice to clear", || !win.get_frame_truncated());
}

/// Item 6: repaints that do not change the selection do not walk the selected cells.
fn selection_statistics_are_not_recomputed_on_repaint() {
    let mut sheet = Sheet::new("Numbers");
    for r in 0..2_000u32 {
        sheet.set_cell(r, 0, number_cell(1.0));
        sheet.set_cell(r, 1, text_cell("label"));
    }
    let (ctrl, win) = open(workbook(vec![sheet]));
    let computed = |ctrl: &JadawelController| {
        ctrl.state().lock().unwrap().selection_stats_computations()
    };

    {
        let mut st = ctrl.state().lock().unwrap();
        st.viewport.selection = Some(jadawel_core::layout::SelectionRange {
            anchor_row: 0,
            anchor_col: 0,
            focus_row: 1_999,
            focus_col: 0,
        });
    }
    ctrl.request_render(&win);
    assert!(
        win.get_status_text().as_str().contains("Count: 2000 • Sum: 2000"),
        "status was '{}'",
        win.get_status_text()
    );
    assert_eq!(computed(&ctrl), 1);

    // Scrolling, zooming and plain repaints: same selection, nothing recomputed.
    for _ in 0..25 {
        ctrl.request_render(&win);
        win.invoke_wheel_scroll(0.0, 30.0, false);
    }
    win.invoke_zoom_in();
    win.invoke_zoom_out();
    pump();
    assert_eq!(computed(&ctrl), 1, "the statistics were walked again on a repaint");
    assert!(win.get_status_text().as_str().contains("Count: 2000 • Sum: 2000"));

    // A different selection is computed once, and going back is computed again.
    {
        let mut st = ctrl.state().lock().unwrap();
        st.viewport.selection = Some(jadawel_core::layout::SelectionRange {
            anchor_row: 0,
            anchor_col: 0,
            focus_row: 9,
            focus_col: 1,
        });
    }
    ctrl.request_render(&win);
    ctrl.request_render(&win);
    assert!(win.get_status_text().as_str().contains("Count: 10 • Sum: 10"));
    assert_eq!(computed(&ctrl), 2);
    pump();
}

/// Item 8: toolbar buttons and the About dialog from the keyboard.
fn toolbar_and_about_dialog_work_from_the_keyboard() {
    let mut sheet = Sheet::new("S");
    sheet.set_cell(0, 0, text_cell("x"));
    let (_ctrl, win) = open(workbook(vec![sheet]));
    assert!(!win.get_ui_rtl());
    settle_items(&win);

    // The About button takes focus and Enter activates it.
    win.invoke_focus_about_button();
    assert!(win.get_about_button_has_focus());
    assert!(!win.get_show_about());
    press(&win, Key::Return);
    assert!(win.get_show_about(), "Enter on the focused About button opens the dialog");

    // The dialog takes the focus as soon as it exists.
    settle_items(&win);
    assert!(win.get_about_dialog_has_focus());
    assert!(!win.get_about_button_has_focus(), "focus moved into the dialog");

    // Tab and Shift+Tab stay inside (Close is the only control).
    press(&win, Key::Tab);
    press_with_shift(&win, Key::Tab);
    press(&win, Key::Backtab);
    assert!(win.get_show_about());
    assert!(!win.get_about_button_has_focus());
    assert!(!win.get_find_has_focus());
    assert!(!win.get_grid_has_focus());

    // Escape closes it and focus returns to the button it was opened from.
    press(&win, Key::Escape);
    assert!(!win.get_show_about(), "Escape closes the dialog");
    pump();
    assert!(!win.get_about_dialog_has_focus());
    assert!(
        win.get_about_button_has_focus(),
        "focus goes back to where the dialog was opened from"
    );
    settle_items(&win);

    // Space activates a focused button too; Enter on Close closes the dialog again.
    press(&win, " ");
    assert!(win.get_show_about(), "Space on the focused About button opens the dialog");
    settle_items(&win);
    assert!(win.get_about_dialog_has_focus());
    press(&win, Key::Return);
    assert!(!win.get_show_about(), "Enter on the focused Close button closes it");
    pump();
    assert!(win.get_about_button_has_focus());
    settle_items(&win);

    // Opened from elsewhere (the grid had the focus): Escape gives the focus back there.
    win.invoke_focus_grid();
    assert!(win.get_grid_has_focus());
    win.set_show_about(true);
    settle_items(&win);
    assert!(win.get_about_dialog_has_focus());
    assert!(!win.get_grid_has_focus());
    press(&win, Key::Escape);
    assert!(!win.get_show_about());
    pump();
    assert!(win.get_grid_has_focus(), "focus returns to the grid");
}
