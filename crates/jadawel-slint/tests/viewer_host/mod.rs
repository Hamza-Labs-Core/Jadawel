//! A small host for the embeddable `JadawelViewer`: one window that is all viewer, and
//! the wiring between the component and [`ViewerState`] every host has to write. It
//! does its work on the calling thread, so a test sees the result of a callback as soon
//! as the callback returns.
#![allow(dead_code)]

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use jadawel_core::model::Workbook;
use jadawel_slint::{ClipboardProvider, ViewerState};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

mod generated {
    // tests/embed_host.slint, compiled by build.rs with the kit's library path.
    include!(concat!(env!("OUT_DIR"), "/embed_host.rs"));
}
#[allow(unused_imports)]
pub use generated::{EmbedHost, SheetTabItem, TooltipState, ViewerWindow};

#[derive(Clone)]
pub struct ViewerDriver {
    state: Arc<Mutex<ViewerState>>,
    frames: Arc<AtomicU64>,
}

impl ViewerDriver {
    pub fn with_clipboard(workbook: Workbook, clipboard: Arc<dyn ClipboardProvider>) -> Self {
        Self {
            state: Arc::new(Mutex::new(ViewerState::with_clipboard(workbook, clipboard))),
            frames: Arc::default(),
        }
    }

    pub fn state(&self) -> &Arc<Mutex<ViewerState>> {
        &self.state
    }

    fn lock(&self) -> MutexGuard<'_, ViewerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Frames painted so far.
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    pub fn sync_properties_to_window(&self, win: &ViewerWindow) {
        let st = self.lock();
        win.set_workbook_title(st.workbook.title.as_str().into());
        win.set_dark_theme(st.dark_theme);
        win.set_ui_rtl(st.ui_rtl);
        win.set_sheet_rtl(st.current_sheet().right_to_left);
        win.set_active_sheet(st.active_sheet as i32);
        let zoom = (st.viewport.zoom * 100.0).round() as i32;
        win.set_zoom_label(format!("{zoom}%").into());

        let (cell_ref, formula_text, is_formula) = st.active_formula_bar();
        win.set_active_cell_ref(cell_ref.into());
        win.set_formula_text(formula_text.into());
        win.set_is_formula(is_formula);
        win.set_status_text(st.status_summary().into());

        let found = st.viewport.find_matches.len();
        let more = if st.find_complete && !st.find_capped && !st.find_scan_incomplete {
            ""
        } else {
            "+"
        };
        win.set_find_status(if st.find_query.is_empty() {
            SharedString::new()
        } else {
            let at = st.find_index.map_or(0, |i| i + 1);
            format!("{at} / {found}{more}").into()
        });

        let tabs: Vec<SheetTabItem> = st
            .workbook
            .sheets
            .iter()
            .enumerate()
            .map(|(idx, s)| SheetTabItem {
                name: s.name.as_str().into(),
                rtl: s.right_to_left,
                active: idx == st.active_sheet,
            })
            .collect();
        win.set_sheet_tabs(ModelRc::from(Rc::new(VecModel::from(tabs))));

        let ratio = |at: f64, max: f64| if max > 0.0 { (at / max) as f32 } else { 0.0 };
        win.set_scroll_x_ratio(ratio(st.viewport.scroll_x, st.max_scroll_x()));
        win.set_scroll_y_ratio(ratio(st.viewport.scroll_y, st.max_scroll_y()));
        let thumb = |view: f32, total: f64| {
            ((view as f64 / st.viewport.zoom as f64) / total.max(1.0)).clamp(0.05, 1.0) as f32
        };
        win.set_thumb_x_ratio(thumb(st.viewport.width, st.layout.total_width()));
        win.set_thumb_y_ratio(thumb(st.viewport.height, st.layout.total_height()));
    }

    /// Copies the state to the window and paints the grid.
    pub fn request_render(&self, win: &ViewerWindow) {
        self.sync_properties_to_window(win);
        let (image, truncated) = {
            let mut st = self.lock();
            let frame = st.render_slint_frame();
            st.frame_truncated = frame.1;
            frame
        };
        win.set_grid_image(image);
        win.set_frame_truncated(truncated);
        self.frames.fetch_add(1, Ordering::Relaxed);
    }

    pub fn bind_window(&self, win: &ViewerWindow) {
        self.request_render(win);

        macro_rules! wire {
            ($cb:ident, |$st:ident $(, $arg:ident)*| $body:expr) => {{
                let driver = self.clone();
                let weak = win.as_weak();
                win.$cb(move |$($arg),*| {
                    {
                        let mut $st = driver.lock();
                        $body;
                    }
                    if let Some(win) = weak.upgrade() {
                        driver.request_render(&win);
                    }
                });
            }};
        }

        wire!(on_viewport_resized, |st, width, height| st
            .resize_viewport(width, height));
        wire!(on_pointer_down, |st, x, y, shift| st
            .pointer_down(x, y, shift));
        wire!(on_pointer_move, |st, x, y| st.pointer_move(x, y));
        wire!(on_pointer_up, |st| st.pointer_up());
        wire!(on_wheel_scroll, |st, dx, dy, control| {
            if control {
                let zoom = st.viewport.zoom * if dy > 0.0 { 1.1 } else { 0.9 };
                st.set_zoom(zoom);
            } else {
                st.scroll_by(dx as f64, dy as f64);
            }
        });
        wire!(on_scroll_x_to, |st, ratio| st.scroll_x_ratio(ratio));
        wire!(on_scroll_y_to, |st, ratio| st.scroll_y_ratio(ratio));
        wire!(on_select_sheet, |st, idx| {
            if idx >= 0 {
                st.select_sheet(idx as usize);
                while st.continue_find_batch() {}
            }
        });
        wire!(on_zoom_in, |st| {
            let zoom = (st.viewport.zoom + 0.15).min(2.5);
            st.set_zoom(zoom);
        });
        wire!(on_zoom_out, |st| {
            let zoom = (st.viewport.zoom - 0.15).max(0.5);
            st.set_zoom(zoom);
        });
        wire!(on_zoom_reset, |st| st.set_zoom(1.0));
        wire!(on_toggle_theme, |st| st.dark_theme = !st.dark_theme);
        wire!(on_toggle_ui_rtl, |st| st.ui_rtl = !st.ui_rtl);
        wire!(on_find_changed, |st, query| {
            st.begin_find(query.to_string());
            while st.continue_find_batch() {}
        });
        wire!(on_find_next, |st| st.find_step(true));
        wire!(on_find_prev, |st| st.find_step(false));
        wire!(on_key_navigate, |st, dir, shift| st
            .key_navigate(dir.as_str(), shift));

        let driver = self.clone();
        let weak = win.as_weak();
        win.on_copy_tsv(move || {
            let tsv = driver.lock().copy_selection_tsv();
            if let Some(win) = weak.upgrade() {
                win.set_last_copied_tsv(tsv.into());
                driver.sync_properties_to_window(&win);
            }
        });
    }
}
