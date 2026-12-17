//! Review rounds 4 to 12: the viewer driven through a real event loop.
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

use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, SharedString};

use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_slint::{JadawelController, JadawelWindow, MemoryClipboard, MAX_FIND_MATCHES};

const PATIENCE: Duration = Duration::from_secs(180);

/// A host window with a focusable widget of its own next to the viewer, for what only
/// shows when the viewer is embedded (round 7, items 2 and 5).
mod embedding {
    slint::slint! {
        // The edition build.rs compiles the viewer with.
        #[edition = "1.19"]
        #[include_path = "crates/jadawel-slint/tests"]
        import { JadawelViewer, SheetTabItem } from "../ui/viewer.slint";
        export { SheetTabItem }

        export component EmbedHost inherits Window {
            preferred-width: 900px;
            preferred-height: 600px;

            in-out property <bool> show-about <=> viewer.show-about;
            in-out property <bool> ui-rtl <=> viewer.ui-rtl;
            out property <int> focused-control: viewer.focused-control;
            out property <bool> about-dialog-has-focus: viewer.about-dialog-has-focus;
            out property <bool> host-has-focus: host-field.has-focus;
            out property <int> host-keys: 0;
            in property <[SheetTabItem]> sheet-tabs <=> viewer.sheet-tabs;
            in property <string> workbook-title <=> viewer.workbook-title;
            // Whether the host tells the viewer how wide it is. It does so by
            // assignment (a binding to the window's width would be a loop).
            in property <bool> pass-width: false;
            function tell-width() {
                viewer.available-width = root.pass-width ? root.width : 0px;
            }
            init => {
                root.tell-width();
            }
            changed width => {
                root.tell-width();
            }
            changed pass-width => {
                root.tell-width();
            }
            out property <bool> sheet-tabs-overflow: viewer.sheet-tabs-overflow;
            out property <length> toolbar-title-x: viewer.toolbar-title-x;
            out property <length> toolbar-title-width: viewer.toolbar-title-width;
            out property <length> toolbar-height: viewer.toolbar-height;
            out property <bool> toolbar-controls-in-view: viewer.toolbar-controls-in-view;

            public function focus-host() {
                host-field.focus();
            }
            public function focus-find() {
                viewer.focus-find();
            }
            public function cancel-focus-recovery() {
                viewer.cancel-focus-recovery();
            }
            public function open-about() {
                viewer.open-about();
            }
            public function close-about() {
                viewer.close-about();
            }

            VerticalLayout {
                host-field := FocusScope {
                    height: 30px;
                    key-pressed(ev) => {
                        if (ev.text == "h") {
                            root.host-keys += 1;
                            return accept;
                        }
                        reject
                    }
                }
                viewer := JadawelViewer { }
            }
        }
    }
}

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

/// Pumps the event loop until the frame on screen is the newest one that was requested.
/// The assertions that follow are then about that frame, not about whichever frame
/// happened to arrive first.
fn wait_for_latest_frame(ctrl: &JadawelController) {
    pump_until("the newest frame on screen", || {
        ctrl.applied_frame_generation() == ctrl.latest_frame_generation()
    });
}

/// A left click at `(x, y)` in window coordinates.
fn click(win: &JadawelWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    win.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    win.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    win.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

// Values of the window's `focused-control` property.
const NO_CONTROL: i32 = 0;
const FIND: i32 = 1;
const GRID: i32 = 2;
const PREVIOUS_MATCH: i32 = 3;
const NEXT_MATCH: i32 = 4;
const COPY: i32 = 5;
const ZOOM_OUT: i32 = 6;
const ZOOM_RESET: i32 = 7;
const ZOOM_IN: i32 = 8;
const THEME: i32 = 9;
const DIRECTION: i32 = 10;
const ABOUT: i32 = 11;
const SHEET_TABS: i32 = 12;
const SHEET_SCROLL_BACK: i32 = 13;
const SHEET_SCROLL_FORWARD: i32 = 14;

/// The toolbar's focus stops after Find, in Tab order.
const TOOLBAR_AFTER_FIND: [i32; 9] = [
    PREVIOUS_MATCH,
    NEXT_MATCH,
    COPY,
    ZOOM_OUT,
    ZOOM_RESET,
    ZOOM_IN,
    THEME,
    DIRECTION,
    ABOUT,
];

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
    win.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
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

fn press_with_control(win: &JadawelWindow, key: impl Into<SharedString>) {
    let control: SharedString = Key::Control.into();
    win.window().dispatch_event(WindowEvent::KeyPressed {
        text: control.clone(),
    });
    press(win, key);
    win.window()
        .dispatch_event(WindowEvent::KeyReleased { text: control });
}

/// The accessible label of the sheet tab list, in the UI language.
fn tab_list_label(rtl: bool) -> &'static str {
    if rtl {
        "أوراق المصنف"
    } else {
        "Workbook sheets"
    }
}

/// Whether the accessibility tree can be read: the testing backend's `ElementHandle`
/// sees elements only when the UI was compiled with Slint's debug info. Debug builds
/// have it; `cargo test --release` needs `SLINT_EMIT_DEBUG_INFO=1` (see `build.rs` and
/// the README). Without it the assertions on the tree are skipped, with a message - but
/// never in CI, which must run them.
fn accessibility_tree_is_readable() -> bool {
    let readable = jadawel_slint::ui_has_debug_info();
    if !readable {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must build the tests with SLINT_EMIT_DEBUG_INFO=1: the accessibility assertions would be skipped"
        );
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            eprintln!(
                "SKIPPED: the assertions on the accessibility tree. This build of the UI has no Slint \
                 debug info; run the release tests as `SLINT_EMIT_DEBUG_INFO=1 cargo test --release`."
            );
        });
    }
    readable
}

/// What assistive technology reads as the value of the sheet tab list: read from the
/// element in the accessibility tree, not from a property of the window. `None` when
/// the tree cannot be read in this build.
fn tab_list_value(win: &JadawelWindow, rtl: bool) -> Option<String> {
    if !accessibility_tree_is_readable() {
        return None;
    }
    let mut found =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(win, tab_list_label(rtl));
    let list = found
        .next()
        .expect("the sheet tab list is in the accessibility tree under its label");
    Some(
        list.accessible_value()
            .expect("the sheet tab list has an accessible value")
            .to_string(),
    )
}

/// Rounds 9 and 10: the tab list delegates the accessible focus to the tab with the
/// index of the tab cursor (`accessible-delegate-focus: root.tab-cursor`). The testing
/// backend has no accessor for that property, so the binding itself cannot be observed
/// here; it is checked in the source by `toolbar_buttons_are_declared_focusable_and_accessible`.
/// What is observable is what the index resolves to: of ALL the visible tab elements,
/// exactly one has the cursor as its `accessible-item-index`, and that tab is the one
/// the list's value names, at the place the value gives.
fn assert_the_cursor_tab_is_the_one_announced(win: &JadawelWindow, value: &str) {
    use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};

    let cursor = win.get_sheet_tab_cursor();
    let (name, place) = value
        .rsplit_once(" (")
        .unwrap_or_else(|| panic!("the value '{value}' is 'name (n/count)'"));
    let all_tabs: Vec<ElementHandle> = ElementQuery::from_root(win)
        .match_accessible_role(AccessibleRole::Tab)
        .find_all();
    assert!(
        !all_tabs.is_empty(),
        "the tabs are in the accessibility tree"
    );
    let at_cursor: Vec<&ElementHandle> = all_tabs
        .iter()
        .filter(|tab| tab.accessible_item_index() == Some(cursor as usize))
        .collect();
    assert_eq!(
        at_cursor.len(),
        1,
        "exactly one of the {} visible tabs has the index {cursor} the focus is delegated to",
        all_tabs.len()
    );
    let tab = at_cursor[0];
    assert_eq!(
        tab.accessible_label().map(|label| label.to_string()),
        Some(name.to_string()),
        "the tab the focus is delegated to is the one the list announces"
    );
    let count = tab
        .accessible_item_count()
        .expect("a tab knows how many tabs there are");
    assert_eq!(place, format!("{}/{count})", cursor + 1));
}

/// How many visible elements carry the accessible label `label`; `None` when the tree
/// cannot be read in this build.
fn elements_labelled(win: &JadawelWindow, label: &str) -> Option<usize> {
    accessibility_tree_is_readable().then(|| {
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(win, label).count()
    })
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
    a_queued_frame_never_lands_on_a_synchronous_one();
    truncated_frames_show_a_notice();
    selection_statistics_are_not_recomputed_on_repaint();
    for rtl in [false, true] {
        toolbar_and_about_dialog_work_from_the_keyboard(rtl);
        the_toolbar_mirrors_as_a_whole_and_keeps_its_controls_in_view(rtl);
        the_sheet_bar_stays_one_row_and_works_from_the_keyboard(rtl);
        a_scroll_button_that_goes_away_hands_the_focus_to_the_tabs(rtl);
        a_scroll_button_hidden_while_the_window_is_inactive_stays_hidden(rtl);
    }
    sheets_switch_from_find_and_the_search_restarts();
    for rtl in [false, true] {
        closing_about_never_takes_the_focus_from_the_host(rtl);
        the_host_keeps_the_focus_it_takes_from_a_hidden_scroll_button(rtl);
        the_embedded_title_limit_follows_the_available_width(rtl);
        about_closed_while_the_window_is_inactive_gives_the_keyboard_back(rtl);
        the_focus_survives_pointer_input_right_after_a_control_is_hidden(rtl);
        the_host_cancels_a_pending_focus_recovery(rtl);
    }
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
        assert!(
            st.viewport.find_matches.is_empty(),
            "old matches are gone at once"
        );
        // A batch of the replaced search that is still on its way is refused.
        assert!(!st.apply_find_batch(old_generation, vec![(5, 0)], Some((5, 0))));
        assert!(st.viewport.find_matches.is_empty());
    }
    ctrl.set_find_batch_allowance(None);
    assert!(ctrl.wait_for_find(PATIENCE));
    pump_until("the replacement results on screen", || {
        status(&win) == "1 / 3"
    });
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
        assert!(
            st.viewport.find_matches.is_empty(),
            "sheet 1 matches are dropped"
        );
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
    // Results arrived, the selection jumped, and the frame that shows them is the one
    // on screen: focus stays in Find.
    wait_for_latest_frame(&ctrl);
    assert!(
        ctrl.frames_posted() > 0,
        "the results were painted by the worker"
    );
    assert_eq!(
        ctrl.applied_frame_generation(),
        ctrl.latest_frame_generation()
    );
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
    assert_eq!(
        ctrl.stale_frames_discarded(),
        stale,
        "nothing was delivered yet"
    );

    // Now the event loop delivers them in order. The frame of the first sheet is stale
    // by then and must be dropped instead of being painted over the second sheet.
    pump();
    assert!(
        ctrl.stale_frames_discarded() > stale,
        "the frame of the old sheet was shown over the new one"
    );
    assert_eq!(ctrl.state().lock().unwrap().active_sheet, 1);
}

/// Item 5, and round 6 item 8: a frame cut short by the cell budget says so on screen.
/// The window is resized for real and nothing tells the viewer its new size by hand:
/// the size has to reach the viewport, and the frame, through the window.
fn truncated_frames_show_a_notice() {
    let mut sheet = Sheet::new("Tiny");
    sheet.default_col_width_px = 3.0;
    sheet.default_row_height_px = 3.0;
    sheet.set_cell(0, 0, number_cell(1.0));
    sheet.set_cell(3_000, 3_000, number_cell(2.0));
    let (ctrl, win) = open_sized(workbook(vec![sheet]), 800.0, 500.0);
    // The viewport of the state is the grid of the window, and the frame on screen has
    // exactly its size.
    let assert_frame_fills_the_grid = |what: &str| {
        let (grid_w, grid_h) = (win.get_grid_width(), win.get_grid_height());
        let (view_w, view_h) = {
            let st = ctrl.state().lock().unwrap();
            (st.viewport.width, st.viewport.height)
        };
        assert!(
            (view_w - grid_w).abs() < 0.5 && (view_h - grid_h).abs() < 0.5,
            "{what}: the viewport is {view_w} x {view_h}, the grid is {grid_w} x {grid_h}"
        );
        let image = win.get_grid_image().size();
        assert_eq!(
            (image.width, image.height),
            (grid_w.ceil() as u32, grid_h.ceil() as u32),
            "{what}: the frame on screen has the size of the grid"
        );
    };
    // Each check below first waits for the frame of the state it is about: the flag is
    // read from the frame that is on screen, not from one that was still on its way.
    wait_for_latest_frame(&ctrl);
    assert!(win.get_grid_width() < 800.0 && win.get_grid_height() < 500.0);
    assert_frame_fills_the_grid("800 x 500");
    assert!(
        !win.get_frame_truncated(),
        "an 800 x 500 window of 3 px cells is below the frame budget"
    );
    assert!(!win.get_truncation_notice_visible());

    // More than 500 x 350 cells of 3 px: far more than one frame lays out.
    let before_resize = ctrl.latest_frame_generation();
    win.window().set_size(LogicalSize::new(1_700.0, 1_300.0));
    pump_until(
        "the size of the resized window to reach the viewport",
        || {
            let st = ctrl.state().lock().unwrap();
            st.viewport.width > 1_600.0 && st.viewport.height > 1_100.0
        },
    );
    let large_frame = ctrl.latest_frame_generation();
    assert!(
        large_frame > before_resize,
        "the resize asked for a new frame"
    );
    wait_for_latest_frame(&ctrl);
    assert!(ctrl.applied_frame_generation() >= large_frame);
    let (grid_w, grid_h) = (win.get_grid_width(), win.get_grid_height());
    assert!(
        grid_w > 1_600.0 && grid_w < 1_700.0 && grid_h > 1_100.0 && grid_h < 1_300.0,
        "the grid follows the window: {grid_w} x {grid_h}"
    );
    assert_frame_fills_the_grid("1700 x 1300");
    assert!(
        win.get_frame_truncated(),
        "the frame of the large viewport is on screen and it is cut short"
    );
    // The notice is really there: shown, of a readable size, and inside the grid.
    assert!(win.get_truncation_notice_visible(), "the notice is shown");
    let (x, y) = (win.get_truncation_notice_x(), win.get_truncation_notice_y());
    let (w, h) = (
        win.get_truncation_notice_width(),
        win.get_truncation_notice_height(),
    );
    assert!(
        w >= 60.0 && h >= 16.0,
        "the notice has a readable size: {w} x {h}"
    );
    let grid_top = win.get_grid_y();
    assert!(
        x >= 0.0 && x + w <= grid_w && y >= grid_top && y + h <= grid_top + grid_h,
        "the notice ({x}, {y}, {w} x {h}) is inside the grid (top {grid_top}, {grid_w} x {grid_h})"
    );

    // Zooming in brings the frame back under the budget and the notice goes away.
    for _ in 0..12 {
        win.invoke_zoom_in();
    }
    assert_eq!(win.get_zoom_label().as_str(), "250%");
    let zoomed_frame = ctrl.latest_frame_generation();
    assert!(zoomed_frame > large_frame);
    wait_for_latest_frame(&ctrl);
    assert!(ctrl.applied_frame_generation() >= zoomed_frame);
    assert!(
        !win.get_frame_truncated(),
        "the zoomed frame is on screen and it is complete"
    );
    assert!(!win.get_truncation_notice_visible(), "the notice is gone");
    assert_frame_fills_the_grid("zoomed");
}

/// Round 5, item 1: a frame painted synchronously is newer than every frame requested
/// before it, so one of those that was already queued for the UI thread must be dropped.
fn a_queued_frame_never_lands_on_a_synchronous_one() {
    let mut first = Sheet::new("First");
    first.set_cell(0, 0, text_cell("first sheet"));
    let mut second = Sheet::new("Second");
    second.set_cell(0, 0, text_cell("second sheet"));
    let (ctrl, win) = open(workbook(vec![first, second]));
    wait_for_latest_frame(&ctrl);
    let posted = ctrl.frames_posted();
    let stale = ctrl.stale_frames_discarded();

    // An asynchronous frame of the first sheet is rasterized and queued for the UI
    // thread. The event loop is not running, so it is not delivered yet.
    ctrl.request_render(&win);
    wait_without_pumping("a frame of the first sheet to be queued", || {
        ctrl.frames_posted() > posted
    });
    let queued_generation = ctrl.latest_frame_generation();
    assert!(
        ctrl.applied_frame_generation() < queued_generation,
        "it is still queued"
    );

    // The host now paints the second sheet synchronously.
    ctrl.state().lock().unwrap().select_sheet(1);
    ctrl.sync_to_window(&win);
    let sync_generation = ctrl.applied_frame_generation();
    assert!(
        sync_generation > queued_generation,
        "the synchronous frame is newer"
    );
    assert_eq!(ctrl.latest_frame_generation(), sync_generation);
    let shown = win.get_grid_image();
    assert!(shown.size().width > 0);

    // Deliver the queued frame: it must be refused, and the synchronous one stays.
    pump();
    assert_eq!(
        ctrl.stale_frames_discarded(),
        stale + 1,
        "the queued frame of the first sheet was not discarded"
    );
    assert_eq!(ctrl.applied_frame_generation(), sync_generation);
    assert!(
        win.get_grid_image() == shown,
        "an older queued frame was painted over the synchronous one"
    );
    assert_eq!(ctrl.state().lock().unwrap().active_sheet, 1);
}

/// Item 6: repaints that do not change the selection do not walk the selected cells.
fn selection_statistics_are_not_recomputed_on_repaint() {
    let mut sheet = Sheet::new("Numbers");
    for r in 0..2_000u32 {
        sheet.set_cell(r, 0, number_cell(1.0));
        sheet.set_cell(r, 1, text_cell("label"));
    }
    let (ctrl, win) = open(workbook(vec![sheet]));
    let computed =
        |ctrl: &JadawelController| ctrl.state().lock().unwrap().selection_stats_computations();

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
        win.get_status_text()
            .as_str()
            .contains("Count: 2000 • Sum: 2000"),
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
    assert_eq!(
        computed(&ctrl),
        1,
        "the statistics were walked again on a repaint"
    );
    assert!(win
        .get_status_text()
        .as_str()
        .contains("Count: 2000 • Sum: 2000"));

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
    assert!(win
        .get_status_text()
        .as_str()
        .contains("Count: 10 • Sum: 10"));
    assert_eq!(computed(&ctrl), 2);
    pump();
}

/// Round 4 item 8 and round 5 items 2 and 11: the toolbar and the About dialog from the
/// keyboard. About is reached by Tab, focus is asserted after every key, and closing
/// the dialog gives the focus back to the control that had it, however it was opened
/// and however it is closed. Run once per UI direction.
fn toolbar_and_about_dialog_work_from_the_keyboard(rtl: bool) {
    let mut sheet = Sheet::new("S");
    sheet.set_cell(0, 0, text_cell("x"));
    let (_ctrl, win) = open(workbook(vec![sheet]));
    if rtl {
        win.invoke_toggle_ui_rtl();
        pump();
    }
    assert_eq!(win.get_ui_rtl(), rtl);
    settle_items(&win);
    let focus = |win: &JadawelWindow| win.get_focused_control();

    // Tab walks the toolbar from Find to About, in reading order in both directions.
    win.invoke_focus_find();
    assert_eq!(focus(&win), FIND);
    for expected in TOOLBAR_AFTER_FIND {
        press(&win, Key::Tab);
        assert_eq!(focus(&win), expected, "Tab order (rtl: {rtl})");
    }
    // Shift+Tab goes back, Tab forward again.
    press_with_shift(&win, Key::Tab);
    assert_eq!(focus(&win), DIRECTION);
    press(&win, Key::Backtab);
    assert_eq!(focus(&win), THEME);
    press(&win, Key::Tab);
    assert_eq!(focus(&win), DIRECTION);
    press(&win, Key::Tab);
    assert_eq!(focus(&win), ABOUT);
    assert!(win.get_about_button_has_focus());
    assert!(!win.get_show_about());

    // Enter on the About button opens the dialog, and the dialog takes the focus.
    press(&win, Key::Return);
    assert!(
        win.get_show_about(),
        "Enter on the focused About button opens the dialog"
    );
    settle_items(&win);
    assert!(
        win.get_about_dialog_has_focus(),
        "the Close button has the focus"
    );
    assert_eq!(
        focus(&win),
        NO_CONTROL,
        "focus left the toolbar for the dialog"
    );

    // Tab, Shift+Tab and Backtab stay inside (Close is the only control).
    press(&win, Key::Tab);
    pump();
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    press_with_shift(&win, Key::Tab);
    pump();
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    press(&win, Key::Backtab);
    pump();
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    assert!(win.get_show_about());

    // Escape closes it and the focus is back on the button it was opened from.
    press(&win, Key::Escape);
    assert!(!win.get_show_about(), "Escape closes the dialog");
    assert_eq!(
        focus(&win),
        ABOUT,
        "focus returns to the About button at once"
    );
    pump();
    assert!(!win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), ABOUT);
    settle_items(&win);

    // Space opens it too; Enter on the focused Close button closes it.
    press(&win, " ");
    assert!(
        win.get_show_about(),
        "Space on the focused About button opens the dialog"
    );
    settle_items(&win);
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    press(&win, Key::Return);
    assert!(
        !win.get_show_about(),
        "Enter on the focused Close button closes it"
    );
    assert_eq!(focus(&win), ABOUT);
    pump();
    assert_eq!(focus(&win), ABOUT);
    settle_items(&win);

    // Opened while Find has the focus; closed by clicking outside the dialog. The focus
    // used to go to the grid: it must go back to Find.
    win.invoke_focus_find();
    assert_eq!(focus(&win), FIND);
    win.set_show_about(true);
    settle_items(&win);
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    click(&win, 6.0, 6.0);
    assert!(
        !win.get_show_about(),
        "a click on the backdrop closes the dialog"
    );
    assert_eq!(focus(&win), FIND, "focus returns to Find, not to the grid");
    pump();
    assert_eq!(focus(&win), FIND);
    assert!(win.get_find_has_focus());
    settle_items(&win);

    // Opened while the grid has the focus; closed by the host through the property.
    win.invoke_focus_grid();
    assert_eq!(focus(&win), GRID);
    win.set_show_about(true);
    settle_items(&win);
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    win.set_show_about(false);
    pump();
    assert!(!win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), GRID, "focus returns to the grid");
    settle_items(&win);

    // Opened while another toolbar button has the focus; closed with `close-about`.
    win.invoke_focus_find();
    for _ in 0..3 {
        press(&win, Key::Tab);
    }
    assert_eq!(focus(&win), COPY);
    win.set_show_about(true);
    settle_items(&win);
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    win.invoke_close_about();
    assert!(!win.get_show_about());
    assert_eq!(
        focus(&win),
        COPY,
        "focus returns to the button it came from"
    );
    pump();
    assert_eq!(focus(&win), COPY);

    // Reopened by the host right away, with no frame in between. Taking the focus must
    // not depend on a frame (it used to: the focus stayed on the toolbar button).
    win.set_show_about(true);
    pump();
    assert!(win.get_show_about());
    assert!(
        win.get_about_dialog_has_focus(),
        "a dialog reopened without a frame in between must take the focus"
    );
    assert_eq!(focus(&win), NO_CONTROL);
    press(&win, Key::Escape);
    assert!(!win.get_show_about());
    assert_eq!(focus(&win), COPY, "and closing it still returns the focus");
    pump();
    assert_eq!(focus(&win), COPY);

    // Closed and reopened without even one turn of the event loop in between.
    win.set_show_about(true);
    pump();
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    win.invoke_close_about();
    assert_eq!(focus(&win), COPY);
    win.set_show_about(true);
    pump();
    assert!(win.get_show_about());
    assert!(
        win.get_about_dialog_has_focus(),
        "closed and reopened in one go: the dialog must have the focus"
    );
    assert_eq!(focus(&win), NO_CONTROL);
    // Tab stays inside this reused dialog too.
    press(&win, Key::Tab);
    pump();
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    press(&win, Key::Escape);
    assert!(!win.get_show_about());
    assert_eq!(focus(&win), COPY);
    pump();
    assert_eq!(focus(&win), COPY);

    // The same host toggling while the grid has the focus and the property closes it.
    win.invoke_focus_grid();
    win.set_show_about(true);
    pump();
    assert!(win.get_about_dialog_has_focus());
    win.set_show_about(false);
    win.set_show_about(true);
    pump();
    assert!(win.get_show_about());
    assert!(
        win.get_about_dialog_has_focus(),
        "off and on at once keeps the focus inside"
    );
    assert_eq!(focus(&win), NO_CONTROL);
    press(&win, Key::Escape);
    assert_eq!(focus(&win), GRID);
    pump();
    assert_eq!(focus(&win), GRID);

    // With a frame in between, as everywhere above.
    settle_items(&win);
    win.set_show_about(true);
    settle_items(&win);
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    press(&win, Key::Escape);
    assert!(!win.get_show_about());
    assert_eq!(focus(&win), GRID);
    pump();
    assert_eq!(focus(&win), GRID);

    // `open-about` takes the focus at once, without waiting for the event loop.
    win.invoke_open_about();
    assert!(win.get_show_about());
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    win.invoke_close_about();
    assert!(!win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), GRID);
    pump();
    assert_eq!(focus(&win), GRID);

    // Round 6, item 2: opened from Find, then the host moves the focus to the grid
    // while the dialog is shown. The dialog takes the focus back, and closing still
    // returns it to Find (it used to go to the grid, which had become the "return"
    // control when the dialog took the focus back).
    win.invoke_focus_find();
    assert_eq!(focus(&win), FIND);
    win.invoke_open_about();
    assert!(win.get_about_dialog_has_focus());
    pump();
    assert!(win.get_about_dialog_has_focus());
    win.invoke_focus_grid();
    assert_eq!(focus(&win), GRID, "the host stole the focus");
    pump();
    assert!(
        win.get_about_dialog_has_focus(),
        "the dialog took the focus back"
    );
    assert_eq!(focus(&win), NO_CONTROL);
    press(&win, Key::Escape);
    assert!(!win.get_show_about());
    assert_eq!(
        focus(&win),
        FIND,
        "closing returns the focus to Find, not to the grid"
    );
    pump();
    assert_eq!(focus(&win), FIND);

    // The same when it is stolen twice and the host closes through the property.
    win.set_show_about(true);
    pump();
    assert!(win.get_about_dialog_has_focus());
    win.invoke_focus_grid();
    pump();
    assert!(win.get_about_dialog_has_focus());
    win.invoke_focus_about_button();
    assert_eq!(focus(&win), ABOUT);
    pump();
    assert!(win.get_about_dialog_has_focus());
    assert_eq!(focus(&win), NO_CONTROL);
    win.set_show_about(false);
    pump();
    assert!(!win.get_about_dialog_has_focus());
    assert_eq!(
        focus(&win),
        FIND,
        "the first focus is the one that is restored"
    );

    // Round 6, item 5: closing gives the focus back only if the dialog has it. If
    // something else holds it at that moment, it keeps it.
    win.invoke_open_about();
    assert!(win.get_about_dialog_has_focus());
    win.invoke_focus_grid();
    win.invoke_close_about();
    assert!(!win.get_show_about());
    assert_eq!(
        focus(&win),
        GRID,
        "`close-about` must not take the focus from its holder"
    );
    pump();
    assert_eq!(focus(&win), GRID);
    // And through the property.
    win.invoke_focus_find();
    win.invoke_open_about();
    assert!(win.get_about_dialog_has_focus());
    win.invoke_focus_grid();
    win.set_show_about(false);
    pump();
    assert!(!win.get_show_about());
    assert_eq!(
        focus(&win),
        GRID,
        "closing by the property must not take the focus either"
    );
    // Nothing was left behind: the next opening records its own return control.
    win.invoke_focus_about_button();
    assert_eq!(focus(&win), ABOUT);
    win.invoke_open_about();
    assert!(win.get_about_dialog_has_focus());
    press(&win, Key::Escape);
    assert_eq!(
        focus(&win),
        ABOUT,
        "the return control of an earlier opening was reused"
    );
    pump();
    assert_eq!(focus(&win), ABOUT);
    win.invoke_focus_find();
    win.set_show_about(true);
    pump();
    assert!(win.get_about_dialog_has_focus());
    press(&win, Key::Escape);
    assert_eq!(focus(&win), FIND);
    pump();
    assert_eq!(focus(&win), FIND);
}

/// Round 5, item 3: the toolbar is mirrored as a whole in right-to-left, a long title is
/// elided instead of pushing Find away, and at a narrow width the controls wrap onto
/// more rows instead of being clipped: every one of them stays in view and reachable
/// with Tab and with the pointer. Run once per UI direction.
fn the_toolbar_mirrors_as_a_whole_and_keeps_its_controls_in_view(rtl: bool) {
    let title = "A very long workbook title that goes on and on ".repeat(8);
    let mut wb = Workbook::new(title.as_str(), SourceFormat::Xlsx);
    let mut sheet = Sheet::new("S");
    sheet.set_cell(0, 0, text_cell("x"));
    wb.sheets.push(sheet);
    // Wide enough for one row whatever the font metrics of the test backend.
    let width = 1_600.0f32;
    let (_ctrl, win) = open_sized(wb, width, 600.0);
    if rtl {
        win.invoke_toggle_ui_rtl();
        pump();
    }
    assert_eq!(win.get_ui_rtl(), rtl);
    settle_items(&win);
    let focus = |win: &JadawelWindow| win.get_focused_control();
    // `(left edge, right edge)` in window coordinates.
    let title_span = |win: &JadawelWindow| {
        let x = win.get_toolbar_title_x();
        (x, x + win.get_toolbar_title_width())
    };
    let find_span = |win: &JadawelWindow| {
        let x = win.get_toolbar_find_x();
        (x, x + win.get_toolbar_find_width())
    };
    let about_span = |win: &JadawelWindow| {
        let x = win.get_toolbar_about_x();
        (x, x + win.get_toolbar_about_width())
    };
    // Tab from Find through every toolbar control, then the grid, then the sheet tabs
    // (one sheet: no scroll buttons), then Find again.
    // Tab only stops at what is in view, so this also shows nothing is clipped away.
    let tab_through_everything = |win: &JadawelWindow, what: &str| {
        win.invoke_focus_find();
        assert_eq!(focus(win), FIND);
        for expected in TOOLBAR_AFTER_FIND {
            press(win, Key::Tab);
            assert_eq!(focus(win), expected, "Tab order, {what} (rtl: {rtl})");
        }
        press(win, Key::Tab);
        assert_eq!(focus(win), GRID, "{what} (rtl: {rtl})");
        press(win, Key::Tab);
        assert_eq!(focus(win), SHEET_TABS, "{what} (rtl: {rtl})");
        press(win, Key::Tab);
        assert_eq!(
            focus(win),
            FIND,
            "Tab wraps around to Find, {what} (rtl: {rtl})"
        );
    };

    // One row.
    let one_row_height = win.get_toolbar_height();
    assert!(win.get_toolbar_controls_in_view(), "wide (rtl: {rtl})");
    let (title, find, about) = (title_span(&win), find_span(&win), about_span(&win));
    // The title is cut short: its text alone is wider than the window.
    assert!(
        title.1 - title.0 >= 1.0,
        "the title is still there: {title:?}"
    );
    assert!(
        title.1 - title.0 <= 320.5,
        "the title is limited and elided, it was {} px wide",
        title.1 - title.0
    );
    assert!(
        find.1 - find.0 >= 79.5,
        "Find keeps a usable width: {find:?}"
    );
    if rtl {
        // Mirrored as a whole: buttons at the left edge, then Find, title at the right.
        assert!(about.0 >= 0.0, "About is in view: {about:?}");
        assert!(
            about.0 < width / 4.0,
            "About is at the left edge: {about:?}"
        );
        assert!(
            about.1 <= find.0,
            "About {about:?} is left of Find {find:?}"
        );
        assert!(
            find.1 <= title.0,
            "Find {find:?} is left of the title {title:?}"
        );
        assert!(
            title.1 <= width,
            "the title ends inside the window: {title:?}"
        );
        assert!(
            title.1 > width * 0.75,
            "the title is at the right edge: {title:?}"
        );
    } else {
        assert!(
            title.0 >= 0.0,
            "the title starts inside the window: {title:?}"
        );
        assert!(
            title.0 < width / 4.0,
            "the title is at the left edge: {title:?}"
        );
        assert!(
            title.1 <= find.0,
            "the title {title:?} is left of Find {find:?}"
        );
        assert!(
            find.1 <= about.0,
            "Find {find:?} is left of About {about:?}"
        );
        assert!(about.1 <= width, "About is in view: {about:?}");
        assert!(
            about.1 > width * 0.75,
            "About is at the right edge: {about:?}"
        );
    }
    tab_through_everything(&win, "one row");

    // Much narrower than one row needs. The controls wrap: the toolbar gets taller and
    // every control is still completely inside it, in both directions. (With a single
    // row the far end was clipped, and in right-to-left that was Find.)
    let narrow = 480.0f32;
    win.window().set_size(LogicalSize::new(narrow, 600.0));
    pump();
    settle_items(&win);
    assert!(
        win.get_toolbar_height() > one_row_height + 20.0,
        "the toolbar wraps onto more rows: {} px, one row is {} px",
        win.get_toolbar_height(),
        one_row_height
    );
    assert!(
        win.get_toolbar_controls_in_view(),
        "every control is inside the toolbar at {narrow} px (rtl: {rtl})"
    );
    let (title, find, about) = (title_span(&win), find_span(&win), about_span(&win));
    // Round 6, item 8: below 700 px the title is limited to 140 px.
    assert!(
        title.1 - title.0 >= 1.0 && title.1 - title.0 <= 140.5,
        "the title is limited to 140 px at {narrow} px, it was {} px wide (rtl: {rtl})",
        title.1 - title.0
    );
    assert!(
        title.0 >= 0.0 && title.1 <= narrow,
        "the title is in view at {narrow} px (rtl: {rtl}): {title:?}"
    );
    assert!(
        find.1 - find.0 >= 79.5,
        "Find keeps its minimum width: {find:?}"
    );
    assert!(
        find.0 >= 0.0 && find.1 <= narrow,
        "Find is fully in view at {narrow} px (rtl: {rtl}): {find:?}"
    );
    assert!(
        about.0 >= 0.0 && about.1 <= narrow,
        "About is fully in view at {narrow} px (rtl: {rtl}): {about:?}"
    );
    tab_through_everything(&win, "wrapped");

    // And with the pointer: the last control of the toolbar can be clicked.
    assert!(!win.get_show_about());
    click(
        &win,
        (about.0 + about.1) / 2.0,
        win.get_toolbar_about_y() + win.get_toolbar_about_height() / 2.0,
    );
    assert!(
        win.get_show_about(),
        "About can be clicked at {narrow} px (rtl: {rtl})"
    );
    win.invoke_close_about();
    assert!(!win.get_show_about());
    pump();
}

/// Round 6, items 3, 4, 7 and 8: forty sheets, one of them with a very long name, in a
/// 480 x 600 viewer. The sheet bar stays one row (it used to wrap until it had taken the
/// grid away), the status text stays inside it, every sheet can be reached with the
/// pointer, and sheets can be switched from the keyboard. Run once per UI direction.
fn the_sheet_bar_stays_one_row_and_works_from_the_keyboard(rtl: bool) {
    const SHEETS: i32 = 40;
    let title = "A very long workbook title that goes on and on ".repeat(8);
    let mut wb = Workbook::new(title.as_str(), SourceFormat::Xlsx);
    for i in 0..SHEETS {
        let name = if i == 3 {
            "A sheet name that is much too long for a tab ".repeat(20)
        } else {
            format!("Sheet {}", i + 1)
        };
        let mut sheet = Sheet::new(name.as_str());
        for r in 0..3u32 {
            sheet.set_cell(r, 0, number_cell(123_456_789.25 + f64::from(i)));
        }
        wb.sheets.push(sheet);
    }
    let (width, height) = (480.0f32, 600.0f32);
    let (ctrl, win) = open_sized(wb, width, height);
    if rtl {
        win.invoke_toggle_ui_rtl();
        pump();
    }
    assert_eq!(win.get_ui_rtl(), rtl);
    settle_items(&win);
    wait_for_latest_frame(&ctrl);
    let focus = |win: &JadawelWindow| win.get_focused_control();
    let active = |ctrl: &JadawelController| ctrl.state().lock().unwrap().active_sheet as i32;

    // One row of a fixed height, at the bottom of the window, and a grid above it that
    // kept most of the window.
    let bar_height = win.get_sheet_bar_height();
    let bar_y = win.get_sheet_bar_y();
    assert!(
        (bar_height - 34.0).abs() < 0.5,
        "the sheet bar is one row whatever the number of sheets: {bar_height} px (rtl: {rtl})"
    );
    assert!(
        (bar_y + bar_height - height).abs() < 0.5,
        "the bar ends the window: {bar_y}"
    );
    let (grid_y, grid_height) = (win.get_grid_y(), win.get_grid_height());
    assert!(
        grid_height >= 300.0,
        "the grid keeps a usable height: {grid_height} px of {height} (rtl: {rtl})"
    );
    assert!(
        grid_y + grid_height <= bar_y + 0.5,
        "the grid ends above the sheet bar"
    );
    assert!((win.get_grid_width() - (width - 12.0)).abs() < 0.5);

    // The tabs do not all fit: the strip scrolls. Every tab has the same bounded width,
    // so the long name is elided instead of taking the bar.
    assert!(
        win.get_sheet_tabs_overflow(),
        "{SHEETS} sheets do not fit in {width} px"
    );
    let in_view = win.get_sheet_tabs_in_view();
    assert!(in_view >= 1 && in_view < SHEETS, "{in_view} tabs in view");
    let tab_width = win.get_sheet_tab_width();
    assert!(
        tab_width >= 24.0 && tab_width <= 132.5,
        "tab width {tab_width}"
    );
    let (tabs_x, tabs_width) = (win.get_sheet_tabs_x(), win.get_sheet_tabs_width());
    assert!(
        tabs_x >= 0.0 && tabs_x + tabs_width <= width,
        "the tabs are in view"
    );
    assert!(
        tab_width <= tabs_width + 0.5,
        "a whole tab fits in the strip"
    );
    assert_eq!(win.get_sheet_tab_first(), 0);

    // Item 7: a long status text stays inside the bar, at most 40% of it.
    ctrl.state().lock().unwrap().viewport.selection = Some(jadawel_core::layout::SelectionRange {
        anchor_row: 0,
        anchor_col: 0,
        focus_row: 999,
        focus_col: 99,
    });
    ctrl.request_render(&win);
    assert!(
        win.get_status_text().as_str().contains("Count: 3"),
        "status was '{}'",
        win.get_status_text()
    );
    let (status_x, status_width) = (win.get_status_x(), win.get_status_width());
    assert!(status_width >= 1.0, "the status text is shown");
    assert!(
        status_width <= width * 0.4 + 0.5,
        "the status text is limited and elided: {status_width} px (rtl: {rtl})"
    );
    assert!(
        status_x >= 0.0 && status_x + status_width <= width,
        "the status text is inside the bar: ({status_x}, {status_width}) (rtl: {rtl})"
    );
    // It is at the end edge of the UI direction, the tabs at the start edge.
    let (tabs_x, tabs_width) = (win.get_sheet_tabs_x(), win.get_sheet_tabs_width());
    if rtl {
        assert!(
            status_x + status_width <= tabs_x + 0.5,
            "status left of the tabs"
        );
    } else {
        assert!(
            tabs_x + tabs_width <= status_x + 0.5,
            "tabs left of the status"
        );
    }
    let in_view = win.get_sheet_tabs_in_view();
    assert!(in_view >= 1 && in_view < SHEETS);
    assert!((bar_height - win.get_sheet_bar_height()).abs() < 0.01);

    // Item 4: Tab reaches the sheet bar after the grid: scroll back, the tabs (one
    // stop), scroll forward, and then Find again.
    win.invoke_focus_find();
    assert_eq!(focus(&win), FIND);
    for expected in TOOLBAR_AFTER_FIND {
        press(&win, Key::Tab);
        assert_eq!(focus(&win), expected, "Tab order (rtl: {rtl})");
    }
    for expected in [
        GRID,
        SHEET_SCROLL_BACK,
        SHEET_TABS,
        SHEET_SCROLL_FORWARD,
        FIND,
    ] {
        press(&win, Key::Tab);
        assert_eq!(
            focus(&win),
            expected,
            "Tab order after the toolbar (rtl: {rtl})"
        );
    }
    press_with_shift(&win, Key::Tab);
    assert_eq!(focus(&win), SHEET_SCROLL_FORWARD);
    press_with_shift(&win, Key::Tab);
    assert_eq!(focus(&win), SHEET_TABS);
    pump();

    // Arrow keys move along the tabs in the direction they point on screen; nothing is
    // switched until Enter or Space.
    let (forward, back): (SharedString, SharedString) = if rtl {
        (Key::LeftArrow.into(), Key::RightArrow.into())
    } else {
        (Key::RightArrow.into(), Key::LeftArrow.into())
    };
    assert_eq!(win.get_sheet_tab_cursor(), 0);
    // Round 7, item 1: the focus stays on the tab list, so its accessible value is what
    // tells a screen reader where the arrow keys are.
    // Round 8, item 2: the value is read from the tab list in the accessibility tree,
    // and it is the same text the window reports.
    let label = |win: &JadawelWindow| {
        let shown = win.get_sheet_tab_cursor_label().to_string();
        if let Some(value) = tab_list_value(win, rtl) {
            assert_eq!(value, shown);
            assert_the_cursor_tab_is_the_one_announced(win, &value);
        }
        shown
    };
    assert_eq!(label(&win), format!("Sheet 1 (1/{SHEETS})"));
    press(&win, back.clone());
    assert_eq!(
        win.get_sheet_tab_cursor(),
        0,
        "the first tab is the end of the line"
    );
    press(&win, forward.clone());
    assert_eq!(
        label(&win),
        format!("Sheet 2 (2/{SHEETS})"),
        "after one arrow (rtl: {rtl})"
    );
    press(&win, forward.clone());
    assert_eq!(
        win.get_sheet_tab_cursor(),
        2,
        "two tabs forward (rtl: {rtl})"
    );
    assert_eq!(
        label(&win),
        format!("Sheet 3 (3/{SHEETS})"),
        "after two (rtl: {rtl})"
    );
    press(&win, back.clone());
    assert_eq!(
        label(&win),
        format!("Sheet 2 (2/{SHEETS})"),
        "one back (rtl: {rtl})"
    );
    press(&win, forward.clone());
    assert_eq!(label(&win), format!("Sheet 3 (3/{SHEETS})"));
    assert_eq!(
        active(&ctrl),
        0,
        "moving along the tabs does not switch sheets"
    );
    press(&win, Key::Return);
    assert_eq!(
        active(&ctrl),
        2,
        "Enter shows the sheet of the tab (rtl: {rtl})"
    );
    assert_eq!(win.get_active_sheet(), 2);
    assert_eq!(focus(&win), SHEET_TABS, "the focus stays on the tabs");
    press(&win, back.clone());
    assert_eq!(win.get_sheet_tab_cursor(), 1);
    press(&win, " ");
    assert_eq!(
        active(&ctrl),
        1,
        "Space shows the sheet of the tab (rtl: {rtl})"
    );
    pump();
    assert_eq!(win.get_sheet_tab_cursor(), 1);

    // End goes to the last tab and scrolls it into view; Home comes back.
    press(&win, Key::End);
    assert_eq!(win.get_sheet_tab_cursor(), SHEETS - 1);
    assert_eq!(
        label(&win),
        format!("Sheet {SHEETS} ({SHEETS}/{SHEETS})"),
        "after End"
    );
    let first = win.get_sheet_tab_first();
    assert!(
        first > 0 && first + win.get_sheet_tabs_in_view() == SHEETS,
        "the last tab was scrolled into view: first {first} (rtl: {rtl})"
    );
    press(&win, forward.clone());
    assert_eq!(
        win.get_sheet_tab_cursor(),
        SHEETS - 1,
        "the last tab is the end"
    );
    press(&win, Key::Return);
    assert_eq!(active(&ctrl), SHEETS - 1);
    press(&win, Key::Home);
    assert_eq!(win.get_sheet_tab_cursor(), 0);
    assert_eq!(
        label(&win),
        format!("Sheet 1 (1/{SHEETS})"),
        "after Home (rtl: {rtl})"
    );
    assert_eq!(
        win.get_sheet_tab_first(),
        0,
        "the first tab was scrolled into view"
    );
    press(&win, Key::Return);
    assert_eq!(active(&ctrl), 0);
    pump();

    // Ctrl+PageDown / Ctrl+PageUp switch sheets, on the tabs and in the grid, and stop
    // at the first and last sheet. Without Ctrl they still page through the grid.
    press_with_control(&win, Key::PageDown);
    assert_eq!(active(&ctrl), 1, "Ctrl+PageDown on the tabs (rtl: {rtl})");
    pump();
    assert_eq!(
        win.get_sheet_tab_cursor(),
        1,
        "the tab cursor follows the sheet"
    );
    win.invoke_focus_grid();
    assert_eq!(focus(&win), GRID);
    press_with_control(&win, Key::PageDown);
    assert_eq!(active(&ctrl), 2, "Ctrl+PageDown in the grid (rtl: {rtl})");
    assert_eq!(win.get_active_sheet(), 2);
    press(&win, Key::PageDown);
    assert_eq!(active(&ctrl), 2, "PageDown alone does not switch sheets");
    press_with_control(&win, Key::PageUp);
    assert_eq!(active(&ctrl), 1, "Ctrl+PageUp in the grid (rtl: {rtl})");
    press_with_control(&win, Key::PageUp);
    assert_eq!(active(&ctrl), 0);
    press_with_control(&win, Key::PageUp);
    assert_eq!(active(&ctrl), 0, "the first sheet is the end");
    assert_eq!(focus(&win), GRID, "the focus stays in the grid");
    pump();
    assert_eq!(win.get_sheet_tab_first(), 0);

    // With the pointer: the forward button scrolls a screenful at a time until the last
    // sheet is in view, so every sheet can be reached; a click on a tab shows its sheet.
    let in_view = win.get_sheet_tabs_in_view();
    assert!(win.get_sheet_tabs_overflow() && in_view >= 1 && in_view < SHEETS);
    let tab_width = win.get_sheet_tab_width();
    let (tabs_x, tabs_width) = (win.get_sheet_tabs_x(), win.get_sheet_tabs_width());
    let button = win.get_sheet_scroll_button_width();
    let row_y = win.get_sheet_bar_y() + win.get_sheet_bar_height() / 2.0;
    let (back_x, forward_x) = (
        win.get_sheet_scroll_back_x(),
        win.get_sheet_scroll_forward_x(),
    );
    assert!(
        back_x >= 0.0 && back_x + button <= width,
        "scroll back is in view"
    );
    assert!(
        forward_x >= 0.0 && forward_x + button <= width,
        "scroll forward is in view"
    );
    if rtl {
        assert!(forward_x + button <= tabs_x + 0.5 && tabs_x + tabs_width <= back_x + 0.5);
    } else {
        assert!(back_x + button <= tabs_x + 0.5 && tabs_x + tabs_width <= forward_x + 0.5);
    }
    // The centre of the first tab in view: at the start edge of the UI direction.
    let first_tab_x = if rtl {
        tabs_x + tabs_width - tab_width / 2.0
    } else {
        tabs_x + tab_width / 2.0
    };
    click(&win, forward_x + button / 2.0, row_y);
    let first = win.get_sheet_tab_first();
    assert_eq!(
        first,
        in_view.min(SHEETS - in_view),
        "one screenful forward (rtl: {rtl})"
    );
    click(&win, first_tab_x, row_y);
    assert_eq!(
        active(&ctrl),
        first,
        "a click shows the first tab in view (rtl: {rtl})"
    );
    pump();
    assert_eq!(
        win.get_sheet_tab_first(),
        first,
        "the tab was in view already"
    );
    let mut clicks = 0;
    while win.get_sheet_tab_first() + in_view < SHEETS {
        click(&win, forward_x + button / 2.0, row_y);
        clicks += 1;
        assert!(
            clicks <= SHEETS,
            "the forward button never reaches the last sheet"
        );
    }
    let last_tab_x = if rtl {
        first_tab_x - (in_view - 1) as f32 * win.get_sheet_tab_pitch()
    } else {
        first_tab_x + (in_view - 1) as f32 * win.get_sheet_tab_pitch()
    };
    click(&win, last_tab_x, row_y);
    assert_eq!(
        active(&ctrl),
        SHEETS - 1,
        "the last sheet can be reached (rtl: {rtl})"
    );
    pump();
    click(&win, back_x + button / 2.0, row_y);
    assert_eq!(
        win.get_sheet_tab_first(),
        (SHEETS - 2 * in_view).max(0),
        "one screenful back (rtl: {rtl})"
    );
    assert!((win.get_sheet_bar_height() - 34.0).abs() < 0.5);
    assert!(win.get_grid_height() >= 300.0);
    pump();

    // Round 7, item 3: the tab cursor is never on a tab that is clipped away.
    let in_view_now = |win: &JadawelWindow, tab: i32| {
        let first = win.get_sheet_tab_first();
        tab >= first && tab < first + win.get_sheet_tabs_in_view()
    };
    win.invoke_focus_grid();
    press(&win, Key::Tab);
    press(&win, Key::Tab);
    assert_eq!(focus(&win), SHEET_TABS);
    pump();
    press(&win, Key::Home);
    press(&win, Key::Return);
    assert_eq!(active(&ctrl), 0);
    assert_eq!(win.get_sheet_tab_first(), 0);
    pump();
    // The strip is scrolled with the forward button, from the keyboard, and the tabs
    // are entered again: the cursor was on sheet 1, which is no longer in view.
    press(&win, Key::Tab);
    assert_eq!(focus(&win), SHEET_SCROLL_FORWARD);
    press(&win, " ");
    let first = win.get_sheet_tab_first();
    assert!(first > 0, "Space on the forward button scrolls the strip");
    assert!(!in_view_now(&win, 0));
    press_with_shift(&win, Key::Tab);
    assert_eq!(focus(&win), SHEET_TABS);
    // Enter at once, before the event loop turns: it shows a sheet whose tab is in
    // view (it used to show sheet 1, which the user could not see).
    press(&win, Key::Return);
    let shown = active(&ctrl);
    assert_eq!(
        win.get_sheet_tab_first(),
        first,
        "entering the tabs does not scroll them"
    );
    assert!(
        shown != 0 && in_view_now(&win, shown),
        "Enter showed sheet {shown}, the strip starts at {first} (rtl: {rtl})"
    );
    pump();
    assert_eq!(win.get_sheet_tab_cursor(), shown);
    // The same after End and leaving the strip: the cursor goes back to the sheet on
    // screen, whose tab is clipped by then, and re-entering moves it into view.
    press(&win, Key::End);
    assert!(
        !in_view_now(&win, shown),
        "End scrolled the tab of the shown sheet away"
    );
    press(&win, Key::Tab);
    assert_eq!(focus(&win), SHEET_SCROLL_FORWARD);
    pump();
    assert_eq!(
        win.get_sheet_tab_cursor(),
        shown,
        "leaving puts the cursor on the shown sheet"
    );
    press_with_shift(&win, Key::Tab);
    assert_eq!(focus(&win), SHEET_TABS);
    pump();
    let cursor = win.get_sheet_tab_cursor();
    assert!(
        in_view_now(&win, cursor),
        "the cursor ({cursor}) is on a tab in view after re-entering (rtl: {rtl})"
    );
    assert_eq!(
        label(&win),
        format!("Sheet {} ({}/{SHEETS})", cursor + 1, cursor + 1),
        "and the tab list says so"
    );

    // Resize: at a wider size the last tab in view is made the shown sheet; narrowing
    // the window keeps that tab in view (it used to be left clipped).
    win.invoke_focus_grid();
    win.window().set_size(LogicalSize::new(1_000.0, height));
    pump();
    settle_items(&win);
    win.invoke_select_sheet(0);
    pump();
    assert_eq!(win.get_sheet_tab_first(), 0);
    let wide = win.get_sheet_tabs_in_view();
    assert!(wide >= 3, "{wide} tabs fit at 1000 px");
    win.invoke_select_sheet(wide - 1);
    pump();
    assert_eq!(active(&ctrl), wide - 1);
    assert_eq!(win.get_sheet_tab_first(), 0, "it was in view already");
    win.window().set_size(LogicalSize::new(width, height));
    pump();
    settle_items(&win);
    let narrow = win.get_sheet_tabs_in_view();
    assert!(
        narrow < wide,
        "fewer tabs fit at {width} px: {narrow} of {wide}"
    );
    assert!(
        in_view_now(&win, wide - 1),
        "the tab of the shown sheet stays in view when the window narrows: first {}, {narrow} in view (rtl: {rtl})",
        win.get_sheet_tab_first()
    );
    pump();

    // Round 8, item 4: a longer status text leaves room for fewer tabs. That is not a
    // reason to undo the user's scrolling: the strip only moves if the tab of the shown
    // sheet was in view and would be clipped.
    let long_status = |ctrl: &JadawelController, win: &JadawelWindow| {
        ctrl.state().lock().unwrap().viewport.selection =
            Some(jadawel_core::layout::SelectionRange {
                anchor_row: 0,
                anchor_col: 0,
                focus_row: 999,
                focus_col: 99,
            });
        ctrl.request_render(win);
        assert!(win.get_status_text().as_str().contains("Count: 3"));
        pump();
    };
    // Sheet 1 shown with the short status text, strip at the start.
    let first_sheet_at_the_start = |win: &JadawelWindow| {
        win.invoke_select_sheet(1);
        pump();
        win.invoke_select_sheet(0);
        pump();
        assert_eq!(win.get_sheet_tab_first(), 0);
    };
    win.window().set_size(LogicalSize::new(1_000.0, height));
    pump();
    settle_items(&win);
    first_sheet_at_the_start(&win);
    let wide = win.get_sheet_tabs_in_view();
    assert!(wide >= 3 && 2 * wide <= SHEETS);
    // The user scrolls one screenful forward: sheet 1 is not in view any more.
    click(
        &win,
        win.get_sheet_scroll_forward_x() + win.get_sheet_scroll_button_width() / 2.0,
        win.get_sheet_bar_y() + win.get_sheet_bar_height() / 2.0,
    );
    assert_eq!(win.get_sheet_tab_first(), wide);
    pump();
    long_status(&ctrl, &win);
    let fewer = win.get_sheet_tabs_in_view();
    assert!(
        fewer < wide,
        "the longer status text leaves fewer tabs: {fewer} of {wide}"
    );
    assert_eq!(
        win.get_sheet_tab_first(),
        wide,
        "a status change must not undo the user's scrolling (rtl: {rtl})"
    );
    // The tab of the shown sheet is the last one in view, and the status text grows:
    // now the strip moves, by just enough to keep that tab in view.
    first_sheet_at_the_start(&win);
    assert_eq!(win.get_sheet_tabs_in_view(), wide);
    win.invoke_select_sheet(wide - 1);
    pump();
    assert_eq!(win.get_sheet_tab_first(), 0);
    long_status(&ctrl, &win);
    let fewer = win.get_sheet_tabs_in_view();
    assert!(fewer < wide);
    assert_eq!(
        win.get_sheet_tab_first(),
        wide - fewer,
        "the tab of the shown sheet is kept in view (rtl: {rtl})"
    );
    assert!(in_view_now(&win, wide - 1));
    pump();
}

/// Round 8, item 1: all tabs come to fit while a scroll button is the focus item of an
/// inactive window. When the window is active again the focus is on the tabs, and the
/// button is not back on screen (it used to be drawn over the first tab, with the focus).
fn a_scroll_button_hidden_while_the_window_is_inactive_stays_hidden(rtl: bool) {
    let (back_label, forward_label) = if rtl {
        (
            "تمرير تبويبات الأوراق إلى البداية",
            "تمرير تبويبات الأوراق إلى النهاية",
        )
    } else {
        ("Scroll sheet tabs back", "Scroll sheet tabs forward")
    };
    for (button, tabs_to_it, pointer_moves) in [
        (SHEET_SCROLL_BACK, 1, false),
        (SHEET_SCROLL_FORWARD, 3, false),
        (SHEET_SCROLL_BACK, 1, true),
        (SHEET_SCROLL_FORWARD, 3, true),
    ] {
        let mut sheets = Vec::new();
        for i in 0..4 {
            let mut sheet = Sheet::new(format!("Sheet {}", i + 1).as_str());
            sheet.set_cell(0, 0, number_cell(1.0));
            sheets.push(sheet);
        }
        let (_ctrl, win) = open_sized(workbook(sheets), 480.0, 600.0);
        if rtl {
            win.invoke_toggle_ui_rtl();
            pump();
        }
        settle_items(&win);
        assert!(win.get_sheet_tabs_overflow());
        // The labels are right: both buttons are found while they are shown.
        if accessibility_tree_is_readable() {
            assert_eq!(elements_labelled(&win, back_label), Some(1));
            assert_eq!(elements_labelled(&win, forward_label), Some(1));
        }

        win.invoke_focus_grid();
        for _ in 0..tabs_to_it {
            press(&win, Key::Tab);
        }
        assert_eq!(win.get_focused_control(), button);
        pump();

        win.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(false));
        pump();
        win.window().set_size(LogicalSize::new(1_400.0, 600.0));
        pump();
        assert!(!win.get_sheet_tabs_overflow(), "four tabs fit at 1400 px");
        if pointer_moves {
            // Round 10: an inactive window still gets pointer input, and pointer
            // input makes the window drop the focus of the button, which has no size
            // now. Nothing had the focus after that, and keys went nowhere.
            win.window().dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(10.0, 10.0),
            });
            pump();
        }
        win.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        pump();

        assert_eq!(
            win.get_focused_control(),
            SHEET_TABS,
            "the focus of the hidden button {button} is on the tabs (pointer moved: {pointer_moves}, rtl: {rtl})"
        );
        if accessibility_tree_is_readable() {
            assert_eq!(
                elements_labelled(&win, back_label),
                Some(0),
                "scroll back is not shown"
            );
            assert_eq!(
                elements_labelled(&win, forward_label),
                Some(0),
                "scroll forward is not shown"
            );
            assert_eq!(elements_labelled(&win, tab_list_label(rtl)), Some(1));
        }
        // The keyboard works: the arrow key reaches the tabs.
        let forward: SharedString = if rtl {
            Key::LeftArrow.into()
        } else {
            Key::RightArrow.into()
        };
        assert_eq!(win.get_sheet_tab_cursor(), 0);
        press(&win, forward);
        assert_eq!(win.get_sheet_tab_cursor(), 1);
        assert_eq!(win.get_sheet_tab_cursor_label().as_str(), "Sheet 2 (2/4)");
        if let Some(value) = tab_list_value(&win, rtl) {
            assert_eq!(value, "Sheet 2 (2/4)");
            assert_the_cursor_tab_is_the_one_announced(&win, &value);
        }
        pump();
    }
}

/// Round 7, items 4 and 8. Item 8: a click on a sheet tab while nothing of the viewer
/// has the keyboard gives it to the grid. Item 4: the scroll buttons go away when all
/// tabs fit; if one of them had the focus, the tabs get it, and keys keep working.
fn a_scroll_button_that_goes_away_hands_the_focus_to_the_tabs(rtl: bool) {
    let mut sheets = Vec::new();
    for i in 0..4 {
        let mut sheet = Sheet::new(format!("Sheet {}", i + 1).as_str());
        sheet.set_cell(0, 0, number_cell(1.0));
        sheets.push(sheet);
    }
    let (ctrl, win) = open_sized(workbook(sheets), 480.0, 600.0);
    if rtl {
        win.invoke_toggle_ui_rtl();
        pump();
    }
    settle_items(&win);
    let focus = |win: &JadawelWindow| win.get_focused_control();
    let active = |ctrl: &JadawelController| ctrl.state().lock().unwrap().active_sheet as i32;
    assert!(
        win.get_sheet_tabs_overflow(),
        "four tabs do not fit at 480 px"
    );

    // Item 8.
    assert_eq!(
        focus(&win),
        NO_CONTROL,
        "nothing has the focus in a new window"
    );
    let (tabs_x, tabs_width) = (win.get_sheet_tabs_x(), win.get_sheet_tabs_width());
    let tab_width = win.get_sheet_tab_width();
    let first_tab_x = if rtl {
        tabs_x + tabs_width - tab_width / 2.0
    } else {
        tabs_x + tab_width / 2.0
    };
    click(
        &win,
        first_tab_x,
        win.get_sheet_bar_y() + win.get_sheet_bar_height() / 2.0,
    );
    assert_eq!(
        focus(&win),
        GRID,
        "the click on a tab gave the keyboard to the grid"
    );
    press_with_control(&win, Key::PageDown);
    assert_eq!(
        active(&ctrl),
        1,
        "and Ctrl+PageDown works right after it (rtl: {rtl})"
    );
    pump();

    // Item 4.
    press(&win, Key::Tab);
    assert_eq!(focus(&win), SHEET_SCROLL_BACK);
    press(&win, Key::Tab);
    assert_eq!(focus(&win), SHEET_TABS);
    press(&win, Key::Tab);
    assert_eq!(focus(&win), SHEET_SCROLL_FORWARD);
    win.window().set_size(LogicalSize::new(1_400.0, 600.0));
    pump();
    settle_items(&win);
    assert!(!win.get_sheet_tabs_overflow(), "four tabs fit at 1400 px");
    assert_eq!(
        focus(&win),
        SHEET_TABS,
        "the focus of the scroll button that went away is on the tabs (rtl: {rtl})"
    );
    // The next key is not swallowed.
    let forward: SharedString = if rtl {
        Key::LeftArrow.into()
    } else {
        Key::RightArrow.into()
    };
    assert_eq!(win.get_sheet_tab_cursor(), 1);
    press(&win, forward);
    assert_eq!(
        win.get_sheet_tab_cursor(),
        2,
        "the arrow key reached the tabs (rtl: {rtl})"
    );
    press(&win, Key::Return);
    assert_eq!(active(&ctrl), 2);
    // Without scroll buttons Tab goes from the tabs straight to Find.
    press(&win, Key::Tab);
    assert_eq!(focus(&win), FIND);
    pump();
}

/// Round 7, item 7: Ctrl+PageDown / Ctrl+PageUp while typing in Find, with a query
/// entered. The sheet changes, the focus stays in Find, and the query is searched again
/// on the new sheet.
fn sheets_switch_from_find_and_the_search_restarts() {
    let mut first = Sheet::new("First");
    for r in 0..2u32 {
        first.set_cell(r, 0, text_cell("needle"));
    }
    let mut second = Sheet::new("Second");
    for r in 0..3u32 {
        second.set_cell(r, 2, text_cell("needle"));
    }
    let (ctrl, win) = open(workbook(vec![first, second]));
    settle_items(&win);
    let active = |ctrl: &JadawelController| ctrl.state().lock().unwrap().active_sheet as i32;

    win.invoke_focus_find();
    assert_eq!(win.get_focused_control(), FIND);
    win.invoke_find_changed("needle".into());
    assert!(ctrl.wait_for_find(PATIENCE));
    pump_until("the matches of the first sheet", || status(&win) == "1 / 2");
    assert_eq!(matches(&ctrl), vec![(0, 0), (1, 0)]);

    press_with_control(&win, Key::PageDown);
    assert_eq!(
        active(&ctrl),
        1,
        "Ctrl+PageDown in Find shows the next sheet"
    );
    assert_eq!(win.get_active_sheet(), 1);
    assert_eq!(win.get_focused_control(), FIND, "the focus stays in Find");
    assert!(ctrl.wait_for_find(PATIENCE));
    pump_until("the matches of the second sheet", || {
        status(&win) == "1 / 3"
    });
    assert_eq!(
        matches(&ctrl),
        vec![(0, 2), (1, 2), (2, 2)],
        "the query was searched again on the new sheet"
    );
    assert!(win.get_find_has_focus());

    press_with_control(&win, Key::PageUp);
    assert_eq!(
        active(&ctrl),
        0,
        "Ctrl+PageUp in Find shows the previous sheet"
    );
    assert_eq!(win.get_focused_control(), FIND);
    assert!(ctrl.wait_for_find(PATIENCE));
    pump_until("the matches of the first sheet again", || {
        status(&win) == "1 / 2"
    });
    assert_eq!(matches(&ctrl), vec![(0, 0), (1, 0)]);
    assert!(win.get_find_has_focus());
    pump();
}

/// Round 7, items 2 and 5: the viewer embedded next to a focusable widget of the host.
/// Closing About returns the focus to the viewer only when the dialog has it; a widget
/// of the host that took it keeps it, also when it took it in the same turn of the
/// event loop in which the host closed the dialog (that used to give the focus to Find).
/// And the hidden dialog never ends up holding the focus.
fn closing_about_never_takes_the_focus_from_the_host(rtl: bool) {
    use embedding::EmbedHost;

    let host = EmbedHost::new().expect("create EmbedHost");
    host.window().set_size(LogicalSize::new(900.0, 600.0));
    host.set_ui_rtl(rtl);
    pump();
    let key = |host: &EmbedHost, text: &str| {
        let text: SharedString = text.into();
        host.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        host.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    };

    // The dialog has the focus and the host closes it: the focus goes back to Find.
    host.invoke_focus_find();
    assert_eq!(host.get_focused_control(), FIND);
    host.set_show_about(true);
    pump();
    assert!(host.get_about_dialog_has_focus());
    host.set_show_about(false);
    pump();
    assert!(!host.get_about_dialog_has_focus());
    assert_eq!(
        host.get_focused_control(),
        FIND,
        "the dialog had the focus: it is returned"
    );

    // The host focuses its own widget and closes the dialog in the same turn.
    host.invoke_open_about();
    pump();
    assert!(host.get_about_dialog_has_focus());
    host.invoke_focus_host();
    assert!(host.get_host_has_focus());
    host.set_show_about(false);
    pump();
    assert!(!host.get_show_about());
    assert!(
        host.get_host_has_focus(),
        "closing About took the focus from the host's own widget (rtl: {rtl})"
    );
    assert_eq!(
        host.get_focused_control(),
        NO_CONTROL,
        "and gave it to the viewer"
    );
    assert!(!host.get_about_dialog_has_focus());
    let keys = host.get_host_keys();
    key(&host, "h");
    assert_eq!(
        host.get_host_keys(),
        keys + 1,
        "the host's widget gets the keys"
    );

    // The same with a turn of the event loop between the two, and with `close-about`.
    host.invoke_focus_find();
    host.invoke_open_about();
    pump();
    host.invoke_focus_host();
    pump();
    assert!(
        host.get_host_has_focus(),
        "the dialog only takes the focus back from the viewer"
    );
    host.set_show_about(false);
    pump();
    assert!(host.get_host_has_focus());
    assert_eq!(host.get_focused_control(), NO_CONTROL);
    host.invoke_focus_find();
    host.invoke_open_about();
    pump();
    host.invoke_focus_host();
    host.invoke_close_about();
    assert!(
        host.get_host_has_focus(),
        "`close-about` leaves the focus with the host too"
    );
    pump();
    assert!(host.get_host_has_focus());

    // Round 8, item 3: `open-about()`, and before the event loop turns the host focuses
    // its own widget and leaves the dialog open. The opening that is still on its way
    // through the event loop must not take the focus back from the host.
    host.invoke_focus_find();
    assert_eq!(host.get_focused_control(), FIND);
    host.invoke_open_about();
    assert!(host.get_about_dialog_has_focus());
    host.invoke_focus_host();
    assert!(host.get_host_has_focus());
    pump();
    assert!(host.get_show_about(), "the dialog stays open");
    assert!(
        host.get_host_has_focus(),
        "the pending opening took the focus back from the host (rtl: {rtl})"
    );
    assert!(!host.get_about_dialog_has_focus());
    let keys = host.get_host_keys();
    key(&host, "h");
    assert_eq!(host.get_host_keys(), keys + 1);
    // A control of the viewer that takes the focus still loses it to the dialog.
    host.invoke_focus_find();
    pump();
    assert!(
        host.get_about_dialog_has_focus(),
        "the dialog is modal for the viewer"
    );
    host.invoke_close_about();
    assert_eq!(host.get_focused_control(), FIND);
    pump();

    // Item 5: closed through the property while the window is inactive. When the
    // window is active again the hidden dialog must not hold the focus.
    host.invoke_focus_find();
    host.invoke_open_about();
    pump();
    assert!(host.get_about_dialog_has_focus());
    host.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(false));
    pump();
    host.set_show_about(false);
    pump();
    // Round 10: pointer input over the inactive window makes it drop the focus of the
    // Close button, which has no size any more. The focus still comes back to Find.
    host.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(10.0, 10.0),
    });
    pump();
    host.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    pump();
    assert!(!host.get_show_about());
    assert!(
        !host.get_about_dialog_has_focus(),
        "the hidden dialog holds the focus after the window is active again (rtl: {rtl})"
    );
    // Round 8: and it went back to Find, where it came from, by itself.
    assert_eq!(
        host.get_focused_control(),
        FIND,
        "the focus is back in Find once the window is active again (rtl: {rtl})"
    );
    assert!(!host.get_host_has_focus());
    // No key is swallowed by it: the host's widget can be focused and typed in.
    host.invoke_focus_host();
    let keys = host.get_host_keys();
    key(&host, "h");
    assert_eq!(host.get_host_keys(), keys + 1);
    pump();

    // Round 9, item 1: the window is inactive and About is its focus item. The host
    // closes the dialog and focuses its own widget at once, with no turn of the event
    // loop in between. Only the host's widget has the focus afterwards (Find used to
    // be focused from inside the focus notification and went on reporting the focus).
    for through_the_property in [false, true] {
        host.invoke_focus_find();
        host.invoke_open_about();
        pump();
        assert!(host.get_about_dialog_has_focus());
        host.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(false));
        pump();
        if through_the_property {
            host.set_show_about(false);
        } else {
            host.invoke_close_about();
        }
        host.invoke_focus_host();
        assert_eq!(
            host.get_focused_control(),
            NO_CONTROL,
            "no control of the viewer reports the focus (property: {through_the_property}, rtl: {rtl})"
        );
        assert!(!host.get_about_dialog_has_focus());
        pump();
        host.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        pump();
        assert!(!host.get_show_about());
        assert!(
            host.get_host_has_focus(),
            "the host's widget has the focus (property: {through_the_property}, rtl: {rtl})"
        );
        assert_eq!(
            host.get_focused_control(),
            NO_CONTROL,
            "and it is the only one (property: {through_the_property}, rtl: {rtl})"
        );
        assert!(!host.get_about_dialog_has_focus());
        let keys = host.get_host_keys();
        key(&host, "h");
        assert_eq!(
            host.get_host_keys(),
            keys + 1,
            "the keys reach the host's widget"
        );
        pump();
    }
}

/// Round 9, item 1, for the scroll buttons of the sheet bar: all tabs come to fit while
/// a scroll button is the focus item of an inactive window, and the host focuses its own
/// widget in the same turn. The host's widget is the only one with the focus (the tab
/// list used to be focused from inside the focus notification and kept reporting it).
fn the_host_keeps_the_focus_it_takes_from_a_hidden_scroll_button(rtl: bool) {
    use embedding::{EmbedHost, SheetTabItem};

    for button in [SHEET_SCROLL_BACK, SHEET_SCROLL_FORWARD] {
        let host = EmbedHost::new().expect("create EmbedHost");
        host.window().set_size(LogicalSize::new(480.0, 600.0));
        host.set_ui_rtl(rtl);
        let tabs: Vec<SheetTabItem> = (0..4)
            .map(|i| SheetTabItem {
                name: format!("Sheet {}", i + 1).into(),
                rtl: false,
                active: i == 0,
            })
            .collect();
        host.set_sheet_tabs(slint::ModelRc::new(slint::VecModel::from(tabs)));
        pump();
        let key = |host: &EmbedHost, text: SharedString| {
            host.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            host.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };
        assert!(
            host.get_sheet_tabs_overflow(),
            "four tabs do not fit at 480 px"
        );

        // Tab to the scroll button.
        let mut presses = 0;
        while host.get_focused_control() != button {
            key(&host, Key::Tab.into());
            presses += 1;
            assert!(
                presses <= 40,
                "Tab never reaches scroll button {button} (rtl: {rtl})"
            );
        }
        pump();

        host.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(false));
        pump();
        host.window().set_size(LogicalSize::new(1_400.0, 600.0));
        host.invoke_focus_host();
        pump();
        assert!(!host.get_sheet_tabs_overflow(), "four tabs fit at 1400 px");
        host.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        pump();

        assert!(
            host.get_host_has_focus(),
            "the host's widget has the focus (button {button}, rtl: {rtl})"
        );
        assert_eq!(
            host.get_focused_control(),
            NO_CONTROL,
            "no control of the viewer reports the focus (button {button}, rtl: {rtl})"
        );
        let keys = host.get_host_keys();
        key(&host, "h".into());
        assert_eq!(
            host.get_host_keys(),
            keys + 1,
            "the keys reach the host's widget"
        );
        pump();
    }
}

/// Round 9, item 4: the title limit of an embedded viewer. A host that passes its width
/// gets the 140 px limit at 480 px; one that does not gets the 320 px limit, and the
/// toolbar still wraps without clipping anything.
///
/// This is about the embedding host of this file. What guards `JadawelWindow`'s own
/// `init` / `changed width` assignment is the 140 px assertion at 480 px in
/// `the_toolbar_mirrors_as_a_whole_and_keeps_its_controls_in_view` (round 6).
fn the_embedded_title_limit_follows_the_available_width(rtl: bool) {
    use embedding::EmbedHost;

    let width = 480.0f32;
    let host = EmbedHost::new().expect("create EmbedHost");
    host.window().set_size(LogicalSize::new(width, 600.0));
    host.set_ui_rtl(rtl);
    host.set_workbook_title(
        "A very long workbook title that goes on and on "
            .repeat(8)
            .into(),
    );
    let title = |host: &EmbedHost| {
        let x = host.get_toolbar_title_x();
        (x, x + host.get_toolbar_title_width())
    };

    host.set_pass_width(true);
    pump();
    let narrow = title(&host);
    assert!(
        narrow.1 - narrow.0 >= 1.0 && narrow.1 - narrow.0 <= 140.5,
        "with the host's width passed the title is limited to 140 px: {narrow:?} (rtl: {rtl})"
    );
    assert!(
        narrow.0 >= 0.0 && narrow.1 <= width,
        "the title is in view: {narrow:?}"
    );
    assert!(
        host.get_toolbar_controls_in_view(),
        "nothing is clipped (rtl: {rtl})"
    );

    // The default: no width passed. The wide limit applies; the toolbar wraps, and
    // nothing is clipped.
    host.set_pass_width(false);
    pump();
    let wide = title(&host);
    assert!(
        wide.1 - wide.0 > 140.5 && wide.1 - wide.0 <= 320.5,
        "without a width the title is limited to 320 px: {wide:?} (rtl: {rtl})"
    );
    assert!(
        wide.0 >= 0.0 && wide.1 <= width,
        "the title is in view: {wide:?} (rtl: {rtl})"
    );
    assert!(
        host.get_toolbar_height() > 42.0 + 20.0,
        "the toolbar wraps onto more rows: {} px",
        host.get_toolbar_height()
    );
    assert!(
        host.get_toolbar_controls_in_view(),
        "nothing is clipped (rtl: {rtl})"
    );
    pump();
}

/// Round 10, P1: Find has the focus, About is opened and settles. Then the window is
/// deactivated, `close-about()` is called and the window is activated again, with no
/// turn of the event loop between the three. The closed dialog used to keep the focus:
/// invisible, swallowing Tab, still announced as "Close". The focus must be in Find, and
/// typing must arrive there. Also with pointer input over the window while it is
/// inactive, with a turn of the event loop between the steps, and closed by the property.
fn about_closed_while_the_window_is_inactive_gives_the_keyboard_back(rtl: bool) {
    for (pumps, pointer_moves, through_the_property) in [
        (false, false, false),
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
        (true, true, true),
    ] {
        let what = format!(
            "pumps: {pumps}, pointer moved: {pointer_moves}, property: {through_the_property}, rtl: {rtl}"
        );
        let mut sheet = Sheet::new("S");
        sheet.set_cell(0, 0, text_cell("x"));
        let (ctrl, win) = open(workbook(vec![sheet]));
        if rtl {
            win.invoke_toggle_ui_rtl();
            pump();
        }
        settle_items(&win);
        let turn = || {
            if pumps {
                pump();
            }
        };

        win.invoke_focus_find();
        assert_eq!(win.get_focused_control(), FIND);
        win.invoke_open_about();
        settle_items(&win);
        assert!(win.get_about_dialog_has_focus(), "{what}");

        win.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(false));
        turn();
        if through_the_property {
            win.set_show_about(false);
        } else {
            win.invoke_close_about();
        }
        turn();
        if pointer_moves {
            win.window().dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(10.0, 10.0),
            });
            turn();
        }
        win.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        pump();

        assert!(!win.get_show_about(), "{what}");
        assert!(
            !win.get_about_dialog_has_focus(),
            "the closed dialog holds the focus ({what})"
        );
        assert_eq!(
            win.get_focused_control(),
            FIND,
            "the focus is back in Find ({what})"
        );
        assert!(win.get_find_has_focus(), "{what}");
        // Typing arrives in Find, and Tab leaves it for the next control.
        press(&win, "q");
        assert_eq!(
            win.get_find_query().as_str(),
            "q",
            "typing reaches Find ({what})"
        );
        assert_eq!(
            ctrl.state().lock().unwrap().find_query.as_str(),
            "q",
            "and the viewer searches for it ({what})"
        );
        press(&win, Key::Tab);
        assert_eq!(
            win.get_focused_control(),
            PREVIOUS_MATCH,
            "Tab is not swallowed ({what})"
        );
        pump();
    }
}

/// Four sheets in a 480 x 600 window: the sheet tabs overflow, so the scroll buttons are
/// shown; at 1400 px they all fit.
fn open_four_sheets(rtl: bool) -> (JadawelController, JadawelWindow) {
    let mut sheets = Vec::new();
    for i in 0..4 {
        let mut sheet = Sheet::new(format!("Sheet {}", i + 1).as_str());
        sheet.set_cell(0, 0, number_cell(1.0));
        sheet.set_cell(3, 0, number_cell(2.0));
        sheets.push(sheet);
    }
    let (ctrl, win) = open_sized(workbook(sheets), 480.0, 600.0);
    if rtl {
        win.invoke_toggle_ui_rtl();
        pump();
    }
    settle_items(&win);
    assert!(
        win.get_sheet_tabs_overflow(),
        "four tabs do not fit at 480 px"
    );
    (ctrl, win)
}

/// A pointer move at `(10, 10)`, with no turn of the event loop after it.
fn move_pointer(window: &slint::Window) {
    window.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(10.0, 10.0),
    });
}

/// Round 11. A control that has the focus is hidden (the tabs come to fit, About is
/// closed through the property) and pointer input arrives before the event loop turns.
/// The window drops the focus of what it cannot see, in an ACTIVE window too, and the
/// focus must still end up where it belongs (item 1) - unless the host focused one of
/// the viewer's controls meanwhile, which then keeps it (item 2) - and never on nothing,
/// also when the control is back by the time the viewer looks (item 3).
fn the_focus_survives_pointer_input_right_after_a_control_is_hidden(rtl: bool) {
    let forward_key = || -> SharedString {
        if rtl {
            Key::LeftArrow.into()
        } else {
            Key::RightArrow.into()
        }
    };

    for (button, tabs_to_it) in [(SHEET_SCROLL_BACK, 1), (SHEET_SCROLL_FORWARD, 3)] {
        let focus_the_button = |win: &JadawelWindow| {
            win.invoke_focus_grid();
            for _ in 0..tabs_to_it {
                press(win, Key::Tab);
            }
            assert_eq!(win.get_focused_control(), button);
            pump();
        };

        // Item 1: active window, the tabs come to fit, pointer input at once.
        let (_ctrl, win) = open_four_sheets(rtl);
        focus_the_button(&win);
        win.window().set_size(LogicalSize::new(1_400.0, 600.0));
        move_pointer(win.window());
        pump();
        assert!(!win.get_sheet_tabs_overflow());
        assert_eq!(
            win.get_focused_control(),
            SHEET_TABS,
            "active window: the focus of button {button} went to the tabs (rtl: {rtl})"
        );
        assert_eq!(win.get_sheet_tab_cursor(), 0);
        press(&win, forward_key());
        assert_eq!(
            win.get_sheet_tab_cursor(),
            1,
            "the arrow key arrives (rtl: {rtl})"
        );
        pump();

        // Item 2: the same, but the host focuses the grid before the event loop
        // turns. The grid keeps the focus.
        let (_ctrl, win) = open_four_sheets(rtl);
        focus_the_button(&win);
        win.window().set_size(LogicalSize::new(1_400.0, 600.0));
        move_pointer(win.window());
        win.invoke_focus_grid();
        pump();
        assert_eq!(
            win.get_focused_control(),
            GRID,
            "the grid the host focused keeps the focus (button {button}, rtl: {rtl})"
        );
        // And in an inactive window.
        let (_ctrl, win) = open_four_sheets(rtl);
        focus_the_button(&win);
        win.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(false));
        pump();
        win.window().set_size(LogicalSize::new(1_400.0, 600.0));
        pump();
        move_pointer(win.window());
        win.invoke_focus_grid();
        pump();
        win.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        pump();
        assert_eq!(
            win.get_focused_control(),
            GRID,
            "inactive window: the grid keeps the focus (button {button}, rtl: {rtl})"
        );

        // Round 12, a regression guard for "the host's focus survives a deactivate":
        // the button is hidden, pointer input, the host focuses the grid, and the
        // window is deactivated - all before the event loop turns. The grid has the
        // keyboard when the window is active again. (In Slint 1.19.1 no recovery is
        // still pending when `focus-grid()` runs: the window runs the change handlers
        // inside the pointer event, before and after it drops the focus. The cancel
        // in `focus-*` is defensive.)
        let (_ctrl, win) = open_four_sheets(rtl);
        focus_the_button(&win);
        win.window().set_size(LogicalSize::new(1_400.0, 600.0));
        move_pointer(win.window());
        win.invoke_focus_grid();
        win.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(false));
        pump();
        win.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        pump();
        assert_eq!(
            win.get_focused_control(),
            GRID,
            "the grid is focused after the window comes back (button {button}, rtl: {rtl})"
        );
        assert_eq!(win.get_active_cell_ref().as_str(), "A1");
        press(&win, Key::DownArrow);
        assert_eq!(
            win.get_active_cell_ref().as_str(),
            "A2",
            "the arrow key reaches the grid (button {button}, rtl: {rtl})"
        );
        pump();

        // Item 3: inactive window, the tabs fit, the window drops the focus, and the
        // tabs overflow again before the event loop turns. The window runs the
        // change handlers at the end of the pointer event that dropped the focus
        // (`process_mouse_input` calls `ensure_tree_instantiated`), so the focus is
        // already on the tabs when the resize comes, and that is where it stays:
        // the tabs are a focus stop of their own, with or without scroll buttons.
        let (_ctrl, win) = open_four_sheets(rtl);
        focus_the_button(&win);
        win.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(false));
        pump();
        win.window().set_size(LogicalSize::new(1_400.0, 600.0));
        pump();
        assert!(!win.get_sheet_tabs_overflow());
        move_pointer(win.window());
        win.window().set_size(LogicalSize::new(480.0, 600.0));
        pump();
        win.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        pump();
        assert!(win.get_sheet_tabs_overflow());
        let focus = win.get_focused_control();
        assert_eq!(
            focus, SHEET_TABS,
            "the tabs have the focus of button {button} (rtl: {rtl})"
        );
        // Tab goes on from there.
        press(&win, Key::Tab);
        assert_ne!(win.get_focused_control(), NO_CONTROL);
        assert_ne!(win.get_focused_control(), focus);
        pump();
    }

    // Item 1 for About: active window, closed through the property, pointer input at
    // once. The focus goes back to Find and typing arrives there.
    let mut sheet = Sheet::new("S");
    sheet.set_cell(0, 0, text_cell("x"));
    let (_ctrl, win) = open(workbook(vec![sheet]));
    if rtl {
        win.invoke_toggle_ui_rtl();
        pump();
    }
    settle_items(&win);
    win.invoke_focus_find();
    win.invoke_open_about();
    settle_items(&win);
    assert!(win.get_about_dialog_has_focus());
    win.set_show_about(false);
    move_pointer(win.window());
    pump();
    assert!(!win.get_show_about());
    assert!(!win.get_about_dialog_has_focus());
    assert_eq!(
        win.get_focused_control(),
        FIND,
        "active window: closing About by the property returns the focus to Find (rtl: {rtl})"
    );
    press(&win, "q");
    assert_eq!(
        win.get_find_query().as_str(),
        "q",
        "typing reaches Find (rtl: {rtl})"
    );
    pump();

    // Item 2 for About: the host focuses the grid before the event loop turns.
    win.invoke_focus_find();
    win.invoke_open_about();
    settle_items(&win);
    assert!(win.get_about_dialog_has_focus());
    win.set_show_about(false);
    move_pointer(win.window());
    win.invoke_focus_grid();
    pump();
    assert_eq!(
        win.get_focused_control(),
        GRID,
        "the grid the host focused keeps the focus after About closed (rtl: {rtl})"
    );
    pump();

    // Round 12, the same regression guard for About: closed through the property,
    // pointer input, the host focuses the grid, and the window is deactivated, with
    // no turn in between. The host's focus survives the deactivate.
    let mut sheet = Sheet::new("S");
    sheet.set_cell(0, 0, text_cell("x"));
    sheet.set_cell(3, 0, text_cell("y"));
    let (_ctrl, win) = open(workbook(vec![sheet]));
    if rtl {
        win.invoke_toggle_ui_rtl();
        pump();
    }
    settle_items(&win);
    win.invoke_focus_find();
    win.invoke_open_about();
    settle_items(&win);
    assert!(win.get_about_dialog_has_focus());
    win.set_show_about(false);
    move_pointer(win.window());
    win.invoke_focus_grid();
    win.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(false));
    pump();
    win.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    pump();
    assert!(!win.get_about_dialog_has_focus());
    assert_eq!(
        win.get_focused_control(),
        GRID,
        "the grid is focused after About closed and the window came back (rtl: {rtl})"
    );
    assert_eq!(win.get_active_cell_ref().as_str(), "A1");
    press(&win, Key::DownArrow);
    assert_eq!(
        win.get_active_cell_ref().as_str(),
        "A2",
        "the arrow key reaches the grid after About closed (rtl: {rtl})"
    );
    pump();
}

/// Round 11, item 2: the viewer cannot see a widget of the host. A host that focuses its
/// own widget says so with `cancel-focus-recovery()`, and a focus the viewer lost before
/// that is not put back: the host's widget keeps the focus and gets the keys.
fn the_host_cancels_a_pending_focus_recovery(rtl: bool) {
    use embedding::{EmbedHost, SheetTabItem};

    let key = |host: &EmbedHost, text: SharedString| {
        host.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        host.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    };
    let host_has_the_keyboard = |host: &EmbedHost, what: &str| {
        assert!(
            host.get_host_has_focus(),
            "the host's widget has the focus ({what}, rtl: {rtl})"
        );
        assert_eq!(
            host.get_focused_control(),
            NO_CONTROL,
            "no control of the viewer has it ({what}, rtl: {rtl})"
        );
        assert!(!host.get_about_dialog_has_focus());
        let keys = host.get_host_keys();
        key(host, "h".into());
        assert_eq!(
            host.get_host_keys(),
            keys + 1,
            "the keys reach the host ({what})"
        );
    };

    // About, closed through the property; the window drops the focus of Close.
    let host = EmbedHost::new().expect("create EmbedHost");
    host.window().set_size(LogicalSize::new(900.0, 600.0));
    host.set_ui_rtl(rtl);
    pump();
    host.invoke_focus_find();
    host.invoke_open_about();
    pump();
    assert!(host.get_about_dialog_has_focus());
    host.set_show_about(false);
    move_pointer(host.window());
    host.invoke_cancel_focus_recovery();
    host.invoke_focus_host();
    pump();
    host_has_the_keyboard(&host, "About");
    pump();
    // A later loss is recovered as usual: the cancellation is not left behind.
    host.invoke_focus_find();
    host.invoke_open_about();
    pump();
    host.set_show_about(false);
    move_pointer(host.window());
    pump();
    assert_eq!(
        host.get_focused_control(),
        FIND,
        "the next recovery still happens (rtl: {rtl})"
    );

    // The scroll buttons, when the tabs come to fit.
    for button in [SHEET_SCROLL_BACK, SHEET_SCROLL_FORWARD] {
        let host = EmbedHost::new().expect("create EmbedHost");
        host.window().set_size(LogicalSize::new(480.0, 600.0));
        host.set_ui_rtl(rtl);
        let tabs: Vec<SheetTabItem> = (0..4)
            .map(|i| SheetTabItem {
                name: format!("Sheet {}", i + 1).into(),
                rtl: false,
                active: i == 0,
            })
            .collect();
        host.set_sheet_tabs(slint::ModelRc::new(slint::VecModel::from(tabs)));
        pump();
        assert!(host.get_sheet_tabs_overflow());
        let mut presses = 0;
        while host.get_focused_control() != button {
            key(&host, Key::Tab.into());
            presses += 1;
            assert!(
                presses <= 40,
                "Tab never reaches scroll button {button} (rtl: {rtl})"
            );
        }
        pump();
        host.window().set_size(LogicalSize::new(1_400.0, 600.0));
        move_pointer(host.window());
        host.invoke_cancel_focus_recovery();
        host.invoke_focus_host();
        pump();
        assert!(!host.get_sheet_tabs_overflow());
        host_has_the_keyboard(&host, "scroll button");
        pump();
    }
}
