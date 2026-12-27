// SPDX-License-Identifier: MPL-2.0
//! One editable viewport and up to three siblings. On each axis panes in
//! the same band share a scroll offset. Logical column zero is leading.
use super::*;
use crate::{OtherPane, PageEdge, WorkbookWindow};
use jadawel_core::{SheetMode, Split, ViewChange};

#[derive(Default)]
pub(super) struct State {
    pub(super) loaded: Option<(usize, Split)>,
    active: i32,
    alternate: [f64; 2],
    pages: Vec<[f64; 4]>,
    page_key: Option<(usize, u64)>,
    window: Option<WorkbookWindow>,
    position: [f64; 2],
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(window) = self.window.take() {
            let _ = window.hide();
        }
    }
}

#[derive(Clone, Copy)]
struct Frame {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

fn band(size: f32, split: f32, after: bool) -> (f32, f32) {
    if split <= 0. {
        (0., size)
    } else if after {
        (split + 3., (size - split - 3.).max(1.))
    } else {
        (0., (split - 3.).max(1.))
    }
}

fn frame(w: &Window, index: i32) -> Frame {
    let (left, width) = band(
        w.get_grid_width().clamp(1., 8192.),
        w.get_bar_x(),
        (index & 1 != 0) ^ w.get_sheet_rtl(),
    );
    let (top, height) = band(
        w.get_grid_height().clamp(1., 8192.),
        w.get_bar_y(),
        index & 2 != 0,
    );
    Frame {
        left,
        top,
        width,
        height,
    }
}

fn limit(at: f32, size: f32) -> f32 {
    let edge = (size / 3.).clamp(0., 64.);
    at.clamp(edge, (size - edge).max(edge))
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_view_command(move |id, amount| {
        let Some(w) = weak.upgrade() else { return };
        if w.get_update_installing() || w.global::<crate::PrintState>().get_open() {
            return;
        }
        if id == 189 {
            let on = !w.get_full_view();
            w.window().set_fullscreen(on);
            w.set_full_view(on);
            w.set_view_note(
                match (on, w.get_ui_rtl()) {
                    (true, true) => "ملء الشاشة، اضغط مفتاح الهروب للخروج",
                    (true, false) => "Full screen. Press Escape to exit.",
                    (false, true) => "تم الخروج من ملء الشاشة",
                    _ => "Exited full screen",
                }
                .into(),
            );
            return;
        }
        let mut e = model.borrow_mut();
        let result = e.commit_here(&w).and_then(|()| {
            if id == 190 {
                e.new_window(&w, &model)
            } else {
                e.view_command(&w, id, amount)
            }
        });
        if e.finish(&w, result) {
            e.announce_view(&w, id);
        }
    });
}

impl Editor {
    fn announce_view(&self, w: &Window, id: i32) {
        let ar = w.get_ui_rtl();
        let title = w
            .get_commands()
            .iter()
            .find(|c| c.id == id)
            .map(|c| if ar { c.ar } else { c.en })
            .unwrap_or_default();
        let note = match id {
            173..=175 | 228 => {
                let on = w
                    .get_view_flags()
                    .row_data(if id == 228 { 3 } else { (id - 173) as usize })
                    .unwrap_or_default();
                let state = match (ar, on) {
                    (false, true) => "on",
                    (false, false) => "off",
                    (true, true) => "مفعّل",
                    _ => "متوقف",
                };
                format!("{title} {state}")
            }
            181 | 191..=194 => format!(
                "{} {}",
                if ar { "الجزء" } else { "Pane" },
                self.views.active + 1
            ),
            182..=185 | 195..=196 => format!(
                "{} {:.0}, {:.0}",
                if ar {
                    "موضع الفاصل"
                } else {
                    "Split position"
                },
                w.get_bar_x(),
                w.get_bar_y()
            ),
            187 | 188 => format!("{title} · {}", self.views.pages.len()),
            _ => title.to_string(),
        };
        w.set_view_note(note.into());
    }

    fn view_command(&mut self, w: &Window, id: i32, amount: f32) -> Result<()> {
        let mut split = self.current().split();
        let mask = i32::from(split.x > 0.) + 2 * i32::from(split.y > 0.);
        if id == 181 || (191..=194).contains(&id) {
            let next = if id == 181 {
                (self.views.active + 1..=self.views.active + 4)
                    .map(|i| i % 4)
                    .find(|i| i & !mask == 0)
                    .unwrap_or(0)
            } else {
                (id - 191) & mask
            };
            let changed = next ^ self.views.active;
            if changed & 1 != 0 {
                std::mem::swap(&mut self.viewport.scroll_x, &mut self.views.alternate[0]);
            }
            if changed & 2 != 0 {
                std::mem::swap(&mut self.viewport.scroll_y, &mut self.views.alternate[1]);
            }
            self.views.active = next;
            return Ok(());
        }
        let width = w.get_grid_width();
        let height = w.get_grid_height();
        if matches!(id,182..=185 | 195..=196) {
            split.trailing = self.views.active & 1 != 0;
            split.bottom = self.views.active & 2 != 0;
            let x = if split.trailing {
                self.viewport.scroll_x
            } else {
                self.views.alternate[0]
            };
            let y = if split.bottom {
                self.viewport.scroll_y
            } else {
                self.views.alternate[1]
            };
            split.leading = (self.layout.row_at_y(y), self.layout.col_at_x(x));
        }
        let change = match id {
            173 => ViewChange::Gridlines,
            174 => ViewChange::Headings,
            175 => ViewChange::Zeros,
            228 => ViewChange::Formulas,
            186 => ViewChange::Mode(SheetMode::Normal),
            187 => ViewChange::Mode(SheetMode::PageBreakPreview),
            188 => ViewChange::Mode(SheetMode::PageLayout),
            177..=180 => {
                let x = if matches!(id, 178 | 179) {
                    (width / 2.).max(1.)
                } else {
                    0.
                };
                let y = if matches!(id, 177 | 179) {
                    (height / 2.).max(1.)
                } else {
                    0.
                };
                let (row, col) = self.active();
                ViewChange::Split(Split {
                    x,
                    y,
                    leading: (if y > 0. { row } else { 0 }, if x > 0. { col } else { 0 }),
                    ..Split::default()
                })
            }
            182 | 183 | 195 if split.x > 0. => {
                let x = limit(
                    match id {
                        182 => w.get_bar_x() - 16.,
                        183 => w.get_bar_x() + 16.,
                        _ => amount,
                    },
                    width,
                );
                split.x = if w.get_sheet_rtl() { width - x } else { x };
                ViewChange::Split(split)
            }
            184 | 185 | 196 if split.y > 0. => {
                split.y = limit(
                    match id {
                        184 => w.get_bar_y() - 16.,
                        185 => w.get_bar_y() + 16.,
                        _ => amount,
                    },
                    height,
                );
                ViewChange::Split(split)
            }
            _ => return Ok(()),
        };
        let before = self.place();
        self.session.change_view(self.sheet, change)?;
        if matches!(change, ViewChange::Split(_)) {
            self.layout = GridLayout::for_editor(self.current());
            if matches!(id, 182..=185 | 195..=196) {
                self.views.loaded = Some((self.sheet, split));
            }
        }
        self.remember_place(before);
        Ok(())
    }

    pub(super) fn size_panes(&mut self, w: &Window) {
        let sheet = self.current();
        let split = sheet.split();
        let flags = vec![
            sheet.show_gridlines,
            sheet.show_headings(),
            sheet.show_zeros(),
            sheet.show_formulas(),
        ];
        self.viewport.show_headers = flags[1];
        w.set_view_flags(ModelRc::from(Rc::new(VecModel::from(flags))));
        let width = w.get_grid_width().clamp(1., 8192.);
        let height = w.get_grid_height().clamp(1., 8192.);
        let x = limit(split.x, width);
        w.set_bar_x(if split.x <= 0. {
            0.
        } else if w.get_sheet_rtl() {
            width - x
        } else {
            x
        });
        w.set_bar_y(if split.y <= 0. {
            0.
        } else {
            limit(split.y, height)
        });
        if self.views.loaded != Some((self.sheet, split)) {
            self.views.loaded = Some((self.sheet, split));
            let right = split.x > 0. && split.trailing;
            let bottom = split.y > 0. && split.bottom;
            self.views.active = i32::from(right) + 2 * i32::from(bottom);
            self.views.alternate = [0., 0.];
            if split.x > 0. {
                self.views.alternate[0] = self.layout.col_offset(split.leading.1);
                if right {
                    self.viewport.scroll_x = self.views.alternate[0];
                    self.views.alternate[0] = 0.;
                } else {
                    self.viewport.scroll_x = 0.;
                }
            }
            if split.y > 0. {
                self.views.alternate[1] = self.layout.row_offset(split.leading.0);
                if bottom {
                    self.viewport.scroll_y = self.views.alternate[1];
                    self.views.alternate[1] = 0.;
                } else {
                    self.viewport.scroll_y = 0.;
                }
            }
        }
        let active = frame(w, self.views.active);
        w.set_pane_left(active.left);
        w.set_pane_top(active.top);
        w.set_pane_width(active.width);
        w.set_pane_height(active.height);
        self.viewport.width = active.width;
        self.viewport.height = active.height;
    }

    fn view_image(&mut self, w: &Window, v: &Viewport, scale: f32) -> Image {
        let book = self.session.workbook();
        let list = self.layout.build_display_list(
            book,
            &book.sheets[self.sheet],
            v,
            self.renderer.shaper(),
        );
        let pixels = self.renderer.render(
            &list,
            &RenderTheme {
                arabic: w.get_ui_rtl(),
                ..editor_theme(w.get_page_dark(), w.get_page_shade())
            },
            scale,
        );
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(pixels.width(), pixels.height());
        buffer.make_mut_bytes().copy_from_slice(pixels.data());
        Image::from_rgba8_premultiplied(buffer)
    }

    pub(super) fn paint_views(&mut self, w: &Window) {
        let mask = i32::from(w.get_bar_x() > 0.) + 2 * i32::from(w.get_bar_y() > 0.);
        self.page_edges(w);
        let mut panes = Vec::new();
        for index in 0..=mask {
            if index == self.views.active || index & !mask != 0 {
                continue;
            }
            let f = frame(w, index);
            let mut v = self.viewport.clone();
            v.width = f.width;
            v.height = f.height;
            if (index ^ self.views.active) & 1 != 0 {
                v.scroll_x = self.views.alternate[0];
            }
            if (index ^ self.views.active) & 2 != 0 {
                v.scroll_y = self.views.alternate[1];
            }
            panes.push(OtherPane {
                index,
                left: f.left,
                top: f.top,
                wide: f.width,
                high: f.height,
                frame: self.view_image(w, &v, w.window().scale_factor()),
                pages: self.visible_edges(w, &v),
            });
        }
        w.set_other_panes(ModelRc::from(Rc::new(VecModel::from(panes))));
        self.paint_window(w);
    }

    fn page_edges(&mut self, w: &Window) {
        let mode = self.current().sheet_mode();
        w.set_layout_mode(mode == SheetMode::PageLayout);
        if mode == SheetMode::Normal {
            w.set_page_edges(ModelRc::default());
            return;
        }
        let key = (self.sheet, self.session.revision());
        if self.views.page_key != Some(key) {
            self.views.pages = self.paper().0.preview_pages().unwrap_or_default();
            self.views.page_key = Some(key);
        }
        w.set_page_edges(self.visible_edges(w, &self.viewport));
    }

    fn visible_edges(&self, w: &Window, v: &Viewport) -> ModelRc<PageEdge> {
        if self.current().sheet_mode() == SheetMode::Normal {
            return ModelRc::default();
        }
        let mut edges = Vec::new();
        for (i, &page) in self.views.pages.iter().enumerate() {
            let rect = self.layout.on_screen(page, v);
            if rect.right() <= 0. || rect.bottom() <= 0. || rect.x >= v.width || rect.y >= v.height
            {
                continue;
            }
            let caption = if w.get_ui_rtl() { "صفحة" } else { "Page" };
            edges.push(PageEdge {
                left: rect.x,
                top: rect.y,
                wide: rect.w,
                high: rect.h,
                caption: format!("{caption} {}", i + 1).into(),
            });
        }
        ModelRc::from(Rc::new(VecModel::from(edges)))
    }

    fn new_window(&mut self, w: &Window, model: &Rc<RefCell<Self>>) -> Result<()> {
        let window = WorkbookWindow::new().map_err(|err| invalid(&err.to_string()))?;
        let weak = w.as_weak();
        let editor = Rc::downgrade(model);
        window.on_pan(move |dx, dy| {
            let (Some(w), Some(editor)) = (weak.upgrade(), editor.upgrade()) else {
                return;
            };
            let Ok(mut e) = editor.try_borrow_mut() else {
                return;
            };
            let zoom = f64::from(e.viewport.zoom);
            e.views.position[0] += f64::from(dx) / zoom;
            e.views.position[1] += f64::from(dy) / zoom;
            e.paint_window(&w);
        });
        window.show().map_err(|err| invalid(&err.to_string()))?;
        if let Some(old) = self.views.window.replace(window) {
            let _ = old.hide();
        }
        self.views.position = [self.viewport.scroll_x, self.viewport.scroll_y];
        Ok(())
    }

    fn paint_window(&mut self, w: &Window) {
        let Some(window) = self
            .views
            .window
            .as_ref()
            .filter(|win| win.window().is_visible())
            .map(ComponentHandle::clone_strong)
        else {
            return;
        };
        let size = window.window().size();
        let scale = window.window().scale_factor();
        let mut v = self.viewport.clone();
        v.width = (size.width as f32 / scale).clamp(1., 8192.);
        v.height = (size.height as f32 / scale).clamp(1., 8192.);
        v.scroll_x = self.views.position[0].clamp(
            0.,
            (self.layout.total_width() - f64::from(v.width / v.zoom)).max(0.),
        );
        v.scroll_y = self.views.position[1].clamp(
            0.,
            (self.layout.total_height() - f64::from(v.height / v.zoom)).max(0.),
        );
        self.views.position = [v.scroll_x, v.scroll_y];
        window.set_mirrored(w.get_sheet_rtl());
        let name = if w.get_ui_rtl() {
            "للقراءة فقط"
        } else {
            "Read only"
        };
        let row = self.layout.row_at_y(v.scroll_y);
        let col = self.layout.col_at_x(v.scroll_x);
        let cell = jadawel_core::model::format_cell_ref(row, col);
        let text = shown_text(self.session.workbook(), self.sheet, row, col);
        window.set_cell_note(format!("{cell} {text}").into());
        window.set_description(format!("{} · {cell} · {name}", self.current().name).into());
        window.set_frame(self.view_image(w, &v, scale));
    }
}
