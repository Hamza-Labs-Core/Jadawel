//! Embeddable Slint 1.19 spreadsheet viewer component for Bareed and Jadawel.

slint::include_modules!();

pub mod chrome;
mod editor;
pub mod update;

type GridPlace = (usize, f32, f64, f64, Option<[u32; 4]>, bool, bool);
fn grid_place(
    mode: &str,
    sheet: usize,
    v: &Viewport,
    dark: bool,
    rtl: bool,
) -> slint::SharedString {
    let selection = v
        .selection
        .map(|s| [s.anchor_row, s.anchor_col, s.focus_row, s.focus_col]);
    let data =
        serde_json::to_string(&(sheet, v.zoom, v.scroll_x, v.scroll_y, selection, dark, rtl))
            .unwrap_or_default();
    format!("{mode} {data}").into()
}
fn resume_grid(data: &str, count: usize, v: &mut Viewport) -> Option<(usize, bool, bool)> {
    let (_, json) = data.split_once(' ')?;
    let (sheet, z, x, y, sel, dark, rtl): GridPlace = serde_json::from_str(json).ok()?;
    if sheet >= count {
        return None;
    }
    v.zoom = z.clamp(0.25, 4.);
    v.scroll_x = x.clamp(0., 1e9);
    v.scroll_y = y.clamp(0., 1e9);
    v.selection = sel.map(|[a, b, c, d]| SelectionRange {
        anchor_row: a.min(1048575),
        anchor_col: b.min(16383),
        focus_row: c.min(1048575),
        focus_col: d.min(16383),
    });
    Some((sheet, dark, rtl))
}

impl ViewerState {
    pub fn resume_view(&mut self, view: &str) {
        let mut v = Viewport::default();
        if let Some((sheet, dark, rtl)) = resume_grid(view, self.workbook.sheets.len(), &mut v) {
            self.select_sheet(sheet);
            self.viewport = v;
            self.dark_theme = dark;
            self.ui_rtl = rtl;
        }
    }
}

pub use editor::{bind_editor, bind_editor_with_update_backend};

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};

use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};
use tracing::{debug, trace, warn};

use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::layout::{GridLayout, SelectionRange, Viewport};
use jadawel_core::model::{
    format_cell_ref, Alignment, BorderEdge, BorderLineStyle, Borders, Cell, CellStyle, CellValue,
    ChartKind, ChartModel, ChartSeries, Color, ColumnSpec, DrawingAnchor, FillStyle, FindMatcher,
    FontStyle, FreezePanes, HorizontalAlign, Hyperlink, ImagePlaceholder, MergedRange, RowSpec,
    Sheet, SourceFormat, VerticalAlign, Workbook,
};
use jadawel_core::{parse_bytes, Result, SecurityLimits};
use jadawel_render::{RenderTheme, Renderer};

const FIND_BATCH_CELLS: usize = 2_000;

/// Most batches the synchronous fallback scans when the find worker thread could not be
/// started (250 batches cover a sheet at the default 500,000-cell limit).
const FIND_SYNC_FALLBACK_BATCHES: usize = 250;

/// Most matches a single Find keeps. A query such as "a" on a huge sheet would otherwise
/// grow the match list (and the highlight work of every frame) without bound.
pub const MAX_FIND_MATCHES: usize = 50_000;

/// Whether the UI of this build was compiled with Slint's debug info, which the testing
/// backend's `ElementHandle` needs to see any element. Debug builds have it; release
/// builds only when `SLINT_EMIT_DEBUG_INFO` was set while building. For tests.
#[doc(hidden)]
pub fn ui_has_debug_info() -> bool {
    env!("JADAWEL_UI_DEBUG_INFO") == "1"
}

/// Name of the thread that rasterizes frames.
pub const RENDER_THREAD_NAME: &str = "jadawel-render-worker";
/// Name of the thread that scans sheets for Find.
pub const FIND_THREAD_NAME: &str = "jadawel-find-worker";

/// Starts the viewer's background threads ([`RENDER_THREAD_NAME`], [`FIND_THREAD_NAME`]).
///
/// The default, [`OsThreads`], asks the operating system. A host can pass its own to
/// [`JadawelController::with_thread_spawner`], for example to run the work on threads
/// it manages. When `spawn` returns an error the viewer keeps working without that
/// thread: frames are then rasterized, and sheets searched, on the calling thread.
///
/// # Contract
///
/// `body` is a worker loop: it blocks waiting for work and returns only when the
/// viewer is dropped. An implementation must therefore
///
/// - run `body` on a thread of its own, dedicated to it for as long as it runs: never
///   on the thread that called `spawn` (that would block the caller, usually the UI
///   thread, forever), and never on a shared pool thread whose other tasks would then
///   never run;
/// - start it promptly: until it runs, no frame is rasterized and no search makes
///   progress, and nothing falls back to the calling thread, because `Ok` told the
///   viewer that the thread exists;
/// - return `Err` when it cannot guarantee both. Only an error switches the viewer to
///   its synchronous fallbacks.
pub trait ThreadSpawner {
    /// Runs `body` on a new, dedicated thread called `name` and returns without
    /// waiting for it, or reports why it could not (see the contract above).
    fn spawn(&self, name: &str, body: Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()>;
}

/// [`ThreadSpawner`] backed by [`std::thread::Builder`].
pub struct OsThreads;

impl ThreadSpawner for OsThreads {
    fn spawn(&self, name: &str, body: Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(body)
            .map(|_| ())
    }
}

/// Starts every thread except the find worker (see
/// [`JadawelController::without_find_thread`]).
struct NoFindThread;

impl ThreadSpawner for NoFindThread {
    fn spawn(&self, name: &str, body: Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()> {
        if name == FIND_THREAD_NAME {
            return Err(std::io::Error::other("the find worker thread is disabled"));
        }
        OsThreads.spawn(name, body)
    }
}

/// Abstraction over the OS clipboard so desktop builds write to the real system clipboard
/// while headless tests can inspect writes deterministically.
pub trait ClipboardProvider: Send + Sync {
    fn set_text(&self, text: &str) -> std::result::Result<(), String>;
}

/// Real OS clipboard backed by `arboard`.
pub struct SystemClipboard;

impl ClipboardProvider for SystemClipboard {
    fn set_text(&self, text: &str) -> std::result::Result<(), String> {
        let mut cb = arboard::Clipboard::new().map_err(|e| format!("clipboard init: {e}"))?;
        cb.set_text(text.to_owned())
            .map_err(|e| format!("clipboard write: {e}"))
    }
}

/// In-memory clipboard implementation for deterministic unit & UI tests.
#[derive(Default)]
pub struct MemoryClipboard {
    writes: Mutex<Vec<String>>,
}

impl MemoryClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn last(&self) -> Option<String> {
        self.writes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last()
            .cloned()
    }

    pub fn write_count(&self) -> usize {
        self.writes.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl ClipboardProvider for MemoryClipboard {
    fn set_text(&self, text: &str) -> std::result::Result<(), String> {
        self.writes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(text.to_owned());
        Ok(())
    }
}

/// Sum and count of the numeric cells in one selection, remembered so that repaints which
/// do not change the selection (find edits, worker repaints, scrolling) do not walk the
/// selected cells again.
struct SelectionStats {
    /// The workbook the numbers were read from. A weak reference, not an address: it
    /// keeps the allocation from being reused, so a workbook assigned later can never
    /// be mistaken for this one, and it does not keep the cells themselves alive.
    workbook: Weak<Workbook>,
    sheet: usize,
    /// `(r1, c1, r2, c2)`.
    range: (u32, u32, u32, u32),
    sum: f64,
    num_count: usize,
}

/// Interactive state backing a [`JadawelViewer`] / [`JadawelWindow`].
///
/// # Find and threads
///
/// This type only holds state; it never starts a thread. [`JadawelController`] owns the
/// find worker and is what interactive hosts should use. When driving a `ViewerState`
/// directly, note that:
///
/// - [`ViewerState::select_sheet`], [`ViewerState::begin_find`] and
///   [`ViewerState::reset_find`] leave `find_complete == false` with **no scan running**
///   when the query is not empty. Call [`ViewerState::continue_find_batch`] until it
///   returns `false`, or use [`JadawelController::restart_find`].
/// - [`JadawelController::wait_for_find`] must not be called while the state mutex is
///   held: the worker needs that mutex to deliver each batch, so the wait would only end
///   by timing out.
#[non_exhaustive]
pub struct ViewerState {
    pub workbook: Arc<Workbook>,
    pub active_sheet: usize,
    pub layout: Arc<GridLayout>,
    pub viewport: Viewport,
    pub dark_theme: bool,
    pub ui_rtl: bool,
    pub find_query: String,
    pub find_index: Option<usize>,
    pub find_cursor: Option<(u32, u32)>,
    pub find_complete: bool,
    /// `true` when the scan stopped early because [`MAX_FIND_MATCHES`] was reached.
    pub find_capped: bool,
    /// `true` when the scan stopped before the end of the sheet for another reason: it
    /// was cancelled, or the synchronous fallback used up its batches. Cells that were
    /// not examined may hold matches, so "no match" is not a statement about the sheet.
    pub find_scan_incomplete: bool,
    /// Identifies the current search; results of an older search are discarded.
    pub find_generation: u64,
    /// Batches scanned synchronously on the caller's thread by
    /// [`ViewerState::continue_find_batch`]. Stays at zero when Find goes through
    /// [`JadawelController`], whose scans run on the find worker thread.
    pub find_sync_batches: u64,
    /// `true` when the frame last rendered synchronously hit the per-frame cell budget,
    /// so part of the visible area was left blank.
    pub frame_truncated: bool,
    pub dragging: bool,
    pub last_copied_tsv: String,
    pub last_copy_truncated: bool,
    pub copy_notice: Option<String>,
    clipboard: Arc<dyn ClipboardProvider>,
    renderer: Arc<Renderer>,
    selection_stats: Mutex<Option<SelectionStats>>,
    selection_stats_computed: AtomicU64,
}

impl ViewerState {
    pub fn new(workbook: Workbook) -> Self {
        Self::with_clipboard(workbook, Arc::new(SystemClipboard))
    }

    pub fn with_clipboard(workbook: Workbook, clipboard: Arc<dyn ClipboardProvider>) -> Self {
        let first_rtl = workbook
            .sheets
            .first()
            .map(|s| s.right_to_left)
            .unwrap_or(false);
        let layout = workbook
            .sheets
            .first()
            .map(GridLayout::for_sheet)
            .unwrap_or_else(|| GridLayout::for_sheet(&Sheet::new("Sheet1")));

        Self {
            workbook: Arc::new(workbook),
            active_sheet: 0,
            layout: Arc::new(layout),
            viewport: Viewport {
                width: 960.0,
                height: 540.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
                zoom: 1.0,
                show_headers: true,
                selection: Some(SelectionRange::single(0, 0)),
                find_matches: Vec::new(),
                current_find_match: None,
            },
            dark_theme: false,
            ui_rtl: first_rtl,
            find_query: String::new(),
            find_index: None,
            find_cursor: None,
            find_complete: true,
            find_capped: false,
            find_scan_incomplete: false,
            find_generation: 0,
            find_sync_batches: 0,
            frame_truncated: false,
            dragging: false,
            last_copied_tsv: String::new(),
            last_copy_truncated: false,
            copy_notice: None,
            clipboard,
            renderer: Arc::new(Renderer::new()),
            selection_stats: Mutex::new(None),
            selection_stats_computed: AtomicU64::new(0),
        }
    }

    pub fn from_bytes(bytes: &[u8], filename_hint: Option<&str>) -> Result<Self> {
        let wb = parse_bytes(bytes, filename_hint, &SecurityLimits::default())?;
        Ok(Self::new(wb))
    }

    pub fn current_sheet(&self) -> &Sheet {
        &self.workbook.sheets[self.active_sheet]
    }

    pub fn select_sheet(&mut self, idx: usize) {
        if idx >= self.workbook.sheets.len() || idx == self.active_sheet {
            return;
        }
        self.active_sheet = idx;
        self.layout = Arc::new(GridLayout::for_sheet(&self.workbook.sheets[idx]));
        self.viewport.scroll_x = 0.0;
        self.viewport.scroll_y = 0.0;
        self.viewport.selection = Some(SelectionRange::single(
            self.first_visible_row(),
            self.first_visible_col(),
        ));
        self.copy_notice = None;
        // Results belong to the previous sheet. Scanning the new one is the caller's
        // job (the controller hands it to the find worker), never this UI-thread call.
        self.reset_find();
        debug!(sheet = idx, name = %self.current_sheet().name, "switched active sheet");
    }

    pub fn resize_viewport(&mut self, width: f32, height: f32) {
        let w = width.clamp(64.0, 4096.0);
        let h = height.clamp(64.0, 4096.0);
        self.viewport.width = w;
        self.viewport.height = h;
        self.clamp_scroll();
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        self.viewport.zoom = zoom.clamp(0.5, 2.5);
        self.clamp_scroll();
    }

    pub fn scroll_by(&mut self, dx: f64, dy: f64) {
        let dir_mul = if self.current_sheet().right_to_left {
            1.0
        } else {
            -1.0
        };
        self.viewport.scroll_x += (dx * dir_mul) / self.viewport.zoom as f64;
        self.viewport.scroll_y -= dy / self.viewport.zoom as f64;
        self.clamp_scroll();
    }

    pub fn scroll_x_ratio(&mut self, ratio: f32) {
        let max_x = self.max_scroll_x();
        self.viewport.scroll_x = (ratio.clamp(0.0, 1.0) as f64) * max_x;
    }

    pub fn scroll_y_ratio(&mut self, ratio: f32) {
        let max_y = self.max_scroll_y();
        self.viewport.scroll_y = (ratio.clamp(0.0, 1.0) as f64) * max_y;
    }

    pub fn max_scroll_x(&self) -> f64 {
        let hdr = if self.viewport.show_headers {
            self.layout.header_col_width() as f64
        } else {
            0.0
        };
        let visible_w = (self.viewport.width as f64 - hdr).max(1.0) / self.viewport.zoom as f64;
        (self.layout.total_width() - visible_w).max(0.0)
    }

    pub fn max_scroll_y(&self) -> f64 {
        let hdr = if self.viewport.show_headers {
            self.layout.header_row_height() as f64
        } else {
            0.0
        };
        let visible_h = (self.viewport.height as f64 - hdr).max(1.0) / self.viewport.zoom as f64;
        (self.layout.total_height() - visible_h).max(0.0)
    }

    fn clamp_scroll(&mut self) {
        self.viewport.scroll_x = self.viewport.scroll_x.clamp(0.0, self.max_scroll_x());
        self.viewport.scroll_y = self.viewport.scroll_y.clamp(0.0, self.max_scroll_y());
    }

    pub fn pointer_down(&mut self, px: f32, py: f32, extend: bool) {
        self.copy_notice = None;
        if let Some((r, c)) = self.layout.hit_test(px, py, &self.viewport) {
            self.dragging = true;
            if extend {
                if let Some(mut sel) = self.viewport.selection {
                    sel.focus_row = r;
                    sel.focus_col = c;
                    self.viewport.selection = Some(sel);
                    return;
                }
            }
            self.viewport.selection = Some(SelectionRange::single(r, c));
        }
    }

    pub fn pointer_move(&mut self, px: f32, py: f32) {
        if !self.dragging {
            return;
        }
        if let Some((r, c)) = self.layout.hit_test(px, py, &self.viewport) {
            if let Some(mut sel) = self.viewport.selection {
                sel.focus_row = r;
                sel.focus_col = c;
                self.viewport.selection = Some(sel);
            }
        }
    }

    pub fn pointer_up(&mut self) {
        self.dragging = false;
    }

    fn first_visible_row(&self) -> u32 {
        let sheet = self.current_sheet();
        let max_r = self.layout.extent_rows().saturating_sub(1);
        self.next_visible_row(0, 1, max_r, sheet)
    }

    fn first_visible_col(&self) -> u32 {
        let sheet = self.current_sheet();
        let max_c = self.layout.extent_cols().saturating_sub(1);
        self.next_visible_col(0, 1, max_c, sheet)
    }

    fn next_visible_row(&self, start: u32, dir: i32, max_r: u32, sheet: &Sheet) -> u32 {
        let mut r = start;
        let mut steps = 0usize;
        while sheet.is_row_hidden(r) && steps < 100_000 {
            if dir >= 0 {
                if r >= max_r {
                    return start;
                }
                r += 1;
            } else {
                if r == 0 {
                    return start;
                }
                r -= 1;
            }
            steps += 1;
        }
        r
    }

    fn step_visible_row(&self, from: u32, delta: i32, max_r: u32) -> u32 {
        let sheet = self.current_sheet();
        let mut cur = from;
        let step_dir = if delta >= 0 { 1 } else { -1 };
        let remaining = delta.unsigned_abs();
        let mut moved = 0u32;
        let mut guard = 0usize;
        while moved < remaining && guard < 200_000 {
            let next = if step_dir > 0 {
                if cur >= max_r {
                    break;
                }
                cur + 1
            } else {
                if cur == 0 {
                    break;
                }
                cur - 1
            };
            cur = next;
            guard += 1;
            if !sheet.is_row_hidden(cur) {
                moved += 1;
            }
        }
        if sheet.is_row_hidden(cur) {
            // Walk back toward `from` if we hit sheet edge while hidden.
            let mut back = cur;
            while back != from && sheet.is_row_hidden(back) {
                if back > from {
                    back -= 1;
                } else {
                    back += 1;
                }
            }
            back
        } else {
            cur
        }
    }

    fn next_visible_col(&self, start: u32, dir: i32, max_c: u32, sheet: &Sheet) -> u32 {
        let mut c = start;
        let mut steps = 0usize;
        while sheet.is_col_hidden(c) && steps < 20_000 {
            if dir >= 0 {
                if c >= max_c {
                    return start;
                }
                c += 1;
            } else {
                if c == 0 {
                    return start;
                }
                c -= 1;
            }
            steps += 1;
        }
        c
    }

    fn step_visible_col(&self, from: u32, delta: i32, max_c: u32) -> u32 {
        let sheet = self.current_sheet();
        let mut cur = from;
        let step_dir = if delta >= 0 { 1 } else { -1 };
        let remaining = delta.unsigned_abs();
        let mut moved = 0u32;
        let mut guard = 0usize;
        while moved < remaining && guard < 20_000 {
            let next = if step_dir > 0 {
                if cur >= max_c {
                    break;
                }
                cur + 1
            } else {
                if cur == 0 {
                    break;
                }
                cur - 1
            };
            cur = next;
            guard += 1;
            if !sheet.is_col_hidden(cur) {
                moved += 1;
            }
        }
        if sheet.is_col_hidden(cur) {
            let mut back = cur;
            while back != from && sheet.is_col_hidden(back) {
                if back > from {
                    back -= 1;
                } else {
                    back += 1;
                }
            }
            back
        } else {
            cur
        }
    }

    fn cell_populated(&self, r: u32, c: u32) -> bool {
        self.current_sheet()
            .get_cell(r, c)
            .map(|cell| !cell.value.is_empty() || cell.formula.is_some())
            .unwrap_or(false)
    }

    fn jump_row(&self, from_r: u32, col: u32, down: bool, max_r: u32) -> u32 {
        let sheet = self.current_sheet();
        let step = if down { 1 } else { -1 };
        let next = self.step_visible_row(from_r, step, max_r);
        if next == from_r {
            return from_r;
        }
        if self.cell_populated(from_r, col) && self.cell_populated(next, col) {
            // Walk to edge of contiguous populated block.
            let mut cur = next;
            loop {
                let cand = self.step_visible_row(cur, step, max_r);
                if cand == cur || !self.cell_populated(cand, col) {
                    return cur;
                }
                cur = cand;
            }
        } else {
            // Jump to next populated visible cell in this column (or sheet boundary).
            let mut best: Option<u32> = None;
            if down {
                for (&(r, c), cell) in sheet.cells.range((next, 0)..) {
                    if c == col
                        && !sheet.is_row_hidden(r)
                        && (!cell.value.is_empty() || cell.formula.is_some())
                    {
                        best = Some(r);
                        break;
                    }
                }
                best.unwrap_or_else(|| self.next_visible_row(max_r, -1, max_r, sheet))
            } else {
                for (&(r, c), cell) in sheet.cells.range(..=(next, col)).rev() {
                    if c == col
                        && !sheet.is_row_hidden(r)
                        && (!cell.value.is_empty() || cell.formula.is_some())
                    {
                        best = Some(r);
                        break;
                    }
                }
                best.unwrap_or_else(|| self.first_visible_row())
            }
        }
    }

    fn jump_col(&self, row: u32, from_c: u32, inc: bool, max_c: u32) -> u32 {
        let sheet = self.current_sheet();
        let step = if inc { 1 } else { -1 };
        let next = self.step_visible_col(from_c, step, max_c);
        if next == from_c {
            return from_c;
        }
        if self.cell_populated(row, from_c) && self.cell_populated(row, next) {
            let mut cur = next;
            loop {
                let cand = self.step_visible_col(cur, step, max_c);
                if cand == cur || !self.cell_populated(row, cand) {
                    return cur;
                }
                cur = cand;
            }
        } else {
            let mut best: Option<u32> = None;
            if inc {
                for (&(r, c), cell) in sheet.cells.range((row, next)..=(row, max_c)) {
                    if r == row
                        && !sheet.is_col_hidden(c)
                        && (!cell.value.is_empty() || cell.formula.is_some())
                    {
                        best = Some(c);
                        break;
                    }
                }
                best.unwrap_or_else(|| self.next_visible_col(max_c, -1, max_c, sheet))
            } else {
                for (&(r, c), cell) in sheet.cells.range((row, 0)..=(row, next)).rev() {
                    if r == row
                        && !sheet.is_col_hidden(c)
                        && (!cell.value.is_empty() || cell.formula.is_some())
                    {
                        best = Some(c);
                        break;
                    }
                }
                best.unwrap_or_else(|| self.first_visible_col())
            }
        }
    }

    pub fn key_navigate(&mut self, dir: &str, extend: bool) {
        self.copy_notice = None;
        let sel = self
            .viewport
            .selection
            .unwrap_or_else(|| SelectionRange::single(0, 0));
        let rtl = self.current_sheet().right_to_left;
        let max_r = self.layout.extent_rows().saturating_sub(1);
        let max_c = self.layout.extent_cols().saturating_sub(1);
        let page_rows = (((self.viewport.height as f64 / self.viewport.zoom as f64)
            - self.layout.header_row_height() as f64)
            / self.current_sheet().default_row_height_px.max(12.0) as f64)
            .floor()
            .clamp(1.0, 200.0) as i32;

        let (mut nr, mut nc) = (sel.focus_row, sel.focus_col);
        match dir {
            "up" => nr = self.step_visible_row(nr, -1, max_r),
            "down" => nr = self.step_visible_row(nr, 1, max_r),
            "left" => nc = self.step_visible_col(nc, if rtl { 1 } else { -1 }, max_c),
            "right" => nc = self.step_visible_col(nc, if rtl { -1 } else { 1 }, max_c),
            "ctrl_up" => nr = self.jump_row(nr, nc, false, max_r),
            "ctrl_down" => nr = self.jump_row(nr, nc, true, max_r),
            "ctrl_left" => nc = self.jump_col(nr, nc, rtl, max_c),
            "ctrl_right" => nc = self.jump_col(nr, nc, !rtl, max_c),
            "home" => nc = self.first_visible_col(),
            "ctrl_home" => {
                nr = self.first_visible_row();
                nc = self.first_visible_col();
            }
            "end" => {
                let sheet = self.current_sheet();
                let last_in_row = sheet
                    .cells
                    .range((nr, 0)..=(nr, max_c))
                    .rev()
                    .find(|(&(_, c), cell)| {
                        !sheet.is_col_hidden(c)
                            && (!cell.value.is_empty() || cell.formula.is_some())
                    })
                    .map(|(&(_, c), _)| c);
                nc = last_in_row.unwrap_or_else(|| self.next_visible_col(max_c, -1, max_c, sheet));
            }
            "ctrl_end" => {
                let sheet = self.current_sheet();
                let mut max_pop_r = self.first_visible_row();
                let mut max_pop_c = self.first_visible_col();
                for (&(r, c), cell) in &sheet.cells {
                    if !cell.value.is_empty() || cell.formula.is_some() {
                        if !sheet.is_row_hidden(r) {
                            max_pop_r = max_pop_r.max(r);
                        }
                        if !sheet.is_col_hidden(c) {
                            max_pop_c = max_pop_c.max(c);
                        }
                    }
                }
                nr = max_pop_r;
                nc = max_pop_c;
            }
            "page_up" => nr = self.step_visible_row(nr, -page_rows, max_r),
            "page_down" => nr = self.step_visible_row(nr, page_rows, max_r),
            _ => {}
        }
        if extend {
            self.viewport.selection = Some(SelectionRange {
                anchor_row: sel.anchor_row,
                anchor_col: sel.anchor_col,
                focus_row: nr,
                focus_col: nc,
            });
        } else {
            self.viewport.selection = Some(SelectionRange::single(nr, nc));
        }
        self.ensure_cell_visible(nr, nc);
    }

    /// Scrolls the viewport so the FULL bounds of `(row, col)` fit comfortably inside
    /// the non-frozen scrollable area (accounting for headers and effective frozen panes).
    pub fn ensure_cell_visible(&mut self, row: u32, col: u32) {
        let zoom = self.viewport.zoom.max(0.1) as f64;
        let hdr_h = if self.viewport.show_headers {
            self.layout.header_row_height() as f64
        } else {
            0.0
        };
        let hdr_w = if self.viewport.show_headers {
            self.layout.header_col_width() as f64
        } else {
            0.0
        };
        let grid_h = (self.viewport.height as f64 - hdr_h).max(20.0) / zoom;
        let grid_w = (self.viewport.width as f64 - hdr_w).max(20.0) / zoom;

        let fh = self.layout.frozen_height().min(grid_h * 0.75);
        let fw = self.layout.frozen_width().min(grid_w * 0.75);
        let scroll_view_h = (grid_h - fh).max(16.0);
        let scroll_view_w = (grid_w - fw).max(16.0);

        let y0 = self.layout.row_offset(row);
        let y1 = self.layout.row_offset(row.saturating_add(1));
        if y0 >= fh {
            let vis_top = fh + self.viewport.scroll_y;
            let vis_bot = vis_top + scroll_view_h;
            if y0 < vis_top {
                self.viewport.scroll_y = (y0 - fh).max(0.0);
            } else if y1 > vis_bot {
                self.viewport.scroll_y = (y1 - fh - scroll_view_h).max(0.0);
            }
        }

        let x0 = self.layout.col_offset(col);
        let x1 = self.layout.col_offset(col.saturating_add(1));
        if x0 >= fw {
            let vis_start = fw + self.viewport.scroll_x;
            let vis_end = vis_start + scroll_view_w;
            if x0 < vis_start {
                self.viewport.scroll_x = (x0 - fw).max(0.0);
            } else if x1 > vis_end {
                self.viewport.scroll_x = (x1 - fw - scroll_view_w).max(0.0);
            }
        }
        self.clamp_scroll();
    }

    /// Exports the currently selected cell range as TSV and writes it to the clipboard.
    pub fn copy_selection_tsv(&mut self) -> String {
        let sel = self
            .viewport
            .selection
            .unwrap_or_else(|| SelectionRange::single(0, 0));
        let (r1, c1, r2, c2) = sel.normalized();
        let export = self.current_sheet().range_to_tsv_ex(
            r1,
            c1,
            r2,
            c2,
            &self.workbook,
            250_000,
            16 * 1024 * 1024,
        );
        self.last_copied_tsv = export.text.clone();
        self.last_copy_truncated = export.truncated;

        let clip_res = self.clipboard.set_text(&export.text);
        self.copy_notice = match (clip_res, export.truncated) {
            (Ok(()), true) => Some(format!(
                "Copied {}×{} (truncated)",
                export.rows_exported, export.cols_exported
            )),
            (Ok(()), false) => Some("Copied TSV".to_string()),
            (Err(e), true) => {
                warn!(error = %e, "OS clipboard write failed");
                Some(format!("Copy truncated; clipboard unavailable ({e})"))
            }
            (Err(e), false) => {
                warn!(error = %e, "OS clipboard write failed");
                Some(format!("Clipboard unavailable ({e})"))
            }
        };

        debug!(
            r1,
            c1,
            r2,
            c2,
            bytes = export.text.len(),
            truncated = export.truncated,
            "copied selection as TSV"
        );
        export.text
    }

    /// Sets the query and scans the first batch synchronously. Interactive callers use
    /// [`JadawelController`], which scans on a background thread instead.
    pub fn set_find_query(&mut self, query: String) {
        self.find_query = query;
        self.start_incremental_find();
    }

    /// Starts a new search for `query` without scanning anything: results are cleared and
    /// a new generation is returned for [`ViewerState::apply_find_batch`].
    pub fn begin_find(&mut self, query: String) -> u64 {
        self.find_query = query;
        self.reset_find()
    }

    /// Clears the results of the current query and restarts it from the top of the
    /// active sheet (nothing is scanned here). Returns the new search generation.
    pub fn reset_find(&mut self) -> u64 {
        self.viewport.find_matches.clear();
        self.find_index = None;
        self.viewport.current_find_match = None;
        self.find_cursor = None;
        self.find_capped = false;
        self.find_scan_incomplete = false;
        self.find_complete = self.find_query.trim().is_empty();
        self.find_generation = self.find_generation.wrapping_add(1);
        self.find_generation
    }

    /// Starts an incremental find scan (first batch of `FIND_BATCH_CELLS` cells).
    pub fn start_incremental_find(&mut self) {
        self.reset_find();
        if !self.find_complete {
            self.continue_find_batch();
        }
    }

    /// Runs the next incremental batch of find scanning. Returns `true` if more cells remain.
    pub fn continue_find_batch(&mut self) -> bool {
        if self.find_complete || self.find_query.trim().is_empty() {
            self.find_complete = true;
            return false;
        }
        self.find_sync_batches += 1;
        let (hits, next_cursor) = self.current_sheet().find_cells_batch(
            &self.find_query,
            &self.workbook,
            self.find_cursor,
            FIND_BATCH_CELLS,
        );
        self.absorb_find_batch(hits, next_cursor)
    }

    /// Merges one batch scanned elsewhere (the find worker thread) into the results.
    /// Returns `true` while that search should keep scanning: `false` once it finished,
    /// hit the match cap, or was replaced by a newer search (`generation` is stale).
    pub fn apply_find_batch(
        &mut self,
        generation: u64,
        hits: Vec<(u32, u32)>,
        next_cursor: Option<(u32, u32)>,
    ) -> bool {
        if generation != self.find_generation || self.find_complete {
            return false;
        }
        self.absorb_find_batch(hits, next_cursor)
    }

    fn absorb_find_batch(
        &mut self,
        hits: Vec<(u32, u32)>,
        next_cursor: Option<(u32, u32)>,
    ) -> bool {
        let had_any = !self.viewport.find_matches.is_empty();
        let room = MAX_FIND_MATCHES.saturating_sub(self.viewport.find_matches.len());
        let overflow = hits.len() > room;
        self.viewport
            .find_matches
            .extend(hits.into_iter().take(room));
        if overflow {
            self.find_capped = true;
            self.find_cursor = None;
            self.find_complete = true;
        } else {
            self.find_cursor = next_cursor;
            self.find_complete = next_cursor.is_none();
        }

        if !had_any && !self.viewport.find_matches.is_empty() {
            self.find_index = Some(0);
            let hit = self.viewport.find_matches[0];
            self.viewport.current_find_match = Some(hit);
            self.viewport.selection = Some(SelectionRange::single(hit.0, hit.1));
            self.ensure_cell_visible(hit.0, hit.1);
        }
        !self.find_complete
    }

    /// Stops the current search where it is: matches found so far stay, results still on
    /// their way from a worker are refused, and the search reads as complete. When cells
    /// were left unexamined, `find_scan_incomplete` is set. Returns the new generation.
    pub fn cancel_find(&mut self) -> u64 {
        if !self.find_complete {
            self.find_scan_incomplete = true;
        }
        self.find_cursor = None;
        self.find_complete = true;
        self.find_generation = self.find_generation.wrapping_add(1);
        self.find_generation
    }

    /// Moves to the next / previous match that has been found so far. This never scans:
    /// while a search is still running it cycles through the matches already known, and
    /// later ones join the cycle as the background scan reports them.
    pub fn find_step(&mut self, forward: bool) {
        let len = self.viewport.find_matches.len();
        if len == 0 {
            return;
        }
        let next = match self.find_index {
            Some(i) if forward => (i + 1) % len,
            Some(i) => (i + len - 1) % len,
            None => 0,
        };
        self.find_index = Some(next);
        let hit = self.viewport.find_matches[next];
        self.viewport.current_find_match = Some(hit);
        self.viewport.selection = Some(SelectionRange::single(hit.0, hit.1));
        self.ensure_cell_visible(hit.0, hit.1);
    }

    /// Returns `(cell_ref, formula_or_value_text, is_formula)` for the read-only formula bar.
    pub fn active_formula_bar(&self) -> (String, String, bool) {
        let sel = self
            .viewport
            .selection
            .unwrap_or_else(|| SelectionRange::single(0, 0));
        let r = sel.focus_row;
        let c = sel.focus_col;
        let cell_ref = format_cell_ref(r, c);
        let sheet = self.current_sheet();
        if let Some(cell) = sheet.get_cell(r, c) {
            if let Some(formula) = &cell.formula {
                return (cell_ref, format!("={formula}"), true);
            }
            return (
                cell_ref,
                self.workbook.format_cell_value(&cell.value, cell.style_id),
                false,
            );
        }
        (cell_ref, String::new(), false)
    }

    /// Computes a concise status bar summary (sheet direction, selection count/sum, copy notice).
    pub fn status_summary(&self) -> String {
        let sheet = self.current_sheet();
        let dir = if sheet.right_to_left { "RTL" } else { "LTR" };
        let sel = self
            .viewport
            .selection
            .unwrap_or_else(|| SelectionRange::single(0, 0));
        let (r1, c1, r2, c2) = sel.normalized();
        let mut base = if r1 == r2 && c1 == c2 {
            format!("{} • {} cells", dir, sheet.cells.len())
        } else {
            let (sum, num_count) = self.selection_stats(r1, c1, r2, c2);
            if num_count > 0 {
                format!(
                    "{} • {}:{} • Count: {} • Sum: {}",
                    dir,
                    format_cell_ref(r1, c1),
                    format_cell_ref(r2, c2),
                    num_count,
                    jadawel_core::numfmt::format_general_number(sum)
                )
            } else {
                format!(
                    "{} • {}:{}",
                    dir,
                    format_cell_ref(r1, c1),
                    format_cell_ref(r2, c2)
                )
            }
        };
        if sheet.truncated {
            base.push_str(" • Truncated");
        }
        if self.find_scan_incomplete && !self.find_query.is_empty() {
            base.push_str(" • Search stopped early");
        }
        if let Some(notice) = &self.copy_notice {
            base.push_str(" • ");
            base.push_str(notice);
        }
        base
    }

    /// Sum and count of the numbers in the selection `(r1, c1)..=(r2, c2)` of the active
    /// sheet. The result is remembered for the selection it was computed for, so the
    /// status bar can be refreshed on every repaint without walking the cells again.
    fn selection_stats(&self, r1: u32, c1: u32, r2: u32, c2: u32) -> (f64, usize) {
        let range = (r1, c1, r2, c2);
        let mut cache = self
            .selection_stats
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(stats) = cache.as_ref().filter(|stats| {
            stats.sheet == self.active_sheet
                && stats.range == range
                && std::ptr::eq(stats.workbook.as_ptr(), Arc::as_ptr(&self.workbook))
        }) {
            return (stats.sum, stats.num_count);
        }
        let mut sum = 0.0;
        let mut num_count = 0usize;
        for (&(_r, c), cell) in self.current_sheet().cells.range((r1, 0)..=(r2, u32::MAX)) {
            if c >= c1 && c <= c2 {
                if let CellValue::Number(n) = cell.value {
                    sum += n;
                    num_count += 1;
                }
            }
        }
        self.selection_stats_computed
            .fetch_add(1, Ordering::Relaxed);
        *cache = Some(SelectionStats {
            workbook: Arc::downgrade(&self.workbook),
            sheet: self.active_sheet,
            range,
            sum,
            num_count,
        });
        (sum, num_count)
    }

    /// How many times the selection statistics were actually computed (as opposed to
    /// served from the cache). For tests.
    #[doc(hidden)]
    pub fn selection_stats_computations(&self) -> u64 {
        self.selection_stats_computed.load(Ordering::Relaxed)
    }

    /// Rasterizes the current visible viewport directly into a [`slint::Image`].
    pub fn render_slint_image(&self) -> Image {
        self.render_slint_frame().0
    }

    /// Like [`ViewerState::render_slint_image`], and also reports whether the frame hit
    /// the per-frame cell budget (part of the visible area is then blank and the host
    /// should say so; [`JadawelController`] sets the window's `frame-truncated`).
    pub fn render_slint_frame(&self) -> (Image, bool) {
        let frame = rasterize_snapshot(
            &self.renderer,
            &self.workbook,
            self.active_sheet,
            &self.layout,
            &self.viewport,
            self.dark_theme,
        );
        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(frame.width, frame.height);
        buf.make_mut_bytes().copy_from_slice(&frame.data);
        trace!(
            w = frame.width,
            h = frame.height,
            "updated slint grid image"
        );
        (Image::from_rgba8_premultiplied(buf), frame.cells_truncated)
    }
}

/// One rasterized frame, with what the layout had to leave out of it.
struct RasterFrame {
    width: u32,
    height: u32,
    data: Vec<u8>,
    cells_truncated: bool,
}

fn graphite_theme() -> RenderTheme {
    RenderTheme {
        paper: Color::rgb(57, 58, 60),
        ink: Color::rgb(233, 230, 223),
        gridline: Color::rgb(84, 86, 90),
        hyperlink: Color::rgb(166, 212, 244),
        ..RenderTheme::dark()
    }
}

fn rasterize_snapshot(
    renderer: &Renderer,
    workbook: &Workbook,
    active_sheet: usize,
    layout: &GridLayout,
    viewport: &Viewport,
    dark_theme: bool,
) -> RasterFrame {
    let sheet = &workbook.sheets[active_sheet];
    let dl = layout.build_display_list(workbook, sheet, viewport, renderer.shaper());
    let theme = if dark_theme {
        graphite_theme()
    } else {
        RenderTheme::light()
    };
    let pixmap = renderer.render(&dl, &theme, 1.0);
    RasterFrame {
        width: pixmap.width(),
        height: pixmap.height(),
        data: pixmap.data().to_vec(),
        cells_truncated: dl.cells_truncated,
    }
}

struct RenderJob {
    generation: u64,
    workbook: Arc<Workbook>,
    active_sheet: usize,
    layout: Arc<GridLayout>,
    viewport: Viewport,
    dark_theme: bool,
    window: slint::Weak<JadawelWindow>,
}

struct WorkerShared {
    pending: Mutex<Option<RenderJob>>,
    cv: Condvar,
    shutdown: AtomicBool,
    latest_generation: AtomicU64,
    completed_frames: AtomicU64,
    /// Finished frames thrown away on the UI thread because a newer one was requested
    /// while they waited in the event queue.
    stale_frames: AtomicU64,
    /// Finished frames handed to the UI event loop (whether shown or found stale there).
    posted_frames: AtomicU64,
    /// Generation of the frame that is on screen: the last one assigned to the window
    /// on the UI thread, by the worker's callback or by a synchronous render.
    applied_generation: AtomicU64,
    /// Frames rasterized synchronously on the UI thread.
    sync_frames: AtomicU64,
}

/// Coalescing background rasterizer worker so wheel, drag, and find never block the UI thread.
struct RenderWorker {
    shared: Arc<WorkerShared>,
    /// `false` when the thread could not be started; frames are then rasterized
    /// synchronously by [`JadawelController::request_render`].
    alive: bool,
}

impl RenderWorker {
    fn spawn(renderer: Arc<Renderer>, spawner: &dyn ThreadSpawner) -> Self {
        let shared = Arc::new(WorkerShared {
            pending: Mutex::new(None),
            cv: Condvar::new(),
            shutdown: AtomicBool::new(false),
            latest_generation: AtomicU64::new(0),
            completed_frames: AtomicU64::new(0),
            stale_frames: AtomicU64::new(0),
            posted_frames: AtomicU64::new(0),
            applied_generation: AtomicU64::new(0),
            sync_frames: AtomicU64::new(0),
        });
        let worker_shared = Arc::clone(&shared);
        let spawned = spawner.spawn(
            RENDER_THREAD_NAME,
            Box::new(move || loop {
                let job = {
                    let mut guard = worker_shared
                        .pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    while guard.is_none() && !worker_shared.shutdown.load(Ordering::Acquire) {
                        guard = worker_shared
                            .cv
                            .wait(guard)
                            .unwrap_or_else(|e| e.into_inner());
                    }
                    if worker_shared.shutdown.load(Ordering::Acquire) {
                        return;
                    }
                    guard.take()
                };
                if let Some(job) = job {
                    let frame = rasterize_snapshot(
                        &renderer,
                        &job.workbook,
                        job.active_sheet,
                        &job.layout,
                        &job.viewport,
                        job.dark_theme,
                    );
                    worker_shared
                        .completed_frames
                        .fetch_add(1, Ordering::Release);
                    let latest = worker_shared.latest_generation.load(Ordering::Acquire);
                    if job.generation == latest {
                        let weak = job.window;
                        let generation = job.generation;
                        let shared_for_ui = Arc::clone(&worker_shared);
                        let posted = slint::invoke_from_event_loop(move || {
                            // The frame waited in the event queue: a newer sheet, search
                            // or scroll position may have been requested meanwhile, and
                            // an old picture must never be painted over it.
                            if shared_for_ui.latest_generation.load(Ordering::Acquire) != generation
                            {
                                shared_for_ui.stale_frames.fetch_add(1, Ordering::Release);
                                return;
                            }
                            if let Some(win) = weak.upgrade() {
                                let mut buf =
                                    SharedPixelBuffer::<Rgba8Pixel>::new(frame.width, frame.height);
                                buf.make_mut_bytes().copy_from_slice(&frame.data);
                                win.set_grid_image(Image::from_rgba8_premultiplied(buf));
                                win.set_frame_truncated(frame.cells_truncated);
                                shared_for_ui
                                    .applied_generation
                                    .store(generation, Ordering::Release);
                            }
                        });
                        if posted.is_ok() {
                            worker_shared.posted_frames.fetch_add(1, Ordering::Release);
                        }
                    }
                }
            }),
        );
        if let Err(err) = &spawned {
            warn!(error = %err, "could not start the render worker thread; frames will be rasterized synchronously");
        }
        Self {
            shared,
            alive: spawned.is_ok(),
        }
    }

    fn enqueue(&self, mut job: RenderJob) -> u64 {
        let mut guard = self
            .shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let generation = self.shared.latest_generation.fetch_add(1, Ordering::AcqRel) + 1;
        job.generation = generation;
        *guard = Some(job); // Latest-wins coalescing
        self.shared.cv.notify_one();
        generation
    }

    /// Starts a new generation without queueing a frame for it, for a frame the caller
    /// paints itself. Every frame requested earlier is older than that one: a job still
    /// waiting is dropped, one being rasterized is discarded when it finishes, and one
    /// already queued for the UI thread is refused there.
    fn supersede(&self) -> u64 {
        let mut guard = self
            .shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = None;
        self.shared.latest_generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn latest_generation(&self) -> u64 {
        self.shared.latest_generation.load(Ordering::Acquire)
    }

    fn applied_generation(&self) -> u64 {
        self.shared.applied_generation.load(Ordering::Acquire)
    }

    fn sync_frames(&self) -> u64 {
        self.shared.sync_frames.load(Ordering::Acquire)
    }

    fn completed_frames(&self) -> u64 {
        self.shared.completed_frames.load(Ordering::Acquire)
    }

    fn stale_frames(&self) -> u64 {
        self.shared.stale_frames.load(Ordering::Acquire)
    }

    fn posted_frames(&self) -> u64 {
        self.shared.posted_frames.load(Ordering::Acquire)
    }
}

impl Drop for RenderWorker {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        // Notify with the lock held. Without it the worker could test `shutdown`, be
        // preempted before it starts waiting, miss this notification, and sleep forever.
        let _guard = self
            .shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.shared.cv.notify_all();
    }
}

/// One search handed to the find worker.
///
/// It holds only weak references to the viewer: closing the viewer (dropping the last
/// [`JadawelController`] and its window) ends the scan instead of being kept alive by it.
struct FindJob {
    generation: u64,
    workbook: Arc<Workbook>,
    sheet: usize,
    query: String,
    ctrl: WeakController,
    window: Option<slint::Weak<JadawelWindow>>,
}

#[derive(Default)]
struct FindQueue {
    pending: Option<FindJob>,
    running: bool,
    /// Thread that ran the most recent scan (for tests: it must not be the UI thread).
    last_scan_thread: Option<std::thread::ThreadId>,
    /// Test hook: `Some(n)` lets the worker scan `n` more batches and then wait.
    batch_allowance: Option<u64>,
    /// Batches scanned and delivered since the worker started.
    batches_run: u64,
}

struct FindShared {
    queue: Mutex<FindQueue>,
    cv: Condvar,
    shutdown: AtomicBool,
    /// Generation of the newest search; an older one stops at its next batch.
    latest_generation: AtomicU64,
}

/// Background thread that scans a sheet for Find matches, so typing in the Find box and
/// stepping through matches never wait on a scan, whatever the size of the sheet.
struct FindWorker {
    shared: Arc<FindShared>,
    /// `false` when the operating system refused to start the thread; searches then
    /// fall back to bounded synchronous batches.
    alive: bool,
}

impl FindWorker {
    fn spawn(spawner: &dyn ThreadSpawner) -> Self {
        let shared = Arc::new(FindShared {
            queue: Mutex::new(FindQueue::default()),
            cv: Condvar::new(),
            shutdown: AtomicBool::new(false),
            latest_generation: AtomicU64::new(0),
        });
        let worker_shared = Arc::clone(&shared);
        let spawned = spawner.spawn(
            FIND_THREAD_NAME,
            Box::new(move || loop {
                let job = {
                    let mut guard = worker_shared
                        .queue
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    while guard.pending.is_none() && !worker_shared.shutdown.load(Ordering::Acquire)
                    {
                        guard = worker_shared
                            .cv
                            .wait(guard)
                            .unwrap_or_else(|e| e.into_inner());
                    }
                    if worker_shared.shutdown.load(Ordering::Acquire) {
                        guard.pending = None;
                        return;
                    }
                    guard.running = true;
                    guard.last_scan_thread = Some(std::thread::current().id());
                    guard.pending.take()
                };
                if let Some(job) = job {
                    run_find_job(&worker_shared, &job);
                }
                let mut guard = worker_shared
                    .queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.running = false;
                worker_shared.cv.notify_all();
            }),
        );
        if let Err(err) = &spawned {
            warn!(error = %err, "could not start the find worker thread; Find will scan synchronously");
        }
        Self {
            shared,
            alive: spawned.is_ok(),
        }
    }

    /// Makes `generation` the newest search; a scan of an older one stops. Generations
    /// only move forward, so a late caller with an older generation changes nothing.
    /// A search that was queued but has not started is dropped if it is older.
    fn supersede(&self, generation: u64) {
        let mut guard = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        self.shared
            .latest_generation
            .fetch_max(generation, Ordering::AcqRel);
        if guard
            .pending
            .as_ref()
            .is_some_and(|job| job.generation < generation)
        {
            guard.pending = None;
        }
        // A scan waiting for its batch allowance has to notice.
        self.shared.cv.notify_all();
    }

    /// Queues `job`. A job older than the newest search already announced is dropped,
    /// so two racing callers can never leave the older search running.
    fn enqueue(&self, job: FindJob) {
        // The generation is compared under the queue lock: otherwise a newer job could
        // be queued between the comparison and the assignment, and be overwritten.
        let mut guard = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        let newest = self
            .shared
            .latest_generation
            .fetch_max(job.generation, Ordering::AcqRel)
            .max(job.generation);
        if job.generation == newest {
            guard.pending = Some(job); // Latest-wins: an unstarted older search is dropped.
        }
        self.shared.cv.notify_all();
    }

    fn wait_idle(&self, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let mut guard = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        while guard.pending.is_some() || guard.running {
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            guard = self
                .shared
                .cv
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }

    fn last_scan_thread(&self) -> Option<std::thread::ThreadId> {
        self.shared
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_scan_thread
    }

    fn set_batch_allowance(&self, allowance: Option<u64>) {
        let mut guard = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        guard.batch_allowance = allowance;
        self.shared.cv.notify_all();
    }

    fn batches_run(&self) -> u64 {
        self.shared
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .batches_run
    }

    /// Blocks until at least `count` batches were delivered, or `timeout` passes.
    fn wait_batches_run(&self, count: u64, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let mut guard = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        while guard.batches_run < count {
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            guard = self
                .shared
                .cv
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }
}

impl Drop for FindWorker {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        let _guard = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        self.shared.cv.notify_all();
    }
}

/// `true` when `job` should stop: the viewer is closing or a newer search replaced it.
fn find_job_is_stale(shared: &FindShared, job: &FindJob) -> bool {
    shared.shutdown.load(Ordering::Acquire)
        || shared.latest_generation.load(Ordering::Acquire) != job.generation
}

/// Scans `job`'s sheet in batches on the find worker thread. The viewer state is locked
/// only to merge each finished batch, never while cells are being examined.
fn run_find_job(shared: &FindShared, job: &FindJob) {
    let Some(sheet) = job.workbook.sheets.get(job.sheet) else {
        return;
    };
    let mut matcher = FindMatcher::new(&job.query);
    let mut cursor: Option<(u32, u32)> = None;
    let mut first_batch = true;
    loop {
        // Wait for permission to scan the next batch (always granted outside tests).
        {
            let mut guard = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if find_job_is_stale(shared, job) {
                    return;
                }
                match guard.batch_allowance {
                    Some(0) => {
                        guard = shared.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    Some(left) => {
                        guard.batch_allowance = Some(left - 1);
                        break;
                    }
                    None => break,
                }
            }
        }
        let (hits, next_cursor) =
            sheet.find_cells_batch_with(&mut matcher, &job.workbook, cursor, FIND_BATCH_CELLS);
        let found_some = !hits.is_empty();
        let keep_going = {
            // The viewer may have been closed while this batch was scanned.
            let Some(ctrl) = job.ctrl.upgrade() else {
                return;
            };
            let mut st = ctrl.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.find_generation != job.generation {
                return;
            }
            st.apply_find_batch(job.generation, hits, next_cursor)
        };
        // Repaint when there is something new to show: the first batch, new matches,
        // and the end of the scan (the counter loses its "+").
        if first_batch || found_some || !keep_going {
            if let Some(weak) = &job.window {
                let weak = weak.clone();
                let ctrl = job.ctrl.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let (Some(win), Some(ctrl)) = (weak.upgrade(), ctrl.upgrade()) {
                        ctrl.request_render(&win);
                    }
                });
            }
        }
        {
            let mut guard = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            guard.batches_run += 1;
            shared.cv.notify_all();
        }
        first_batch = false;
        if !keep_going {
            return;
        }
        cursor = next_cursor;
    }
}

/// Weak counterpart of [`JadawelController`], held by background work so that it never
/// keeps a closed viewer alive.
#[derive(Clone)]
struct WeakController {
    state: Weak<Mutex<ViewerState>>,
    worker: Weak<RenderWorker>,
    find: Weak<FindWorker>,
}

impl WeakController {
    fn upgrade(&self) -> Option<JadawelController> {
        Some(JadawelController {
            state: self.state.upgrade()?,
            worker: self.worker.upgrade()?,
            find: self.find.upgrade()?,
        })
    }
}

/// Thread-safe handle binding [`ViewerState`] to a [`JadawelWindow`].
#[derive(Clone)]
pub struct JadawelController {
    state: Arc<Mutex<ViewerState>>,
    worker: Arc<RenderWorker>,
    find: Arc<FindWorker>,
}

impl JadawelController {
    pub fn new(workbook: Workbook) -> Self {
        Self::with_clipboard(workbook, Arc::new(SystemClipboard))
    }

    pub fn with_clipboard(workbook: Workbook, clipboard: Arc<dyn ClipboardProvider>) -> Self {
        Self::with_thread_spawner(workbook, clipboard, &OsThreads)
    }

    /// Like [`JadawelController::with_clipboard`], starting the background threads
    /// through `spawner`. A thread that cannot be started is not fatal: without the
    /// render worker every frame is rasterized synchronously on the calling thread, and
    /// without the find worker a search scans a bounded number of batches there.
    ///
    /// `spawner` must honour the [`ThreadSpawner`] contract: each body gets a thread
    /// of its own, starts promptly, and is never run on the calling thread.
    pub fn with_thread_spawner(
        workbook: Workbook,
        clipboard: Arc<dyn ClipboardProvider>,
        spawner: &dyn ThreadSpawner,
    ) -> Self {
        let state = ViewerState::with_clipboard(workbook, clipboard);
        let worker = Arc::new(RenderWorker::spawn(Arc::clone(&state.renderer), spawner));
        Self {
            state: Arc::new(Mutex::new(state)),
            worker,
            find: Arc::new(FindWorker::spawn(spawner)),
        }
    }

    /// A controller whose find worker thread could not be started. Find then scans a
    /// bounded number of batches on the calling thread. For tests of that fallback.
    #[doc(hidden)]
    pub fn without_find_thread(workbook: Workbook, clipboard: Arc<dyn ClipboardProvider>) -> Self {
        Self::with_thread_spawner(workbook, clipboard, &NoFindThread)
    }

    fn downgrade(&self) -> WeakController {
        WeakController {
            state: Arc::downgrade(&self.state),
            worker: Arc::downgrade(&self.worker),
            find: Arc::downgrade(&self.find),
        }
    }

    /// Starts (or restarts) the search for the state's current query on the find worker
    /// thread and returns immediately. `win`, when given, is repainted as matches arrive.
    ///
    /// Safe to call from several threads at once: the search that ends up running is the
    /// one with the newest generation.
    pub fn restart_find(&self, win: Option<&JadawelWindow>) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let generation = st.reset_find();
        if st.find_complete {
            // Empty query: nothing to scan, but a running scan must stop.
            self.find.supersede(generation);
            return;
        }
        if !self.find.alive {
            // No worker thread: scan a bounded number of batches here instead of
            // leaving the search "in progress" forever.
            let mut batches = 0usize;
            while st.continue_find_batch() {
                batches += 1;
                if batches >= FIND_SYNC_FALLBACK_BATCHES {
                    // Marks the scan incomplete: the rest of the sheet was not read.
                    st.cancel_find();
                    break;
                }
            }
            return;
        }
        // Queued while the state is still locked, so the order in which racing callers
        // took their generation is the order in which their jobs are queued.
        self.find.enqueue(FindJob {
            generation,
            workbook: Arc::clone(&st.workbook),
            sheet: st.active_sheet,
            query: st.find_query.clone(),
            ctrl: self.downgrade(),
            window: win.map(|w| w.as_weak()),
        });
    }

    /// Sets the Find query and searches for it in the background.
    pub fn find(&self, query: &str, win: Option<&JadawelWindow>) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.find_query = query.to_string();
        }
        self.restart_find(win);
    }

    /// Stops the running search, keeping the matches found so far. Dropping the last
    /// controller (closing the viewer) stops it as well.
    pub fn cancel_find(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let generation = st.cancel_find();
        self.find.supersede(generation);
    }

    /// Blocks until the background search is idle, or `timeout` passes. Returns `true`
    /// when it is idle. Meant for tests and for hosts that export results.
    ///
    /// Do not call this while holding the [`JadawelController::state`] mutex: the
    /// worker needs it to deliver each batch, so the wait could only time out.
    pub fn wait_for_find(&self, timeout: std::time::Duration) -> bool {
        self.find.wait_idle(timeout)
    }

    /// Thread on which the most recent search scanned cells, if one has run.
    pub fn find_scan_thread(&self) -> Option<std::thread::ThreadId> {
        self.find.last_scan_thread()
    }

    /// Test hook: `Some(n)` lets the find worker scan `n` more batches and then wait;
    /// `None` (the default) lets it run freely.
    #[doc(hidden)]
    pub fn set_find_batch_allowance(&self, allowance: Option<u64>) {
        self.find.set_batch_allowance(allowance);
    }

    /// Test hook: batches the find worker has scanned and delivered so far.
    #[doc(hidden)]
    pub fn find_batches_run(&self) -> u64 {
        self.find.batches_run()
    }

    /// Test hook: blocks until the find worker has delivered `count` batches in total.
    #[doc(hidden)]
    pub fn wait_for_find_batches(&self, count: u64, timeout: std::time::Duration) -> bool {
        self.find.wait_batches_run(count, timeout)
    }

    /// Finished frames that were discarded on the UI thread because a newer frame had
    /// been requested by the time they were about to be shown.
    pub fn stale_frames_discarded(&self) -> u64 {
        self.worker.stale_frames()
    }

    /// Test hook: finished frames handed to the UI event loop so far (shown or not).
    #[doc(hidden)]
    pub fn frames_posted(&self) -> u64 {
        self.worker.posted_frames()
    }

    /// Generation of the newest frame requested (asynchronously or synchronously).
    /// Together with [`JadawelController::applied_frame_generation`] it tells whether
    /// the picture on screen is the one last asked for.
    pub fn latest_frame_generation(&self) -> u64 {
        self.worker.latest_generation()
    }

    /// Generation of the frame last assigned to the window on the UI thread.
    pub fn applied_frame_generation(&self) -> u64 {
        self.worker.applied_generation()
    }

    /// Frames rasterized synchronously on the calling thread: the first frame of a
    /// window, and every frame when the render worker thread could not be started.
    pub fn sync_frames_rendered(&self) -> u64 {
        self.worker.sync_frames()
    }

    /// `false` when the render worker thread could not be started.
    pub fn has_render_thread(&self) -> bool {
        self.worker.alive
    }

    pub fn state(&self) -> &Arc<Mutex<ViewerState>> {
        &self.state
    }

    /// Number of frames rasterized by the background worker thread.
    pub fn worker_completed_frames(&self) -> u64 {
        self.worker.completed_frames()
    }

    /// Updates lightweight UI properties synchronously on the UI thread (no rasterization).
    pub fn sync_properties_to_window(&self, win: &JadawelWindow) {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        win.set_restart_view(grid_place(
            "viewer",
            st.active_sheet,
            &st.viewport,
            st.dark_theme,
            st.ui_rtl,
        ));
        win.set_workbook_title(SharedString::from(st.workbook.title.as_str()));
        win.set_dark_theme(st.dark_theme);
        win.set_ui_rtl(st.ui_rtl);
        win.set_sheet_rtl(st.current_sheet().right_to_left);
        win.set_active_sheet(st.active_sheet as i32);
        win.set_zoom_label(SharedString::from(format!(
            "{}%",
            (st.viewport.zoom * 100.0).round() as i32
        )));

        let (cell_ref, formula_text, is_formula) = st.active_formula_bar();
        win.set_active_cell_ref(SharedString::from(cell_ref));
        win.set_formula_text(SharedString::from(formula_text));
        win.set_is_formula(is_formula);
        win.set_status_text(SharedString::from(st.status_summary()));

        let find_status = if st.find_query.is_empty() {
            String::new()
        } else if st.viewport.find_matches.is_empty() {
            if !st.find_complete {
                "...".to_string()
            } else if st.find_scan_incomplete {
                // The scan stopped early: none found so far, not none in the sheet.
                "0 / 0+".to_string()
            } else {
                "0 / 0".to_string()
            }
        } else if st.find_complete && !st.find_capped && !st.find_scan_incomplete {
            format!(
                "{} / {}",
                st.find_index.unwrap_or(0) + 1,
                st.viewport.find_matches.len()
            )
        } else {
            format!(
                "{} / {}+",
                st.find_index.unwrap_or(0) + 1,
                st.viewport.find_matches.len()
            )
        };
        win.set_find_status(SharedString::from(find_status));

        let tabs: Vec<SheetTabItem> = st
            .workbook
            .sheets
            .iter()
            .enumerate()
            .map(|(idx, s)| SheetTabItem {
                name: SharedString::from(s.name.as_str()),
                rtl: s.right_to_left,
                active: idx == st.active_sheet,
            })
            .collect();
        win.set_sheet_tabs(ModelRc::from(Rc::new(VecModel::from(tabs))));

        let max_x = st.max_scroll_x();
        let max_y = st.max_scroll_y();
        win.set_scroll_x_ratio(if max_x > 0.0 {
            (st.viewport.scroll_x / max_x) as f32
        } else {
            0.0
        });
        win.set_scroll_y_ratio(if max_y > 0.0 {
            (st.viewport.scroll_y / max_y) as f32
        } else {
            0.0
        });
        let total_w = st.layout.total_width().max(1.0);
        let total_h = st.layout.total_height().max(1.0);
        win.set_thumb_x_ratio(
            ((st.viewport.width as f64 / st.viewport.zoom as f64) / total_w).clamp(0.05, 1.0)
                as f32,
        );
        win.set_thumb_y_ratio(
            ((st.viewport.height as f64 / st.viewport.zoom as f64) / total_h).clamp(0.05, 1.0)
                as f32,
        );
    }

    /// Enqueues a coalesced rasterization job on the background worker thread. When
    /// that thread could not be started the frame is rasterized here instead, so the
    /// grid keeps following scrolling, zooming and sheet switches.
    pub fn request_render(&self, win: &JadawelWindow) {
        if !self.worker.alive {
            self.sync_to_window(win);
            return;
        }
        self.sync_properties_to_window(win);
        let job = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            RenderJob {
                generation: 0,
                workbook: Arc::clone(&st.workbook),
                active_sheet: st.active_sheet,
                layout: Arc::clone(&st.layout),
                viewport: st.viewport.clone(),
                dark_theme: st.dark_theme,
                window: win.as_weak(),
            }
        };
        self.worker.enqueue(job);
    }

    /// Synchronizes all reactive Slint properties & renders the virtualized grid
    /// synchronously (used for the initial frame so startup has zero flicker).
    ///
    /// The frame painted here is newer than everything requested before it, so frames
    /// of the background worker that are still waiting, being rasterized, or already
    /// queued for the UI thread are discarded instead of being painted over it.
    pub fn sync_to_window(&self, win: &JadawelWindow) {
        self.sync_properties_to_window(win);
        let generation = self.worker.supersede();
        let (img, truncated) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let frame = st.render_slint_frame();
            st.frame_truncated = frame.1;
            frame
        };
        win.set_grid_image(img);
        win.set_frame_truncated(truncated);
        self.worker
            .shared
            .applied_generation
            .store(generation, Ordering::Release);
        self.worker
            .shared
            .sync_frames
            .fetch_add(1, Ordering::Release);
    }

    /// Wires all UI callbacks on `win` to this controller.
    pub fn bind_window(&self, win: &JadawelWindow) {
        let _ = self.bind_window_inner(win, None);
    }

    /// Wires all UI callbacks on `win` to this controller using an injected
    /// [`crate::update::UpdateBackend`] and exit hook in the single production
    /// lifecycle (for integration tests).
    pub fn bind_window_with_update_backend(
        &self,
        win: &JadawelWindow,
        config: maktab_kit::update::UpdateConfig,
        installed: bool,
        backend: Arc<dyn crate::update::UpdateBackend>,
        on_exit: Arc<dyn Fn(&JadawelWindow) + Send + Sync + 'static>,
    ) -> Rc<crate::update::UpdateHandle> {
        self.bind_window_inner(win, Some((config, installed, backend, on_exit)))
            .expect("injected updater always returns a handle")
    }

    #[allow(clippy::type_complexity)]
    fn bind_window_inner(
        &self,
        win: &JadawelWindow,
        injected: Option<(
            maktab_kit::update::UpdateConfig,
            bool,
            Arc<dyn crate::update::UpdateBackend>,
            Arc<dyn Fn(&JadawelWindow) + Send + Sync + 'static>,
        )>,
    ) -> Option<Rc<crate::update::UpdateHandle>> {
        self.sync_to_window(win);
        let updater = match injected {
            Some((config, installed, backend, on_exit)) => Some(
                crate::update::attach_viewer_with_backend(win, config, installed, backend, on_exit),
            ),
            None => crate::update::attach_viewer(win),
        };
        let weak_banner = win.as_weak();
        win.on_focus_update_banner(move || {
            if let Some(w) = weak_banner.upgrade() {
                crate::chrome::focus_update_banner_window(&w);
            }
        });
        let weak_close = win.as_weak();
        let updater_close = updater.clone();
        win.window().on_close_requested(move || {
            if let Some(w) = weak_close.upgrade() {
                if w.get_update_installing() {
                    tracing::warn!(
                        "ignoring viewer window close while update installation is in progress"
                    );
                    return slint::CloseRequestResponse::KeepWindowShown;
                }
            }
            if let Some(updater) = &updater_close {
                updater.shutdown();
            }
            slint::CloseRequestResponse::HideWindow
        });

        macro_rules! wire_async {
            ($cb:ident, |$st:ident, $w:ident $(, $arg:ident)*| $body:block) => {{
                let ctrl = self.clone();
                let weak = win.as_weak();
                win.$cb(move |$($arg),*| {
                    {
                        let mut $st = ctrl.state.lock().unwrap_or_else(|e| e.into_inner());
                        $body
                    }
                    if let Some($w) = weak.upgrade() {
                        ctrl.request_render(&$w);
                    }
                });
            }};
        }

        wire_async!(on_viewport_resized, |st, _w, width, height| {
            st.resize_viewport(width, height);
        });
        wire_async!(on_pointer_down, |st, _w, x, y, shift| {
            st.pointer_down(x, y, shift);
        });
        wire_async!(on_pointer_move, |st, _w, x, y| {
            st.pointer_move(x, y);
        });
        wire_async!(on_pointer_up, |st, _w| {
            st.pointer_up();
        });
        wire_async!(on_wheel_scroll, |st, _w, dx, dy, ctrl_key| {
            if ctrl_key {
                let factor = if dy > 0.0 { 1.1 } else { 0.9 };
                let z = st.viewport.zoom * factor;
                st.set_zoom(z);
            } else {
                st.scroll_by(dx as f64, dy as f64);
            }
        });
        wire_async!(on_scroll_x_to, |st, _w, ratio| {
            st.scroll_x_ratio(ratio);
        });
        wire_async!(on_scroll_y_to, |st, _w, ratio| {
            st.scroll_y_ratio(ratio);
        });
        {
            let ctrl = self.clone();
            let weak = win.as_weak();
            win.on_select_sheet(move |idx| {
                let search_again = {
                    let mut st = ctrl.state.lock().unwrap_or_else(|e| e.into_inner());
                    let before = st.active_sheet;
                    if idx >= 0 {
                        st.select_sheet(idx as usize);
                    }
                    st.active_sheet != before && !st.find_query.trim().is_empty()
                };
                let win = weak.upgrade();
                if search_again {
                    // The query now applies to the new sheet; scan it in the background.
                    ctrl.restart_find(win.as_ref());
                }
                if let Some(w) = win {
                    ctrl.request_render(&w);
                }
            });
        }
        wire_async!(on_zoom_in, |st, _w| {
            let z = (st.viewport.zoom + 0.15).min(2.5);
            st.set_zoom(z);
        });
        wire_async!(on_zoom_out, |st, _w| {
            let z = (st.viewport.zoom - 0.15).max(0.5);
            st.set_zoom(z);
        });
        wire_async!(on_zoom_reset, |st, _w| {
            st.set_zoom(1.0);
        });
        wire_async!(on_toggle_theme, |st, _w| {
            st.dark_theme = !st.dark_theme;
        });
        wire_async!(on_toggle_ui_rtl, |st, _w| {
            st.ui_rtl = !st.ui_rtl;
        });
        {
            let ctrl = self.clone();
            let weak = win.as_weak();
            win.on_copy_tsv(move || {
                let tsv = {
                    let mut st = ctrl.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.copy_selection_tsv()
                };
                if let Some(w) = weak.upgrade() {
                    w.set_last_copied_tsv(SharedString::from(tsv));
                    ctrl.sync_properties_to_window(&w);
                }
            });
        }
        {
            let ctrl = self.clone();
            let weak = win.as_weak();
            win.on_find_changed(move |query| {
                // Only hands the query to the find worker: no cell is examined here.
                let win = weak.upgrade();
                ctrl.find(query.as_str(), win.as_ref());
                if let Some(w) = win {
                    ctrl.request_render(&w);
                }
            });
        }
        wire_async!(on_find_next, |st, _w| {
            st.find_step(true);
        });
        wire_async!(on_find_prev, |st, _w| {
            st.find_step(false);
        });
        wire_async!(on_key_navigate, |st, _w, dir, shift| {
            st.key_navigate(dir.as_str(), shift);
        });
        updater
    }
}

/// Builds a rich bilingual (Arabic RTL + English LTR) demonstration workbook
/// showcasing formulas, Hijri dates, freeze panes, merged headers, and charts.
pub fn demo_workbook() -> Workbook {
    let mut wb = Workbook::new("Jadawel Demo — جداول", SourceFormat::Xlsx);

    let thin = |c: Color| {
        let e = BorderEdge {
            style: BorderLineStyle::Thin,
            color: Some(c),
        };
        Borders {
            left: e,
            right: e,
            top: e,
            bottom: e,
        }
    };

    let s_banner = wb.add_style(CellStyle {
        font: FontStyle {
            family: "Noto Naskh Arabic".into(),
            size_pt: 14.0,
            bold: true,
            color: Some(Color::rgb(255, 255, 255)),
            ..Default::default()
        },
        fill: FillStyle {
            background: Some(Color::rgb(42, 0, 224)),
        },
        borders: thin(Color::rgb(34, 18, 122)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            reading_order: 2,
            ..Default::default()
        },
        num_fmt_id: 0,
        num_fmt_code: None,
        ..Default::default()
    });
    let s_hdr = wb.add_style(CellStyle {
        font: FontStyle {
            bold: true,
            color: Some(Color::rgb(34, 18, 122)),
            ..Default::default()
        },
        fill: FillStyle {
            background: Some(Color::rgb(221, 212, 255)),
        },
        borders: thin(Color::rgb(160, 150, 196)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 0,
        num_fmt_code: None,
        ..Default::default()
    });
    let s_sar = wb.add_style(CellStyle {
        borders: thin(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 164,
        num_fmt_code: Some("#,##0.00 \"ر.س\"".into()),
        ..Default::default()
    });
    let s_hijri = wb.add_style(CellStyle {
        borders: thin(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            reading_order: 2,
            ..Default::default()
        },
        num_fmt_id: 165,
        num_fmt_code: Some("[$-170401]d mmmm yyyy".into()),
        ..Default::default()
    });
    let s_usd = wb.add_style(CellStyle {
        borders: thin(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 8,
        num_fmt_code: Some("$#,##0.00;[Red]($#,##0.00)".into()),
        ..Default::default()
    });
    let s_pct = wb.add_style(CellStyle {
        borders: thin(Color::rgb(210, 206, 220)),
        alignment: Alignment {
            horizontal: HorizontalAlign::Center,
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 10,
        num_fmt_code: Some("0.0%".into()),
        ..Default::default()
    });
    let s_total = wb.add_style(CellStyle {
        font: FontStyle {
            bold: true,
            ..Default::default()
        },
        fill: FillStyle {
            background: Some(Color::rgb(238, 236, 242)),
        },
        borders: thin(Color::rgb(42, 0, 224)),
        alignment: Alignment {
            vertical: VerticalAlign::Center,
            ..Default::default()
        },
        num_fmt_id: 164,
        num_fmt_code: Some("#,##0.00 \"ر.س\"".into()),
        ..Default::default()
    });

    // Sheet 1: Arabic RTL
    let mut ar = Sheet::new("تقرير المبيعات");
    ar.right_to_left = true;
    ar.freeze_panes = FreezePanes {
        frozen_rows: 2,
        frozen_cols: 1,
    };
    ar.columns.insert(
        0,
        ColumnSpec {
            width_px: Some(150.0),
            hidden: false,
            default_style_id: None,
        },
    );
    ar.columns.insert(
        1,
        ColumnSpec {
            width_px: Some(140.0),
            hidden: false,
            default_style_id: None,
        },
    );
    ar.columns.insert(
        2,
        ColumnSpec {
            width_px: Some(135.0),
            hidden: false,
            default_style_id: None,
        },
    );
    ar.columns.insert(
        3,
        ColumnSpec {
            width_px: Some(135.0),
            hidden: false,
            default_style_id: None,
        },
    );
    ar.columns.insert(
        4,
        ColumnSpec {
            width_px: Some(100.0),
            hidden: false,
            default_style_id: None,
        },
    );
    ar.rows.insert(
        0,
        RowSpec {
            height_px: Some(36.0),
            hidden: false,
            default_style_id: None,
        },
    );
    ar.rows.insert(
        1,
        RowSpec {
            height_px: Some(28.0),
            hidden: false,
            default_style_id: None,
        },
    );
    ar.merged_cells.push(MergedRange {
        start_row: 0,
        start_col: 0,
        end_row: 0,
        end_col: 4,
    });
    ar.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text("ملخص مبيعات الفروع — رمضان 1447 هـ".into()),
            style_id: s_banner,
            ..Default::default()
        },
    );
    for (c, h) in ["الفرع", "التاريخ الهجري", "المبيعات", "المصروفات", "الهامش"]
        .iter()
        .enumerate()
    {
        ar.set_cell(
            1,
            c as u32,
            Cell {
                value: CellValue::Text((*h).into()),
                style_id: s_hdr,
                ..Default::default()
            },
        );
    }
    for (i, (b, f, sales, cost)) in [
        ("فرع الرياض", "HIJRI.DATE(1447, 9, 1)", 148_500.0, 62_300.0),
        ("فرع جدة", "HIJRI.DATE(1447, 9, 5)", 119_200.0, 51_800.0),
        ("فرع الدمام", "HIJRI.DATE(1447, 9, 10)", 94_750.0, 40_100.0),
    ]
    .iter()
    .enumerate()
    {
        let r = (i + 2) as u32;
        ar.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text((*b).into()),
                ..Default::default()
            },
        );
        ar.set_cell(
            r,
            1,
            Cell {
                formula: Some((*f).into()),
                style_id: s_hijri,
                ..Default::default()
            },
        );
        ar.set_cell(
            r,
            2,
            Cell {
                value: CellValue::Number(*sales),
                style_id: s_sar,
                ..Default::default()
            },
        );
        ar.set_cell(
            r,
            3,
            Cell {
                value: CellValue::Number(*cost),
                style_id: s_sar,
                ..Default::default()
            },
        );
        ar.set_cell(
            r,
            4,
            Cell {
                formula: Some(format!("(C{}-D{})/C{}", r + 1, r + 1, r + 1).into()),
                style_id: s_pct,
                ..Default::default()
            },
        );
    }
    ar.set_cell(
        5,
        0,
        Cell {
            value: CellValue::Text("الإجمالي".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    ar.set_cell(
        5,
        1,
        Cell {
            formula: Some("HIJRI.TEXT(B3, \"ar\")".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    ar.set_cell(
        5,
        2,
        Cell {
            formula: Some("SUM(C3:C5)".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    ar.set_cell(
        5,
        3,
        Cell {
            formula: Some("SUM(D3:D5)".into()),
            style_id: s_total,
            ..Default::default()
        },
    );
    ar.set_cell(
        5,
        4,
        Cell {
            formula: Some("(C6-D6)/C6".into()),
            style_id: s_pct,
            ..Default::default()
        },
    );
    ar.set_cell(
        6,
        0,
        Cell {
            value: CellValue::Text("بوابة التقارير".into()),
            hyperlink: Some(Arc::new(Hyperlink {
                target: "https://example.test".into(),
                display: Some("بوابة التقارير".into()),
                tooltip: None,
                is_external: true,
            })),
            ..Default::default()
        },
    );
    ar.charts.push(ChartModel {
        title: Some("مبيعات الفروع".into()),
        kind: ChartKind::Column,
        series: vec![ChartSeries {
            name: Some("المبيعات".into()),
            cached_categories: vec!["الرياض".into(), "جدة".into(), "الدمام".into()],
            cached_values: vec![148_500.0, 119_200.0, 94_750.0],
            ..Default::default()
        }],
        show_legend: true,
        anchor: DrawingAnchor {
            from_row: 7,
            from_col: 0,
            to_row: 13,
            to_col: 2,
            width_px: None,
            height_px: None,
        },
    });
    ar.images.push(ImagePlaceholder {
        name: "شعار".into(),
        description: Some("PNG".into()),
        target_part: None,
        anchor: DrawingAnchor {
            from_row: 7,
            from_col: 3,
            to_row: 11,
            to_col: 4,
            width_px: None,
            height_px: None,
        },
    });

    // Sheet 2: English LTR
    let mut en = Sheet::new("Q1 Summary");
    en.freeze_panes = FreezePanes {
        frozen_rows: 2,
        frozen_cols: 1,
    };
    en.columns.insert(
        0,
        ColumnSpec {
            width_px: Some(140.0),
            hidden: false,
            default_style_id: None,
        },
    );
    en.columns.insert(
        1,
        ColumnSpec {
            width_px: Some(125.0),
            hidden: false,
            default_style_id: None,
        },
    );
    en.columns.insert(
        2,
        ColumnSpec {
            width_px: Some(125.0),
            hidden: false,
            default_style_id: None,
        },
    );
    en.columns.insert(
        3,
        ColumnSpec {
            width_px: Some(125.0),
            hidden: false,
            default_style_id: None,
        },
    );
    en.rows.insert(
        0,
        RowSpec {
            height_px: Some(36.0),
            hidden: false,
            default_style_id: None,
        },
    );
    en.merged_cells.push(MergedRange {
        start_row: 0,
        start_col: 0,
        end_row: 0,
        end_col: 3,
    });
    en.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text("Q1 2026 Financial Summary".into()),
            style_id: s_banner,
            ..Default::default()
        },
    );
    for (c, h) in ["Region", "Revenue", "Expenses", "Net Income"]
        .iter()
        .enumerate()
    {
        en.set_cell(
            1,
            c as u32,
            Cell {
                value: CellValue::Text((*h).into()),
                style_id: s_hdr,
                ..Default::default()
            },
        );
    }
    en.set_cell(
        2,
        0,
        Cell {
            value: CellValue::Text("MENA".into()),
            ..Default::default()
        },
    );
    en.set_cell(
        2,
        1,
        Cell {
            value: CellValue::Number(198_500.0),
            style_id: s_usd,
            ..Default::default()
        },
    );
    en.set_cell(
        2,
        2,
        Cell {
            value: CellValue::Number(89_200.0),
            style_id: s_usd,
            ..Default::default()
        },
    );
    en.set_cell(
        2,
        3,
        Cell {
            formula: Some("B3-C3".into()),
            style_id: s_usd,
            ..Default::default()
        },
    );
    en.set_cell(
        3,
        0,
        Cell {
            value: CellValue::Text("APAC Pilot".into()),
            ..Default::default()
        },
    );
    en.set_cell(
        3,
        1,
        Cell {
            value: CellValue::Number(52_000.0),
            style_id: s_usd,
            ..Default::default()
        },
    );
    en.set_cell(
        3,
        2,
        Cell {
            value: CellValue::Number(64_500.0),
            style_id: s_usd,
            ..Default::default()
        },
    );
    en.set_cell(
        3,
        3,
        Cell {
            formula: Some("B4-C4".into()),
            style_id: s_usd,
            ..Default::default()
        },
    );

    wb.sheets.push(ar);
    wb.sheets.push(en);
    let _ = recalculate_workbook(&mut wb, &EvalLimits::default());
    wb
}

#[test]
fn reopen_after_update() {
    use maktab_kit::update::{reopen, UpdateConfig};
    let dir = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("grid-restart-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("جدول جديد.xlsx");
    let book = demo_workbook();
    jadawel_core::write::save_xlsx_atomic(&book, &path, None, true).unwrap();
    let cfg = UpdateConfig::with_dirs(
        "Jadawel",
        "Jadawel",
        "2",
        "https://example.org",
        [0; 32],
        dir.join("bin"),
        dir.clone(),
    );
    let v = Viewport {
        zoom: 1.5,
        selection: Some(SelectionRange::single(2, 3)),
        ..Default::default()
    };
    let data = grid_place("viewer", 0, &v, true, false);
    reopen::handoff(&cfg, "2", Some((path.clone(), data.to_string())), || Ok(()))
        .unwrap()
        .accepted();
    let (file, view) = reopen::startup(&cfg, false).unwrap();
    assert_eq!(file, path);
    let mut state = ViewerState::new(jadawel_core::parse_file(&file, &Default::default()).unwrap());
    state.resume_view(&view);
    assert_eq!(state.viewport.zoom, 1.5);
    assert_eq!(state.viewport.selection.unwrap().focus_col, 3);
    assert!(state.dark_theme);
    std::fs::remove_file(path).unwrap();
}
