//! The Jadawel editor window, and what a host needs to embed the read-only
//! `JadawelViewer` component (`ui/viewer.slint`): [`ViewerState`].

slint::include_modules!();
maktab_kit::print_window!(JadawelEditor);

/// Use the kit's existing variable font for documents that request Alexandria.
fn register_document_font() {
    jadawel_render::register_alexandria(ALEXANDRIA)
        .expect("the kit must provide the Alexandria variable font");
}

#[cfg(test)]
#[path = "../tests/support/platform.rs"]
mod test_backend;

pub mod chrome;
mod composing;
pub mod data;
mod download_mark;
mod editor;
pub mod format_pref;
#[cfg(feature = "winit")]
pub mod leaving;
mod loss_text;
mod password;
pub mod print;
pub mod recent;
pub mod region;
pub mod reopen;
mod save_text;
pub mod shared;
mod text_import;
use maktab_kit::store;
pub mod update;
pub use editor::{
    bind_editor, bind_editor_with_clipboard, bind_editor_with_desktop,
    bind_editor_with_update_backend, bind_opened, keep_last_copy, keep_unsaved_work_in,
    open_editor_file, OpenedFile,
};
#[cfg(feature = "cloud")]
pub use editor::{
    bind_shared_workbook, ApprovedCheckpoint, AxisOrder, RemoteUpdate, SharedDocument,
    SharedEditor, SharedError, SharedState,
};

#[cfg(not(target_os = "macos"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tracing::{debug, trace, warn};

use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::layout::{GridLayout, SelectionRange, Viewport};
use jadawel_core::model::{
    format_cell_ref, Alignment, BorderEdge, BorderLineStyle, Borders, Cell, CellStyle, CellValue,
    ChartKind, ChartModel, ChartSeries, Color, ColumnSpec, DrawingAnchor, FillStyle, FontStyle,
    FreezePanes, HorizontalAlign, Hyperlink, ImagePlaceholder, MergedRange, RowSpec, Sheet,
    SourceFormat, VerticalAlign, Workbook,
};
use jadawel_core::{parse_bytes, Result, SecurityLimits};
use jadawel_render::{RenderTheme, Renderer};

const FIND_BATCH_CELLS: usize = 2_000;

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

/// Abstraction over the OS clipboard so desktop builds write to the real system clipboard
/// while headless tests can inspect writes deterministically.
pub trait ClipboardProvider: Send + Sync {
    fn set_text(&self, text: &str) -> std::result::Result<(), String>;

    /// Write a table as HTML, and as `text` for apps that take nothing else.
    fn set_table(&self, text: &str, _html: &str) -> std::result::Result<(), String> {
        self.set_text(text)
    }

    /// What there is to paste. Empty if a provider can only write.
    fn read(&self) -> std::result::Result<ClipboardContent, String> {
        Ok(ClipboardContent::default())
    }
}

/// One copy, in each form that a sheet can read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipboardContent {
    pub text: Option<String>,
    pub html: Option<String>,
    /// `XML Spreadsheet`, which Excel for Windows offers.
    pub spreadsheet: Option<String>,
    /// There was an `XML Spreadsheet`, but it could not be read.
    pub spreadsheet_unread: bool,
}

/// The most of one form that is read. A larger one is passed over.
const MAX_CLIPBOARD_BYTES: usize = 32 * 1024 * 1024;

/// Real OS clipboard backed by `arboard`.
pub struct SystemClipboard;

impl SystemClipboard {
    /// On X11 and Wayland what was copied is gone once the last handle closes, so one
    /// stays open there.
    fn with<T>(
        f: impl FnOnce(&mut arboard::Clipboard) -> std::result::Result<T, arboard::Error>,
    ) -> std::result::Result<T, String> {
        let open = || arboard::Clipboard::new().map_err(|e| format!("clipboard init: {e}"));
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            static KEPT: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);
            let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
            if kept.is_none() {
                *kept = Some(open()?);
            }
            let clipboard = kept.as_mut().expect("opened above");
            f(clipboard).map_err(|e| format!("clipboard: {e}"))
        }
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        f(&mut open()?).map_err(|e| format!("clipboard: {e}"))
    }
}

impl ClipboardProvider for SystemClipboard {
    fn set_text(&self, text: &str) -> std::result::Result<(), String> {
        Self::with(|cb| cb.set_text(text))
    }

    fn set_table(&self, text: &str, html: &str) -> std::result::Result<(), String> {
        Self::with(|cb| cb.set_html(html, Some(text)))
    }

    fn read(&self) -> std::result::Result<ClipboardContent, String> {
        #[cfg(target_os = "macos")]
        return read_clipboard();
        #[cfg(not(target_os = "macos"))]
        {
            // Reading asks the app that copied, which may have stopped answering. The
            // window must not wait for it, nor start another read on top of that one.
            static READING: AtomicBool = AtomicBool::new(false);
            #[cfg(unix)]
            Self::with(|_| Ok(()))?;
            if READING.swap(true, Ordering::AcqRel) {
                return Err("clipboard: the last read has not ended".into());
            }
            let (send, receive) = std::sync::mpsc::channel();
            let reader = std::thread::Builder::new()
                .name("clipboard".into())
                .spawn(move || {
                    let content = read_clipboard();
                    READING.store(false, Ordering::Release);
                    let _ = send.send(content);
                });
            if let Err(error) = reader {
                READING.store(false, Ordering::Release);
                return Err(format!("clipboard: {error}"));
            }
            receive
                .recv_timeout(CLIPBOARD_WAIT)
                .unwrap_or_else(|_| Err("clipboard: no answer from the other app".into()))
        }
    }
}

/// How long a paste waits for the app that the copy comes from.
#[cfg(not(target_os = "macos"))]
const CLIPBOARD_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(windows)]
fn read_clipboard() -> std::result::Result<ClipboardContent, String> {
    use clipboard_win::{formats::CF_UNICODETEXT, raw, register_format, Clipboard};
    let _open = Clipboard::new_attempts(10).map_err(|e| format!("clipboard open: {e}"))?;
    let format = |name: &str| register_format(name).map(|format| format.get());
    let bytes = |name: &str| {
        let format = format(name)?;
        raw::size(format).filter(|size| size.get() <= MAX_CLIPBOARD_BYTES)?;
        let mut bytes = Vec::new();
        raw::get_vec(format, &mut bytes).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        Some(text.trim_end_matches('\0').to_owned())
    };
    let text = raw::size(CF_UNICODETEXT)
        .filter(|size| size.get() <= MAX_CLIPBOARD_BYTES)
        .and_then(|_| {
            let mut text = Vec::new();
            raw::get_string(&mut text).ok()?;
            String::from_utf8(text).ok()
        });
    const XML: &str = "XML Spreadsheet";
    let spreadsheet = bytes(XML);
    Ok(ClipboardContent {
        text,
        html: bytes("HTML Format").map(|raw| html_page(&raw).to_owned()),
        spreadsheet_unread: spreadsheet.is_none() && format(XML).is_some_and(raw::is_format_avail),
        spreadsheet,
    })
}

#[cfg(not(windows))]
fn read_clipboard() -> std::result::Result<ClipboardContent, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("clipboard init: {e}"))?;
    html_and_text(|form| match form {
        Form::Html => clipboard.get().html(),
        Form::Text => clipboard.get_text(),
    })
}

/// The forms that `arboard` can read.
#[cfg(any(test, not(windows)))]
#[derive(Clone, Copy, PartialEq)]
enum Form {
    Html,
    Text,
}

/// Some programs on X11, such as `xclip`, answer each request with the one type they have.
/// For a form they lack, `arboard` then gives an error instead of saying that it is not there.
/// The same happens to a form that they do have if they copy while text is being read, as
/// `arboard` asks for text under several names. So the whole read is tried again before
/// such a form counts as missing. Other errors stay errors.
///
/// An app that was stuck first answers the requests that nobody waits for any more, and
/// the next read may take those answers for its own. So a read that finds nothing is tried
/// again too, unless the app is slow to answer.
#[cfg(any(test, not(windows)))]
fn html_and_text(
    mut get: impl FnMut(Form) -> std::result::Result<String, arboard::Error>,
) -> std::result::Result<ClipboardContent, String> {
    use arboard::Error;
    const TRIES: usize = 5;
    let started = std::time::Instant::now();
    let other_type = |error: &Error| matches!(error, Error::Unknown { description } if description.contains("incorrect type"));
    let mut tries = 0;
    loop {
        tries += 1;
        let html = get(Form::Html).ok();
        let text = match get(Form::Text) {
            Ok(text) => Some(text),
            // A table will do.
            Err(_) if html.is_some() => None,
            Err(Error::ContentNotAvailable | Error::ConversionFailure) => None,
            Err(error) if other_type(&error) => None,
            Err(error) => return Err(format!("clipboard: {error}")),
        };
        let again = tries < TRIES && started.elapsed() < std::time::Duration::from_secs(1);
        if html.is_none() && text.is_none() && again {
            std::thread::sleep(std::time::Duration::from_millis(20));
            continue;
        }
        let small = |form: &String| form.len() <= MAX_CLIPBOARD_BYTES;
        return Ok(ClipboardContent {
            html: html.filter(small),
            text: text.filter(small),
            ..Default::default()
        });
    }
}

/// The page itself, with its styles, from the format that Windows apps share. The lines
/// before it only say where its parts are.
#[cfg_attr(not(windows), allow(dead_code))]
fn html_page(raw: &str) -> &str {
    raw.find('<').map_or("", |start| &raw[start..])
}

/// In-memory clipboard implementation for deterministic unit & UI tests.
#[derive(Default)]
pub struct MemoryClipboard {
    writes: Mutex<Vec<String>>,
    content: Mutex<ClipboardContent>,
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

    /// Stand in for a copy from another app.
    pub fn put(&self, content: ClipboardContent) {
        *self.content.lock().unwrap_or_else(|e| e.into_inner()) = content;
    }
}

impl ClipboardProvider for MemoryClipboard {
    fn set_text(&self, text: &str) -> std::result::Result<(), String> {
        self.writes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(text.to_owned());
        self.put(ClipboardContent {
            text: Some(text.to_owned()),
            ..Default::default()
        });
        Ok(())
    }

    fn set_table(&self, text: &str, html: &str) -> std::result::Result<(), String> {
        self.set_text(text)?;
        self.put(ClipboardContent {
            text: Some(text.to_owned()),
            html: Some(html.to_owned()),
            ..Default::default()
        });
        Ok(())
    }

    fn read(&self) -> std::result::Result<ClipboardContent, String> {
        Ok(self
            .content
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone())
    }
}

/// Sum and count of the numeric cells in one selection, remembered so that repaints which
/// do not change the selection (find edits, scrolling) do not walk the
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

/// Interactive state for a host that embeds the `JadawelViewer` component of
/// `ui/viewer.slint`: the host forwards the component's callbacks here and copies the
/// results back into its properties.
///
/// # Find
///
/// This type only holds state; it never starts a thread. [`ViewerState::select_sheet`],
/// [`ViewerState::begin_find`] and [`ViewerState::reset_find`] leave
/// `find_complete == false` with **no scan running** when the query is not empty. Call
/// [`ViewerState::continue_find_batch`] until it returns `false`, or scan elsewhere and
/// hand the results to [`ViewerState::apply_find_batch`].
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
    /// was cancelled. Cells that were not examined may hold matches, so "no match" is
    /// not a statement about the sheet.
    pub find_scan_incomplete: bool,
    /// Identifies the current search; results of an older search are discarded.
    pub find_generation: u64,
    /// Batches scanned on the caller's thread by [`ViewerState::continue_find_batch`].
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

    pub fn with_clipboard(mut workbook: Workbook, clipboard: Arc<dyn ClipboardProvider>) -> Self {
        // This is a read-only display snapshot. Never expose hidden sheets to
        // viewer navigation, search or clipboard actions.
        workbook.remove_hidden_sheets();
        workbook.region = region::region();
        if workbook.sheets.is_empty() {
            workbook.sheets.push(Sheet::new("Sheet1"));
        }
        register_document_font();
        let first_rtl = workbook
            .sheets
            .first()
            .map(|s| s.right_to_left)
            .unwrap_or(false);
        let layout = sheet_layout(&workbook, 0);
        let show_headers = workbook.sheets[0].show_headings();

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
                show_headers,
                selection: Some(SelectionRange::single(0, 0)),
                more: Vec::new(),
                exact: Default::default(),
                find_matches: Vec::new(),
                current_find_match: None,
                filled: None,
                pointed: None,
                named: Vec::new(),
                on_paper: false,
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
        let wb = parse_bytes(bytes, filename_hint, &SecurityLimits::desktop())?;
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
        self.viewport.show_headers = self.workbook.sheets[idx].show_headings();
        self.layout = Arc::new(sheet_layout(&self.workbook, idx));
        self.viewport.scroll_x = 0.0;
        self.viewport.scroll_y = 0.0;
        self.viewport.selection = Some(SelectionRange::single(
            self.first_visible_row(),
            self.first_visible_col(),
        ));
        self.copy_notice = None;
        // Results belong to the previous sheet. Scanning the new one is the caller's
        // job, never this call's.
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
                for (&(r, c), cell) in sheet.cells.scan_range((next, 0)..) {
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
                for (&(r, c), cell) in sheet.cells.scan_range(..=(next, col)).rev() {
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
                for (&(r, c), cell) in sheet.cells.scan() {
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
        let area = sel.area_on(self.current_sheet());
        let (r1, c1, r2, c2) = (area.start_row, area.start_col, area.end_row, area.end_col);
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

    /// Sets the query and scans the first batch.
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

    /// Merges one batch scanned elsewhere (a thread of the host) into the results.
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
    /// their way from another thread are refused, and the search reads as complete. When cells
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
                return (
                    cell_ref,
                    format!("={}", self.workbook.typed_formula(formula)),
                    true,
                );
            }
            if let Some(picture) = cell.picture() {
                return (
                    cell_ref,
                    picture.description.clone().unwrap_or_default(),
                    false,
                );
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
        let area = sel.area_on(self.current_sheet());
        let (r1, c1, r2, c2) = (area.start_row, area.start_col, area.end_row, area.end_col);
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
                    self.workbook
                        .format_with_code(&CellValue::Number(sum), "General")
                        .text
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
        if self.workbook.omitted_names {
            base.push_str(if self.ui_rtl {
                " • تجاهلنا بعض الأسماء لأن أرقام أوراقها غير صحيحة."
            } else {
                " • Some defined names were skipped because their sheet numbers are invalid."
            });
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
        for (&(_r, c), cell) in self
            .current_sheet()
            .cells
            .scan_range((r1, 0)..=(r2, u32::MAX))
        {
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
    /// should say so with the component's `frame-truncated`).
    pub fn render_slint_frame(&self) -> (Image, bool) {
        let frame = rasterize_snapshot(
            &self.renderer,
            &self.workbook,
            self.active_sheet,
            &self.layout,
            &self.viewport,
            self.dark_theme,
            self.ui_rtl,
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

/// One of the dark pages that all Maktab apps share: 1 Graphite, 2 Slate, 3 Warm charcoal.
fn dark_page_theme(shade: i32) -> RenderTheme {
    let page = maktab_kit::paper::theme(shade).unwrap_or(maktab_kit::paper::THEMES[0]);
    let color = |[r, g, b]: [u8; 3]| Color::rgb(r, g, b);
    let [r, g, b] = page.page;
    RenderTheme {
        paper: color(page.page),
        ink: color(page.text),
        gridline: Color::rgb(r + 27, g + 28, b + 30),
        hyperlink: color(page.link),
        ..RenderTheme::dark()
    }
}

/// The layout of a sheet, with what its formatting rules make of the cells and the marks of those
/// whose result was out of date when the file was saved.
fn sheet_layout(workbook: &Workbook, index: usize) -> GridLayout {
    use jadawel_core::CalcClock;
    let mut layout = GridLayout::for_sheet(&workbook.sheets[index]);
    let now = jadawel_core::SystemClock.local_datetime().ok();
    let rules = jadawel_core::rules::SheetRules::for_sheet(workbook, index, now, None);
    layout.set_rules(rules);
    layout.set_old_results(index, workbook.old_results());
    layout
}

fn rasterize_snapshot(
    renderer: &Renderer,
    workbook: &Workbook,
    active_sheet: usize,
    layout: &GridLayout,
    viewport: &Viewport,
    dark_theme: bool,
    arabic: bool,
) -> RasterFrame {
    let sheet = &workbook.sheets[active_sheet];
    let dl = layout.build_display_list(workbook, sheet, viewport, renderer.shaper());
    let theme = RenderTheme {
        arabic,
        ..if dark_theme {
            dark_page_theme(1)
        } else {
            RenderTheme::light()
        }
    };
    let pixmap = renderer.render(&dl, &theme, 1.0);
    RasterFrame {
        width: pixmap.width(),
        height: pixmap.height(),
        data: pixmap.data().to_vec(),
        cells_truncated: dl.cells_truncated,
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
            ..Default::default()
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
            ..FillStyle::default()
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
            ..FillStyle::default()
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
        num_fmt_code: Some("[$-1170401]d mmmm yyyy".into()),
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
            ..FillStyle::default()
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
            ..Default::default()
        },
    );
    ar.columns.insert(
        1,
        ColumnSpec {
            width_px: Some(140.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    ar.columns.insert(
        2,
        ColumnSpec {
            width_px: Some(135.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    ar.columns.insert(
        3,
        ColumnSpec {
            width_px: Some(135.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    ar.columns.insert(
        4,
        ColumnSpec {
            width_px: Some(100.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    ar.rows.insert(
        0,
        RowSpec {
            height_px: Some(36.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    ar.rows.insert(
        1,
        RowSpec {
            height_px: Some(28.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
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
        look: Default::default(),
        anchor: DrawingAnchor {
            from_row: 7,
            from_col: 0,
            to_row: 14,
            to_col: 3,
            ..Default::default()
        },
    });
    ar.images.push(ImagePlaceholder {
        name: "شعار".into(),
        description: Some("PNG".into()),
        target_part: None,
        anchor: DrawingAnchor {
            from_row: 7,
            from_col: 3,
            to_row: 12,
            to_col: 5,
            ..Default::default()
        },
        ..Default::default()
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
            ..Default::default()
        },
    );
    en.columns.insert(
        1,
        ColumnSpec {
            width_px: Some(125.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    en.columns.insert(
        2,
        ColumnSpec {
            width_px: Some(125.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    en.columns.insert(
        3,
        ColumnSpec {
            width_px: Some(125.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
        },
    );
    en.rows.insert(
        0,
        RowSpec {
            height_px: Some(36.0),
            hidden: false,
            default_style_id: None,
            ..Default::default()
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
    if wb.calculation.mode != jadawel_core::calculation::Mode::Manual {
        let limits = EvalLimits::for_security_limits(wb.limits());
        let _ = recalculate_workbook(&mut wb, &limits);
    }
    wb
}

#[cfg(test)]
mod clipboard_tests {
    use super::{html_and_text, Form};
    use arboard::Error;

    fn other_type() -> Error {
        Error::Unknown {
            description: "incorrect type received from clipboard".into(),
        }
    }

    #[test]
    fn a_copy_made_during_the_read_is_read_again() {
        let mut reads = 0;
        let got = html_and_text(|form| {
            reads += 1;
            match (form, reads) {
                (Form::Html, 1) => Err(Error::ContentNotAvailable),
                (Form::Html, _) | (Form::Text, 2) => Err(other_type()),
                (Form::Text, _) => Ok("5".into()),
            }
        });
        assert_eq!(got.unwrap().text.as_deref(), Some("5"));
        assert_eq!(reads, 4);
    }

    #[test]
    fn an_app_that_was_stuck_is_asked_again() {
        let mut reads = 0;
        let got = html_and_text(|_| {
            reads += 1;
            if reads < 5 {
                return Err(Error::ContentNotAvailable);
            }
            Ok("<table>".into())
        });
        assert_eq!(got.unwrap().html.as_deref(), Some("<table>"));
        // One that takes long is not asked over and over.
        let mut reads = 0;
        let got = html_and_text(|_| {
            reads += 1;
            std::thread::sleep(std::time::Duration::from_millis(300));
            Err(Error::ContentNotAvailable)
        });
        assert_eq!((got, reads), (Ok(Default::default()), 4));
    }

    #[test]
    fn a_form_of_another_type_is_missing() {
        // An image, for example.
        assert_eq!(html_and_text(|_| Err(other_type())), Ok(Default::default()));
        let table = html_and_text(|form| match form {
            Form::Html => Ok("<table>".into()),
            Form::Text => Err(other_type()),
        });
        assert_eq!(table.unwrap().html.as_deref(), Some("<table>"));
    }

    #[test]
    fn a_busy_clipboard_stays_an_error() {
        let mut reads = 0;
        let got = html_and_text(|_| {
            reads += 1;
            Err(Error::ClipboardOccupied)
        });
        assert!(got.is_err());
        assert_eq!(reads, 2);
        let gone = || Error::Unknown {
            description: "connection closed".into(),
        };
        assert!(html_and_text(|_| Err(gone())).is_err());
    }
}
