//! Embeddable Slint 1.19 spreadsheet viewer component for Bareed and Jadawel.

slint::include_modules!();

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use slint::{Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use tracing::{debug, trace};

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

/// Interactive state backing a [`JadawelViewer`] / [`JadawelWindow`].
pub struct ViewerState {
    pub workbook: Workbook,
    pub active_sheet: usize,
    pub layout: GridLayout,
    pub viewport: Viewport,
    pub dark_theme: bool,
    pub ui_rtl: bool,
    pub find_query: String,
    pub find_index: Option<usize>,
    pub dragging: bool,
    pub last_copied_tsv: String,
    renderer: Renderer,
}

impl ViewerState {
    pub fn new(workbook: Workbook) -> Self {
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
            workbook,
            active_sheet: 0,
            layout,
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
            dragging: false,
            last_copied_tsv: String::new(),
            renderer: Renderer::new(),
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
        self.layout = GridLayout::for_sheet(&self.workbook.sheets[idx]);
        self.viewport.scroll_x = 0.0;
        self.viewport.scroll_y = 0.0;
        self.viewport.selection = Some(SelectionRange::single(0, 0));
        self.recompute_find();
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
        let visible_w = (self.viewport.width as f64 / self.viewport.zoom as f64) - 60.0;
        (self.layout.total_width() - visible_w).max(0.0)
    }

    pub fn max_scroll_y(&self) -> f64 {
        let visible_h = (self.viewport.height as f64 / self.viewport.zoom as f64) - 24.0;
        (self.layout.total_height() - visible_h).max(0.0)
    }

    fn clamp_scroll(&mut self) {
        self.viewport.scroll_x = self.viewport.scroll_x.clamp(0.0, self.max_scroll_x());
        self.viewport.scroll_y = self.viewport.scroll_y.clamp(0.0, self.max_scroll_y());
    }

    pub fn pointer_down(&mut self, px: f32, py: f32, extend: bool) {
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

    pub fn key_navigate(&mut self, dir: &str, extend: bool) {
        let sel = self
            .viewport
            .selection
            .unwrap_or_else(|| SelectionRange::single(0, 0));
        let rtl = self.current_sheet().right_to_left;
        let max_r = self.layout.extent_rows().saturating_sub(1);
        let max_c = self.layout.extent_cols().saturating_sub(1);

        let (mut nr, mut nc) = (sel.focus_row, sel.focus_col);
        match dir {
            "up" => nr = nr.saturating_sub(1),
            "down" => nr = (nr + 1).min(max_r),
            "left" => {
                if rtl {
                    nc = (nc + 1).min(max_c);
                } else {
                    nc = nc.saturating_sub(1);
                }
            }
            "right" => {
                if rtl {
                    nc = nc.saturating_sub(1);
                } else {
                    nc = (nc + 1).min(max_c);
                }
            }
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

    pub fn ensure_cell_visible(&mut self, row: u32, col: u32) {
        let y = self.layout.row_offset(row);
        let x = self.layout.col_offset(col);
        let view_h = (self.viewport.height as f64 / self.viewport.zoom as f64) - 48.0;
        let view_w = (self.viewport.width as f64 / self.viewport.zoom as f64) - 80.0;
        let fh = self.layout.frozen_height();
        let fw = self.layout.frozen_width();

        if y >= fh {
            if y < fh + self.viewport.scroll_y {
                self.viewport.scroll_y = (y - fh).max(0.0);
            } else if y > fh + self.viewport.scroll_y + (view_h - fh).max(40.0) {
                self.viewport.scroll_y = (y - (view_h - fh).max(40.0)).max(0.0);
            }
        }
        if x >= fw {
            if x < fw + self.viewport.scroll_x {
                self.viewport.scroll_x = (x - fw).max(0.0);
            } else if x > fw + self.viewport.scroll_x + (view_w - fw).max(60.0) {
                self.viewport.scroll_x = (x - (view_w - fw).max(60.0)).max(0.0);
            }
        }
        self.clamp_scroll();
    }

    /// Exports the currently selected cell range as TSV.
    pub fn copy_selection_tsv(&mut self) -> String {
        let sel = self
            .viewport
            .selection
            .unwrap_or_else(|| SelectionRange::single(0, 0));
        let (r1, c1, r2, c2) = sel.normalized();
        let tsv = self
            .current_sheet()
            .range_to_tsv(r1, c1, r2, c2, &self.workbook);
        self.last_copied_tsv = tsv.clone();
        debug!(r1, c1, r2, c2, bytes = tsv.len(), "copied selection as TSV");
        tsv
    }

    pub fn set_find_query(&mut self, query: String) {
        self.find_query = query;
        self.recompute_find();
    }

    fn recompute_find(&mut self) {
        let matches = self
            .current_sheet()
            .find_cells(&self.find_query, &self.workbook);
        self.viewport.find_matches = matches;
        if self.viewport.find_matches.is_empty() {
            self.find_index = None;
            self.viewport.current_find_match = None;
        } else {
            self.find_index = Some(0);
            let hit = self.viewport.find_matches[0];
            self.viewport.current_find_match = Some(hit);
            self.viewport.selection = Some(SelectionRange::single(hit.0, hit.1));
            self.ensure_cell_visible(hit.0, hit.1);
        }
    }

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

    /// Computes a concise status bar summary (sheet direction, selection count/sum).
    pub fn status_summary(&self) -> String {
        let sheet = self.current_sheet();
        let dir = if sheet.right_to_left { "RTL" } else { "LTR" };
        let sel = self
            .viewport
            .selection
            .unwrap_or_else(|| SelectionRange::single(0, 0));
        let (r1, c1, r2, c2) = sel.normalized();
        if r1 == r2 && c1 == c2 {
            format!(
                "{} • {} cells",
                dir,
                sheet.cells.len()
            )
        } else {
            let mut sum = 0.0;
            let mut num_count = 0usize;
            for (&(_r, c), cell) in sheet.cells.range((r1, 0)..=(r2, u32::MAX)) {
                if c >= c1 && c <= c2 {
                    if let CellValue::Number(n) = cell.value {
                        sum += n;
                        num_count += 1;
                    }
                }
            }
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
        }
    }

    /// Rasterizes the current visible viewport directly into a [`slint::Image`].
    pub fn render_slint_image(&self) -> Image {
        let sheet = self.current_sheet();
        let dl = self
            .layout
            .build_display_list(&self.workbook, sheet, &self.viewport, self.renderer.shaper());
        let theme = if self.dark_theme {
            RenderTheme::dark()
        } else {
            RenderTheme::light()
        };
        let pixmap = self.renderer.render(&dl, &theme, 1.0);
        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(pixmap.width(), pixmap.height());
        buf.make_mut_bytes().copy_from_slice(pixmap.data());
        trace!(w = pixmap.width(), h = pixmap.height(), "updated slint grid image");
        Image::from_rgba8_premultiplied(buf)
    }
}

/// Thread-safe handle binding [`ViewerState`] to a [`JadawelWindow`].
#[derive(Clone)]
pub struct JadawelController {
    state: Arc<Mutex<ViewerState>>,
}

impl JadawelController {
    pub fn new(workbook: Workbook) -> Self {
        Self {
            state: Arc::new(Mutex::new(ViewerState::new(workbook))),
        }
    }

    pub fn state(&self) -> &Arc<Mutex<ViewerState>> {
        &self.state
    }

    /// Synchronizes all reactive Slint properties & renders the virtualized grid
    /// image synchronously (zero flicker).
    pub fn sync_to_window(&self, win: &JadawelWindow) {
        let st = self.state.lock().expect("viewer state lock");
        win.set_workbook_title(SharedString::from(st.workbook.title.as_str()));
        win.set_dark_theme(st.dark_theme);
        win.set_ui_rtl(st.ui_rtl);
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
            "0 / 0".to_string()
        } else {
            format!(
                "{} / {}",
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
        win.set_thumb_x_ratio(((st.viewport.width as f64 / st.viewport.zoom as f64) / total_w).clamp(0.05, 1.0) as f32);
        win.set_thumb_y_ratio(((st.viewport.height as f64 / st.viewport.zoom as f64) / total_h).clamp(0.05, 1.0) as f32);

        win.set_grid_image(st.render_slint_image());
    }

    /// Wires all UI callbacks on `win` to this controller.
    pub fn bind_window(&self, win: &JadawelWindow) {
        self.sync_to_window(win);

        macro_rules! wire {
            ($cb:ident, |$st:ident, $w:ident $(, $arg:ident)*| $body:block) => {{
                let ctrl = self.clone();
                let weak = win.as_weak();
                win.$cb(move |$($arg),*| {
                    {
                        let mut $st = ctrl.state.lock().expect("viewer state lock");
                        $body
                    }
                    if let Some($w) = weak.upgrade() {
                        ctrl.sync_to_window(&$w);
                    }
                });
            }};
        }

        wire!(on_viewport_resized, |st, _w, width, height| {
            st.resize_viewport(width, height);
        });
        wire!(on_pointer_down, |st, _w, x, y, shift| {
            st.pointer_down(x, y, shift);
        });
        wire!(on_pointer_move, |st, _w, x, y| {
            st.pointer_move(x, y);
        });
        wire!(on_pointer_up, |st, _w| {
            st.pointer_up();
        });
        wire!(on_wheel_scroll, |st, _w, dx, dy, ctrl_key| {
            if ctrl_key {
                let factor = if dy > 0.0 { 1.1 } else { 0.9 };
                let z = st.viewport.zoom * factor;
                st.set_zoom(z);
            } else {
                st.scroll_by(dx as f64, dy as f64);
            }
        });
        wire!(on_scroll_x_to, |st, _w, ratio| {
            st.scroll_x_ratio(ratio);
        });
        wire!(on_scroll_y_to, |st, _w, ratio| {
            st.scroll_y_ratio(ratio);
        });
        wire!(on_select_sheet, |st, _w, idx| {
            if idx >= 0 {
                st.select_sheet(idx as usize);
            }
        });
        wire!(on_zoom_in, |st, _w| {
            let z = (st.viewport.zoom + 0.15).min(2.5);
            st.set_zoom(z);
        });
        wire!(on_zoom_out, |st, _w| {
            let z = (st.viewport.zoom - 0.15).max(0.5);
            st.set_zoom(z);
        });
        wire!(on_zoom_reset, |st, _w| {
            st.set_zoom(1.0);
        });
        wire!(on_toggle_theme, |st, _w| {
            st.dark_theme = !st.dark_theme;
        });
        wire!(on_toggle_ui_rtl, |st, _w| {
            st.ui_rtl = !st.ui_rtl;
        });
        {
            let ctrl = self.clone();
            let weak = win.as_weak();
            win.on_copy_tsv(move || {
                let tsv = {
                    let mut st = ctrl.state.lock().expect("viewer state lock");
                    st.copy_selection_tsv()
                };
                if let Some(w) = weak.upgrade() {
                    w.set_last_copied_tsv(SharedString::from(tsv));
                    ctrl.sync_to_window(&w);
                }
            });
        }
        wire!(on_find_changed, |st, _w, query| {
            st.set_find_query(query.to_string());
        });
        wire!(on_find_next, |st, _w| {
            st.find_step(true);
        });
        wire!(on_find_prev, |st, _w| {
            st.find_step(false);
        });
        wire!(on_key_navigate, |st, _w, dir, shift| {
            st.key_navigate(dir.as_str(), shift);
        });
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
        num_fmt_code: Some("[$-060401]d mmmm yyyy".into()),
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
    });

    // Sheet 1: Arabic RTL
    let mut ar = Sheet::new("تقرير المبيعات");
    ar.right_to_left = true;
    ar.freeze_panes = FreezePanes {
        frozen_rows: 2,
        frozen_cols: 1,
    };
    ar.columns.insert(0, ColumnSpec { width_px: Some(150.0), hidden: false, default_style_id: None });
    ar.columns.insert(1, ColumnSpec { width_px: Some(140.0), hidden: false, default_style_id: None });
    ar.columns.insert(2, ColumnSpec { width_px: Some(135.0), hidden: false, default_style_id: None });
    ar.columns.insert(3, ColumnSpec { width_px: Some(135.0), hidden: false, default_style_id: None });
    ar.columns.insert(4, ColumnSpec { width_px: Some(100.0), hidden: false, default_style_id: None });
    ar.rows.insert(0, RowSpec { height_px: Some(36.0), hidden: false, default_style_id: None });
    ar.rows.insert(1, RowSpec { height_px: Some(28.0), hidden: false, default_style_id: None });
    ar.merged_cells.push(MergedRange {
        start_row: 0,
        start_col: 0,
        end_row: 0,
        end_col: 4,
    });
    ar.set_cell(0, 0, Cell { value: CellValue::Text("ملخص مبيعات الفروع — رمضان ١٤٤٧ هـ".into()), style_id: s_banner, ..Default::default() });
    for (c, h) in ["الفرع", "التاريخ الهجري", "المبيعات", "المصروفات", "الهامش"].iter().enumerate() {
        ar.set_cell(1, c as u32, Cell { value: CellValue::Text((*h).into()), style_id: s_hdr, ..Default::default() });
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
        ar.set_cell(r, 0, Cell { value: CellValue::Text((*b).into()), ..Default::default() });
        ar.set_cell(r, 1, Cell { formula: Some((*f).into()), style_id: s_hijri, ..Default::default() });
        ar.set_cell(r, 2, Cell { value: CellValue::Number(*sales), style_id: s_sar, ..Default::default() });
        ar.set_cell(r, 3, Cell { value: CellValue::Number(*cost), style_id: s_sar, ..Default::default() });
        ar.set_cell(r, 4, Cell { formula: Some(format!("(C{}-D{})/C{}", r + 1, r + 1, r + 1)), style_id: s_pct, ..Default::default() });
    }
    ar.set_cell(5, 0, Cell { value: CellValue::Text("الإجمالي".into()), style_id: s_total, ..Default::default() });
    ar.set_cell(5, 1, Cell { formula: Some("HIJRI.TEXT(B3, \"ar\")".into()), style_id: s_total, ..Default::default() });
    ar.set_cell(5, 2, Cell { formula: Some("SUM(C3:C5)".into()), style_id: s_total, ..Default::default() });
    ar.set_cell(5, 3, Cell { formula: Some("SUM(D3:D5)".into()), style_id: s_total, ..Default::default() });
    ar.set_cell(5, 4, Cell { formula: Some("(C6-D6)/C6".into()), style_id: s_pct, ..Default::default() });
    ar.set_cell(
        6,
        0,
        Cell {
            value: CellValue::Text("بوابة التقارير".into()),
            hyperlink: Some(Hyperlink {
                target: "https://example.sa".into(),
                display: Some("بوابة التقارير".into()),
                tooltip: None,
                is_external: true,
            }),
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
        anchor: DrawingAnchor { from_row: 7, from_col: 0, to_row: 13, to_col: 2, width_px: None, height_px: None },
    });
    ar.images.push(ImagePlaceholder {
        name: "شعار".into(),
        description: Some("PNG".into()),
        target_part: None,
        anchor: DrawingAnchor { from_row: 7, from_col: 3, to_row: 11, to_col: 4, width_px: None, height_px: None },
    });

    // Sheet 2: English LTR
    let mut en = Sheet::new("Q1 Summary");
    en.freeze_panes = FreezePanes { frozen_rows: 2, frozen_cols: 1 };
    en.columns.insert(0, ColumnSpec { width_px: Some(140.0), hidden: false, default_style_id: None });
    en.columns.insert(1, ColumnSpec { width_px: Some(125.0), hidden: false, default_style_id: None });
    en.columns.insert(2, ColumnSpec { width_px: Some(125.0), hidden: false, default_style_id: None });
    en.columns.insert(3, ColumnSpec { width_px: Some(125.0), hidden: false, default_style_id: None });
    en.rows.insert(0, RowSpec { height_px: Some(36.0), hidden: false, default_style_id: None });
    en.merged_cells.push(MergedRange { start_row: 0, start_col: 0, end_row: 0, end_col: 3 });
    en.set_cell(0, 0, Cell { value: CellValue::Text("Q1 2026 Financial Summary".into()), style_id: s_banner, ..Default::default() });
    for (c, h) in ["Region", "Revenue", "Expenses", "Net Income"].iter().enumerate() {
        en.set_cell(1, c as u32, Cell { value: CellValue::Text((*h).into()), style_id: s_hdr, ..Default::default() });
    }
    en.set_cell(2, 0, Cell { value: CellValue::Text("MENA".into()), ..Default::default() });
    en.set_cell(2, 1, Cell { value: CellValue::Number(198_500.0), style_id: s_usd, ..Default::default() });
    en.set_cell(2, 2, Cell { value: CellValue::Number(89_200.0), style_id: s_usd, ..Default::default() });
    en.set_cell(2, 3, Cell { formula: Some("B3-C3".into()), style_id: s_usd, ..Default::default() });
    en.set_cell(3, 0, Cell { value: CellValue::Text("APAC Pilot".into()), ..Default::default() });
    en.set_cell(3, 1, Cell { value: CellValue::Number(52_000.0), style_id: s_usd, ..Default::default() });
    en.set_cell(3, 2, Cell { value: CellValue::Number(64_500.0), style_id: s_usd, ..Default::default() });
    en.set_cell(3, 3, Cell { formula: Some("B4-C4".into()), style_id: s_usd, ..Default::default() });

    wb.sheets.push(ar);
    wb.sheets.push(en);
    let _ = recalculate_workbook(&mut wb, &EvalLimits::default());
    wb
}
