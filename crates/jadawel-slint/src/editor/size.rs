// SPDX-License-Identifier: MPL-2.0
//! Row heights and column widths: the headers under the pointer, and the commands.
use super::format::number;
use super::*;
use crate::CellSize;
use jadawel_core::edit::{MAX_COL_WIDTH_PX, MAX_ROW_HEIGHT_PX};
use jadawel_core::layout::HeaderHit;
use std::ops::RangeInclusive;

pub(super) const WIDTH_MESSAGE: &str = "Type a column width between 0 and 255.";
pub(super) const HEIGHT_MESSAGE: &str = "Type a row height between 0 and 409.5.";
/// A press that moves less than this is a click.
const CLICK_PX: f32 = 2.0;

/// What a press in the headers holds until it is let go.
#[derive(Clone, Copy)]
pub(super) enum Held {
    /// Headers are being selected, by column or by row.
    Select { column: bool },
    /// The edge of a column or row, the size it had, and where it was pressed.
    Edge {
        column: bool,
        index: u32,
        size: f32,
        from: f32,
        moved: Option<f32>,
    },
}

/// The width in characters of the usual font, as Excel counts it.
fn width_in_chars(px: f32) -> f32 {
    let chars = if px < 12.0 {
        px / 12.0
    } else {
        (px - 5.0) / 7.0
    };
    (chars * 100.0).round() / 100.0
}

fn width_in_px(chars: f32) -> f32 {
    if chars < 1.0 {
        (chars * 12.0).round()
    } else {
        (chars * 7.0 + 5.0).round()
    }
}

fn height_in_points(px: f32) -> f32 {
    (px * 75.0).round() / 100.0
}

/// The size of all the lines, or nothing when they differ.
fn same(mut sizes: impl Iterator<Item = f32>) -> Option<f32> {
    let first = sizes.next()?;
    sizes
        .all(|size| (size - first).abs() < 0.01)
        .then_some(first)
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let sizes = win.global::<CellSize>();
    let weak = win.as_weak();
    let model = editor.clone();
    sizes.on_apply(move |kind, value| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e.size_cells(&w, &kind, &value);
        e.finish(&w, result)
    });
    let model = editor.clone();
    sizes.on_place(move |x, y| {
        // The window can ask while an edit is under way.
        let Ok(e) = model.try_borrow() else {
            return 0;
        };
        match e.layout.header_at(x, y, &e.viewport) {
            None => 0,
            Some(HeaderHit::ColumnEdge(_)) => 2,
            Some(HeaderHit::RowEdge(_)) => 3,
            Some(_) => 1,
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    sizes.on_press(move |x, y, extend| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let Some(hit) = e.layout.header_at(x, y, &e.viewport) else {
            return false;
        };
        let how = if w.get_adds_area() {
            Go::Add
        } else {
            Go::Click
        };
        let result = e.commit_here(&w).map(|()| match hit {
            // These select nothing.
            HeaderHit::ColumnEdge(_) | HeaderHit::RowEdge(_) => e.press_header(hit, x, y, extend),
            _ => e.choose(extend, how, |e| e.press_header(hit, x, y, extend)),
        });
        e.finish(&w, result);
        e.show_held(&w);
        true
    });
    let weak = win.as_weak();
    let model = editor.clone();
    sizes.on_drag(move |x, y| {
        if let Some(w) = weak.upgrade() {
            model.borrow_mut().drag_header(&w, x, y);
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    sizes.on_release(move || {
        let Some(w) = weak.upgrade() else {
            return false;
        };
        let mut e = model.borrow_mut();
        let is_selected = matches!(e.held, Some(Held::Select { .. }));
        if let Some(result) = e.release_header() {
            e.finish(&w, result);
        }
        e.show_held(&w);
        is_selected
    });
    let weak = win.as_weak();
    let model = editor.clone();
    sizes.on_cancel(move || {
        if let Some(w) = weak.upgrade() {
            let mut e = model.borrow_mut();
            e.held = None;
            e.show_held(&w);
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    sizes.on_fit_at(move |x, y| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        e.held = None;
        let Some(hit) = e.layout.header_at(x, y, &e.viewport) else {
            return false;
        };
        let (column, index) = match hit {
            HeaderHit::ColumnEdge(col) => (true, col),
            HeaderHit::RowEdge(row) => (false, row),
            _ => return true,
        };
        let lines = e.held_lines(column, index);
        let sheet = e.sheet;
        let result = e.commit_here(&w).and_then(|()| {
            e.session.for_each(&lines, |session, lines| {
                if column {
                    session.fit_cols(sheet, lines)
                } else {
                    session.fit_rows(sheet, lines)
                }
            })
        });
        e.lay_out();
        e.finish(&w, result);
        e.show_held(&w);
        true
    });
    let weak = win.as_weak();
    let model = editor.clone();
    sizes.on_menu_at(move |x, y| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return 0;
        };
        let mut e = model.borrow_mut();
        let Some(hit) = e.layout.header_at(x, y, &e.viewport) else {
            return 0;
        };
        let (column, index) = match hit {
            HeaderHit::Corner => return 0,
            HeaderHit::Column(index) | HeaderHit::ColumnEdge(index) => (true, index),
            HeaderHit::Row(index) | HeaderHit::RowEdge(index) => (false, index),
        };
        let result = e.commit_here(&w).map(|()| {
            // The menu is for the selected lines when the pointer is on one of them.
            if !e.is_whole(column, index) {
                e.select_lines(column, index, false);
            }
        });
        let ready = e.finish(&w, result);
        match (ready, column) {
            (false, _) => 0,
            (_, true) => 1,
            (_, false) => 2,
        }
    });
}

impl Editor {
    pub(super) fn lay_out(&mut self) {
        self.layout = GridLayout::for_editor(self.current());
        self.normalize_selection();
    }

    /// The selected columns (or rows) when they are selected from end to end.
    pub(super) fn whole(&self, column: bool) -> Option<RangeInclusive<u32>> {
        self.whole_of(self.viewport.selection?, column)
    }

    fn whole_of(&self, area: SelectionRange, column: bool) -> Option<RangeInclusive<u32>> {
        let l = &self.layout;
        let (r1, c1, r2, c2) = area.normalized();
        // Hidden rows at either end cannot be selected, but belong to it.
        let (lines, before, after) = if column {
            let after = l.total_height() - l.row_offset(r2.saturating_add(1));
            (c1..=c2, l.row_offset(r1), after)
        } else {
            let after = l.total_width() - l.col_offset(c2.saturating_add(1));
            (r1..=r2, l.col_offset(c1), after)
        };
        (before < 0.5 && after < 0.5).then_some(lines)
    }

    /// Select whole columns or rows. `extend` keeps the ones where the selection began.
    pub(super) fn select_lines(&mut self, column: bool, index: u32, extend: bool) {
        let s = self.selection();
        let from = |anchor: u32| if extend { anchor } else { index };
        self.viewport.selection = Some(if column {
            SelectionRange {
                anchor_row: MAX_EXCEL_ROWS - 1,
                anchor_col: from(s.anchor_col),
                focus_row: 0,
                focus_col: index,
            }
        } else {
            SelectionRange {
                anchor_row: from(s.anchor_row),
                anchor_col: MAX_EXCEL_COLS - 1,
                focus_row: index,
                focus_col: 0,
            }
        });
        self.normalize_selection();
        // Go to the column or row, and stay where the view is along it.
        let (x, y) = (self.viewport.scroll_x, self.viewport.scroll_y);
        self.reveal();
        if column {
            self.viewport.scroll_y = y;
        } else {
            self.viewport.scroll_x = x;
        }
    }

    fn select_everything(&mut self) {
        self.viewport.selection = Some(SelectionRange {
            anchor_row: MAX_EXCEL_ROWS - 1,
            anchor_col: MAX_EXCEL_COLS - 1,
            focus_row: 0,
            focus_col: 0,
        });
        self.normalize_selection();
    }

    /// The lines that are selected from end to end, in all areas.
    fn whole_lines(&self, column: bool) -> Vec<RangeInclusive<u32>> {
        let areas = self.viewport.selection.iter().chain(self.other_areas());
        areas
            .filter_map(|area| self.whole_of(*area, column))
            .collect()
    }

    fn is_whole(&self, column: bool, index: u32) -> bool {
        let lines = self.whole_lines(column);
        lines.iter().any(|lines| lines.contains(&index))
    }

    /// The lines that a held edge sizes: all the selected ones when it is one of them.
    fn held_lines(&self, column: bool, index: u32) -> Vec<RangeInclusive<u32>> {
        match self.is_whole(column, index) {
            true => self.whole_lines(column),
            false => std::iter::once(index..=index).collect(),
        }
    }

    /// The distance of a pointer from where the headers begin, along columns or rows.
    fn along(&self, column: bool, x: f32, y: f32) -> f32 {
        if !column {
            y
        } else if self.current().right_to_left {
            self.viewport.width - x
        } else {
            x
        }
    }

    fn press_header(&mut self, hit: HeaderHit, x: f32, y: f32, extend: bool) {
        let (column, index) = match hit {
            HeaderHit::Corner => return self.select_everything(),
            HeaderHit::Column(index) | HeaderHit::Row(index) => {
                let column = matches!(hit, HeaderHit::Column(_));
                self.select_lines(column, index, extend);
                self.held = Some(Held::Select { column });
                return;
            }
            HeaderHit::ColumnEdge(index) => (true, index),
            HeaderHit::RowEdge(index) => (false, index),
        };
        let sheet = self.current();
        if self.session.ensure_editable().is_err() {
            return;
        }
        self.held = Some(Held::Edge {
            column,
            index,
            size: if column {
                sheet.col_width_px(index)
            } else {
                sheet.row_height_px(index)
            },
            from: self.along(column, x, y),
            moved: None,
        });
    }

    fn drag_header(&mut self, w: &Window, x: f32, y: f32) {
        match self.held {
            Some(Held::Select { column }) => {
                // Follow the pointer anywhere on the grid, along the headers.
                let v = &self.viewport;
                let (x, y) = (x.clamp(0., v.width - 1.), y.clamp(0., v.height - 1.));
                let (x, y) = if column {
                    (x, 1.)
                } else if self.current().right_to_left {
                    (v.width - 1., y)
                } else {
                    (1., y)
                };
                let index = match self.layout.header_at(x, y, v) {
                    Some(HeaderHit::Column(i) | HeaderHit::ColumnEdge(i)) if column => i,
                    Some(HeaderHit::Row(i) | HeaderHit::RowEdge(i)) if !column => i,
                    _ => return,
                };
                let s = self.selection();
                if index != if column { s.focus_col } else { s.focus_row } {
                    self.choose(true, Go::Click, |e| e.select_lines(column, index, true));
                    self.sync(w);
                }
            }
            Some(Held::Edge {
                column, size, from, ..
            }) => {
                let by = self.along(column, x, y) - from;
                let most = if column {
                    MAX_COL_WIDTH_PX
                } else {
                    MAX_ROW_HEIGHT_PX
                };
                let to = (size + by / self.viewport.zoom).round().clamp(0., most);
                if let Some(Held::Edge { moved, .. }) = &mut self.held {
                    if moved.is_some() || by.abs() >= CLICK_PX {
                        *moved = Some(to);
                    }
                }
                self.show_held(w);
            }
            None => {}
        }
    }

    /// Let go of a header. The result of the change that this makes, if any.
    fn release_header(&mut self) -> Option<Result<()>> {
        let Some(Held::Edge {
            column,
            index,
            size,
            moved: Some(to),
            ..
        }) = self.held.take()
        else {
            return None;
        };
        if to == size {
            return None;
        }
        let lines = self.held_lines(column, index);
        Some(self.resize(column, &lines, to))
    }

    /// A size of nothing hides, as it does in Excel.
    fn resize(&mut self, column: bool, lines: &[RangeInclusive<u32>], px: f32) -> Result<()> {
        let sheet = self.sheet;
        self.session
            .for_each(lines, |session, lines| match (column, px >= 0.5) {
                (true, true) => session.set_col_widths(sheet, lines, px),
                (true, false) => session.hide_cols(sheet, lines),
                (false, true) => session.set_row_heights(sheet, lines, px),
                (false, false) => session.hide_rows(sheet, lines),
            })?;
        self.lay_out();
        Ok(())
    }

    /// Show the line that moves with a held edge, and the size it would give.
    fn show_held(&self, w: &Window) {
        let sizes = w.global::<CellSize>();
        sizes.set_held(self.held.is_some());
        let Some(Held::Edge {
            column,
            index,
            moved: Some(to),
            ..
        }) = self.held
        else {
            sizes.set_sizing(false);
            return;
        };
        let (l, v) = (&self.layout, &self.viewport);
        let frozen = self.current().freeze_panes;
        let start = if column {
            let scroll = if index < frozen.frozen_cols {
                0.
            } else {
                v.scroll_x
            };
            l.header_col_width() + (l.col_offset(index) - scroll) as f32
        } else {
            let scroll = if index < frozen.frozen_rows {
                0.
            } else {
                v.scroll_y
            };
            l.header_row_height() + (l.row_offset(index) - scroll) as f32
        };
        let at = (start + to) * v.zoom;
        let mirrored = column && self.current().right_to_left;
        sizes.set_guide(if mirrored { v.width - at } else { at });
        sizes.set_guide_column(column);
        let arabic = w.get_ui_rtl();
        let (name, size) = match (column, arabic) {
            (true, false) => ("Width", width_in_chars(to)),
            (true, true) => ("العرض", width_in_chars(to)),
            (false, false) => ("Height", height_in_points(to)),
            (false, true) => ("الارتفاع", height_in_points(to)),
        };
        let pixels = if arabic { "بكسل" } else { "pixels" };
        sizes.set_guide_text(format!("{name}: {size} ({to} {pixels})").into());
        sizes.set_sizing(true);
    }

    pub(super) fn sync_sizes(&self, w: &Window) {
        let sizes = w.global::<CellSize>();
        let sheet = self.current();
        let areas = self.picked_areas();
        let cols = areas.iter().flat_map(|area| area.start_col..=area.end_col);
        let width = same(cols.map(|c| sheet.col_width_px(c)));
        let height = same(areas.iter().flat_map(|area| {
            // Most rows of a long selection have no height of their own.
            let own = sheet.rows.range(area.start_row..=area.end_row);
            let count = u64::from(area.end_row - area.start_row) + 1;
            let usual = (own.clone().count() as u64) < count;
            let usual = usual.then_some(sheet.default_row_height_px);
            own.map(move |(&r, _)| sheet.row_height_px(r)).chain(usual)
        }));
        let text = |size: Option<f32>| size.map(|s| s.to_string()).unwrap_or_default().into();
        sizes.set_width(text(width.map(width_in_chars)));
        sizes.set_height(text(height.map(height_in_points)));
        sizes.set_whole(if self.whole(true).is_some() {
            1
        } else if self.whole(false).is_some() {
            2
        } else {
            0
        });
    }

    /// Hidden lines among the selected ones, or else right beside them.
    fn hidden_lines(&self, column: bool) -> RangeInclusive<u32> {
        let sheet = self.current();
        let last = if column {
            MAX_EXCEL_COLS
        } else {
            MAX_EXCEL_ROWS
        } - 1;
        if self.viewport.selection.is_none() {
            return 0..=last;
        }
        let (r1, c1, r2, c2) = self.selection().normalized();
        let (first, end) = if column { (c1, c2) } else { (r1, r2) };
        let hidden = |i: u32| {
            if column {
                sheet.is_col_hidden(i)
            } else {
                sheet.is_row_hidden(i)
            }
        };
        let offset = |i: u32| {
            if column {
                self.layout.col_offset(i)
            } else {
                self.layout.row_offset(i)
            }
        };
        // A hidden run has no size, so the offsets find both of its ends.
        let inside = (first..=end).take(100_000).any(hidden) || (first == 0 && end == last);
        if inside {
            return first..=end;
        }
        let same_place = |i: u32, at: f64| (offset(i) - at).abs() < 0.25;
        let (mut from, mut to) = (first, end);
        if first > 0 && hidden(first - 1) {
            let (at, mut low, mut high) = (offset(first), 0, first - 1);
            while low < high {
                let middle = low + (high - low) / 2;
                if same_place(middle, at) {
                    high = middle;
                } else {
                    low = middle + 1;
                }
            }
            from = low;
        }
        if end < last && hidden(end + 1) {
            let (at, mut low, mut high) = (offset(end + 1), end + 1, last);
            while low < high {
                let middle = low + (high - low).div_ceil(2);
                if same_place(middle + 1, at) {
                    low = middle;
                } else {
                    high = middle - 1;
                }
            }
            to = low;
        }
        from..=to
    }

    fn size_cells(&mut self, w: &Window, kind: &str, value: &str) -> Result<()> {
        self.commit_here(w)?;
        let sheet = self.sheet;
        let none = self.viewport.selection.is_none();
        if none && !matches!(kind, "show-cols" | "show-rows") {
            return Err(invalid("No visible cells"));
        }
        let areas = self.picked_areas();
        let rows: Vec<_> = areas.iter().map(|a| a.start_row..=a.end_row).collect();
        let cols: Vec<_> = areas.iter().map(|a| a.start_col..=a.end_col).collect();
        let focus = self.selection();
        match kind {
            "subtotal" | "remove-totals" | "consolidate" => {
                self.one_area()?;
                match kind {
                    "subtotal" => {
                        let normalized: String = value
                            .chars()
                            .map(|ch| match ch {
                                '٠'..='٩' => char::from(b'0' + (ch as u32 - '٠' as u32) as u8),
                                _ => ch,
                            })
                            .collect();
                        let mut fields = normalized.split_whitespace();
                        let error = || invalid("Check the outline or summary range.");
                        let key = fields
                            .next()
                            .and_then(|s| s.parse().ok())
                            .ok_or_else(error)?;
                        let measure = fields
                            .next()
                            .and_then(|s| s.parse().ok())
                            .ok_or_else(error)?;
                        let name = fields.next().ok_or_else(error)?;
                        if fields.next().is_some() {
                            return Err(error());
                        }
                        self.session.subtotals(
                            sheet,
                            areas[0],
                            key,
                            measure,
                            name,
                            w.get_ui_rtl(),
                        )?;
                    }
                    "remove-totals" => self.session.remove_subtotals(sheet, areas[0])?,
                    _ => self.session.consolidate(
                        sheet,
                        areas[0].start_row,
                        areas[0].start_col,
                        value,
                    )?,
                }
            }
            "group" | "group-cols" | "ungroup" | "ungroup-cols" | "expand" | "collapse"
            | "expand-rows" | "collapse-rows" | "expand-cols" | "collapse-cols" | "level-rows"
            | "level-cols" | "auto-outline" | "clear-outline" => {
                use jadawel_core::edit::outline::Outline;
                self.one_area()?;
                let a = areas[0];
                let column = kind.ends_with("-cols")
                    || (!kind.ends_with("-rows") && self.whole(true).is_some());
                let (start, end) = if column {
                    (a.start_col, a.end_col)
                } else {
                    (a.start_row, a.end_row)
                };
                let index = if value.is_empty() {
                    start
                } else {
                    value
                        .parse()
                        .map_err(|_| invalid("Check the outline or summary range."))?
                };
                let action = match kind.split('-').next() {
                    Some("group") => Outline::Group,
                    Some("ungroup") => Outline::Ungroup,
                    Some("expand") => Outline::Detail(true),
                    Some("collapse") => Outline::Detail(false),
                    Some("auto") => Outline::Auto,
                    Some("level") => Outline::Level(index as u8),
                    _ => Outline::Clear,
                };
                self.session.outline(sheet, column, index, end, action)?;
            }
            "select-cols" | "select-rows" => {
                let column = kind == "select-cols";
                let (anchor, end) = if column {
                    (focus.anchor_col, focus.focus_col)
                } else {
                    (focus.anchor_row, focus.focus_row)
                };
                self.choose(false, Go::Move, |e| {
                    e.select_lines(column, anchor, false);
                    e.select_lines(column, end, true);
                });
                return Ok(());
            }
            "select-all" => {
                self.stop_adding();
                self.choose(false, Go::Move, Self::select_everything);
                return Ok(());
            }
            "width" => {
                let chars = number(value).filter(|c| (0.0..=255.0).contains(c));
                let chars = chars.ok_or_else(|| invalid(WIDTH_MESSAGE))?;
                return self.resize(true, &cols, width_in_px(chars));
            }
            "height" => {
                let points = number(value).filter(|p| (0.0..=409.5).contains(p));
                let points = points.ok_or_else(|| invalid(HEIGHT_MESSAGE))?;
                return self.resize(false, &rows, points / 0.75);
            }
            "fit-cols" => self
                .session
                .for_each(&cols, |s, lines| s.fit_cols(sheet, lines))?,
            "fit-rows" => self
                .session
                .for_each(&rows, |s, lines| s.fit_rows(sheet, lines))?,
            "hide-cols" => self
                .session
                .for_each(&cols, |s, lines| s.hide_cols(sheet, lines))?,
            "hide-rows" => self
                .session
                .for_each(&rows, |s, lines| s.hide_rows(sheet, lines))?,
            "show-cols" => {
                self.one_area()?;
                self.session.show_cols(sheet, self.hidden_lines(true))?;
            }
            "show-rows" => {
                self.one_area()?;
                self.session.show_rows(sheet, self.hidden_lines(false))?;
            }
            _ => return Err(invalid("Invalid alignment")),
        }
        self.lay_out();
        self.reveal();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_the_ones_that_excel_shows() {
        // Excel: 8.43 characters are 64 pixels, and 15 points are 20 pixels.
        assert_eq!(width_in_chars(64.0), 8.43);
        assert_eq!(width_in_px(8.43), 64.0);
        assert_eq!(width_in_px(width_in_chars(6.0)), 6.0);
        assert_eq!(height_in_points(20.0), 15.0);
        for px in 0..=1790 {
            let px = px as f32;
            assert_eq!(width_in_px(width_in_chars(px)), px);
        }
    }

    #[test]
    fn different_sizes_have_no_common_one() {
        assert_eq!(same([20.0, 20.0].into_iter()), Some(20.0));
        assert_eq!(same([20.0, 24.0].into_iter()), None);
        assert_eq!(same(std::iter::empty()), None);
    }
}
