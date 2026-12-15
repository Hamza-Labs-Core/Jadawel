//! Virtualized spreadsheet grid layout engine.
//!
//! Computes only the visible cell range in `O(log K + visible_cells)` time
//! (where `K` is the number of custom-sized/hidden rows or columns), allowing
//! 1,000,000-row sheets to open and scroll instantaneously. Emits a
//! renderer-agnostic [`DisplayList`] with zero GUI dependencies.

use std::collections::HashSet;
use tracing::trace;

use crate::model::{
    col_index_to_name, BorderEdge, BorderLineStyle, CellValue, ChartModel, Color, HorizontalAlign,
    MergedRange, Sheet, VerticalAlign, Workbook,
};
use crate::text::{is_rtl_text, TextMeasurer, TextStyleSpec};

/// Logical 2D rectangle in viewport coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    pub fn intersects(self, other: Rect) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}

/// Active selection state passed into layout so selection highlights are
/// emitted directly in the display list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionRange {
    pub anchor_row: u32,
    pub anchor_col: u32,
    pub focus_row: u32,
    pub focus_col: u32,
}

impl SelectionRange {
    pub const fn single(row: u32, col: u32) -> Self {
        Self {
            anchor_row: row,
            anchor_col: col,
            focus_row: row,
            focus_col: col,
        }
    }

    pub fn normalized(self) -> (u32, u32, u32, u32) {
        (
            self.anchor_row.min(self.focus_row),
            self.anchor_col.min(self.focus_col),
            self.anchor_row.max(self.focus_row),
            self.anchor_col.max(self.focus_col),
        )
    }

    pub fn contains_row(self, row: u32) -> bool {
        let (r1, _, r2, _) = self.normalized();
        row >= r1 && row <= r2
    }

    pub fn contains_col(self, col: u32) -> bool {
        let (_, c1, _, c2) = self.normalized();
        col >= c1 && col <= c2
    }

    pub fn contains_cell(self, row: u32, col: u32) -> bool {
        self.contains_row(row) && self.contains_col(col)
    }
}

/// Viewport parameters for computing a frame's [`DisplayList`].
#[derive(Debug, Clone)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    /// Horizontal scroll offset in logical sheet pixels (positive = further into columns).
    pub scroll_x: f64,
    /// Vertical scroll offset in logical sheet pixels (positive = further down rows).
    pub scroll_y: f64,
    /// Zoom factor (`0.25..=4.0`, default `1.0`).
    pub zoom: f32,
    pub show_headers: bool,
    pub selection: Option<SelectionRange>,
    pub find_matches: Vec<(u32, u32)>,
    pub current_find_match: Option<(u32, u32)>,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 1024.0,
            height: 640.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            zoom: 1.0,
            show_headers: true,
            selection: Some(SelectionRange::single(0, 0)),
            find_matches: Vec::new(),
            current_find_match: None,
        }
    }
}

/// Renderer-agnostic drawing command emitted by [`GridLayout::build_display_list`].
#[derive(Debug, Clone, PartialEq)]
pub enum DisplayCommand {
    PushClip(Rect),
    PopClip,
    FillRect {
        rect: Rect,
        color: Color,
    },
    StrokeLine {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        width: f32,
        color: Color,
        dashed: bool,
    },
    StrokeRect {
        rect: Rect,
        width: f32,
        color: Color,
        dashed: bool,
    },
    DrawGridLine {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
    },
    DrawText {
        rect: Rect,
        text: String,
        style: TextStyleSpec,
        color: Option<Color>,
        h_align: HorizontalAlign,
        v_align: VerticalAlign,
        wrap: bool,
        underline: bool,
        strikethrough: bool,
        rotation_deg: i16,
        is_hyperlink: bool,
    },
    DrawHeaderCell {
        rect: Rect,
        label: String,
        selected: bool,
        is_row_header: bool,
    },
    DrawCornerHeader {
        rect: Rect,
    },
    DrawImagePlaceholder {
        rect: Rect,
        name: String,
        description: Option<String>,
    },
    DrawChartPlaceholder {
        rect: Rect,
        chart: ChartModel,
    },
    DrawFreezeDivider {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
    },
    DrawSelectionFill {
        rect: Rect,
    },
    DrawSelectionBorder {
        rect: Rect,
        is_active: bool,
    },
    DrawFindHighlight {
        rect: Rect,
        is_current: bool,
    },
}

/// Visible display list produced for a single frame.
#[derive(Debug, Clone)]
pub struct DisplayList {
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub zoom: f32,
    pub right_to_left: bool,
    pub header_col_width: f32,
    pub header_row_height: f32,
    pub visible_row_range: (u32, u32),
    pub visible_col_range: (u32, u32),
    pub commands: Vec<DisplayCommand>,
}

/// Sparse prefix-delta axis index providing O(log K) offset lookups for sheets
/// with up to 1,048,576 rows without allocating O(N) tables.
#[derive(Debug, Clone)]
struct SparseAxis {
    default_size: f64,
    extent: u32,
    /// Sorted `(index, cumulative_delta_including_index)` where
    /// `delta = actual_size - default_size`.
    deltas: Vec<(u32, f64)>,
}

impl SparseAxis {
    fn from_iter<I: Iterator<Item = (u32, f64)>>(default_size: f64, extent: u32, custom: I) -> Self {
        let mut deltas = Vec::new();
        let mut acc = 0.0f64;
        for (idx, actual) in custom {
            if idx >= extent {
                break;
            }
            let diff = actual - default_size;
            if diff.abs() > 1e-6 {
                acc += diff;
                deltas.push((idx, acc));
            }
        }
        Self {
            default_size,
            extent,
            deltas,
        }
    }

    /// Logical start offset of item `index` (in unscaled sheet pixels).
    fn offset_of(&self, index: u32) -> f64 {
        let base = index as f64 * self.default_size;
        if index == 0 || self.deltas.is_empty() {
            return base;
        }
        // Find count of delta entries strictly before `index`.
        let pos = self.deltas.partition_point(|&(idx, _)| idx < index);
        if pos == 0 {
            base
        } else {
            base + self.deltas[pos - 1].1
        }
    }

    /// Total logical extent of `0..self.extent`.
    fn total_size(&self) -> f64 {
        self.offset_of(self.extent)
    }

    /// Finds the first index `i < self.extent` whose end offset (`offset_of(i + 1)`)
    /// is greater than `pos`.
    fn index_at(&self, pos: f64) -> u32 {
        if pos <= 0.0 || self.extent == 0 {
            return 0;
        }
        let mut lo = 0u32;
        let mut hi = self.extent.saturating_sub(1);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.offset_of(mid + 1) <= pos {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }
}

/// Virtualized layout state for a single [`Sheet`].
#[derive(Debug, Clone)]
pub struct GridLayout {
    rows: SparseAxis,
    cols: SparseAxis,
    frozen_rows: u32,
    frozen_cols: u32,
    right_to_left: bool,
    header_col_width: f32,
    header_row_height: f32,
}

impl GridLayout {
    /// Builds a virtualized layout index for `sheet` in `O(custom_rows + custom_cols)` time.
    #[tracing::instrument(skip(sheet), fields(sheet = %sheet.name, custom_rows = sheet.rows.len(), custom_cols = sheet.columns.len()))]
    pub fn for_sheet(sheet: &Sheet) -> Self {
        let extent_rows = sheet.extent_rows();
        let extent_cols = sheet.extent_cols();
        let rows = SparseAxis::from_iter(
            sheet.default_row_height_px as f64,
            extent_rows,
            sheet.rows.iter().map(|(&r, spec)| {
                let h = if spec.hidden {
                    0.0
                } else {
                    spec.height_px.unwrap_or(sheet.default_row_height_px) as f64
                };
                (r, h)
            }),
        );
        let cols = SparseAxis::from_iter(
            sheet.default_col_width_px as f64,
            extent_cols,
            sheet.columns.iter().map(|(&c, spec)| {
                let w = if spec.hidden {
                    0.0
                } else {
                    spec.width_px.unwrap_or(sheet.default_col_width_px) as f64
                };
                (c, w)
            }),
        );

        let frozen_rows = sheet.freeze_panes.frozen_rows.min(extent_rows);
        let frozen_cols = sheet.freeze_panes.frozen_cols.min(extent_cols);

        // Size row header width cleanly to accommodate up to 7 digits (1,048,576).
        let digits = extent_rows.to_string().len().max(3);
        let header_col_width = (digits as f32 * 8.5 + 16.0).clamp(42.0, 80.0);

        Self {
            rows,
            cols,
            frozen_rows,
            frozen_cols,
            right_to_left: sheet.right_to_left,
            header_col_width,
            header_row_height: 24.0,
        }
    }

    pub fn total_width(&self) -> f64 {
        self.cols.total_size()
    }

    pub fn total_height(&self) -> f64 {
        self.rows.total_size()
    }

    pub fn frozen_width(&self) -> f64 {
        self.cols.offset_of(self.frozen_cols)
    }

    pub fn frozen_height(&self) -> f64 {
        self.rows.offset_of(self.frozen_rows)
    }

    pub fn row_offset(&self, row: u32) -> f64 {
        self.rows.offset_of(row)
    }

    pub fn col_offset(&self, col: u32) -> f64 {
        self.cols.offset_of(col)
    }

    pub fn row_at_y(&self, sheet_y: f64) -> u32 {
        self.rows.index_at(sheet_y)
    }

    pub fn col_at_x(&self, sheet_x: f64) -> u32 {
        self.cols.index_at(sheet_x)
    }

    pub fn extent_rows(&self) -> u32 {
        self.rows.extent
    }

    pub fn extent_cols(&self) -> u32 {
        self.cols.extent
    }

    /// Converts a logical column interval `[col_start_px, col_end_px]` relative
    /// to the grid origin (after/before the row header) into viewport X coordinates,
    /// mirroring horizontally when `sheet.right_to_left` is true.
    fn map_x(&self, grid_offset_px: f32, width_px: f32, vp: &Viewport) -> f32 {
        let hdr_w = if vp.show_headers {
            self.header_col_width * vp.zoom
        } else {
            0.0
        };
        if self.right_to_left {
            // Row headers sit on the RIGHT edge; column 0 starts just left of them.
            vp.width - hdr_w - grid_offset_px - width_px
        } else {
            hdr_w + grid_offset_px
        }
    }

    /// Hit-tests viewport coordinates `(px, py)` back into a sheet cell `(row, col)`,
    /// honoring RTL layout, zoom, headers, and freeze panes.
    pub fn hit_test(&self, px: f32, py: f32, vp: &Viewport) -> Option<(u32, u32)> {
        let z = vp.zoom.clamp(0.25, 4.0) as f64;
        let hdr_w = if vp.show_headers {
            self.header_col_width * vp.zoom
        } else {
            0.0
        };
        let hdr_h = if vp.show_headers {
            self.header_row_height * vp.zoom
        } else {
            0.0
        };

        if py < hdr_h || py >= vp.height {
            return None;
        }
        let grid_x = if self.right_to_left {
            if px < 0.0 || px >= vp.width - hdr_w {
                return None;
            }
            (vp.width - hdr_w - px) as f64 / z
        } else {
            if px < hdr_w || px >= vp.width {
                return None;
            }
            (px - hdr_w) as f64 / z
        };
        let grid_y = (py - hdr_h) as f64 / z;

        let fw = self.frozen_width();
        let fh = self.frozen_height();

        let sheet_x = if grid_x < fw {
            grid_x
        } else {
            grid_x + vp.scroll_x.max(0.0)
        };
        let sheet_y = if grid_y < fh {
            grid_y
        } else {
            grid_y + vp.scroll_y.max(0.0)
        };

        let row = self.rows.index_at(sheet_y);
        let col = self.cols.index_at(sheet_x);
        Some((row, col))
    }

    /// Builds the virtualized [`DisplayList`] for only the visible cells in `vp`.
    #[tracing::instrument(skip(self, wb, sheet, vp, _measurer), fields(sheet = %sheet.name, w = vp.width, h = vp.height, zoom = vp.zoom))]
    pub fn build_display_list(
        &self,
        wb: &Workbook,
        sheet: &Sheet,
        vp: &Viewport,
        _measurer: &dyn TextMeasurer,
    ) -> DisplayList {
        let zoom = vp.zoom.clamp(0.25, 4.0);
        let z = zoom as f64;
        let hdr_w = if vp.show_headers {
            self.header_col_width * zoom
        } else {
            0.0
        };
        let hdr_h = if vp.show_headers {
            self.header_row_height * zoom
        } else {
            0.0
        };

        let grid_view_w = ((vp.width - hdr_w).max(0.0)) as f64 / z;
        let grid_view_h = ((vp.height - hdr_h).max(0.0)) as f64 / z;

        let fw = self.frozen_width();
        let fh = self.frozen_height();

        let scroll_x = vp.scroll_x.max(0.0);
        let scroll_y = vp.scroll_y.max(0.0);

        // Compute visible scrollable row & column spans in O(log N * log K).
        let scroll_row_start = self
            .rows
            .index_at(fh + scroll_y)
            .max(self.frozen_rows);
        let scroll_row_end = self
            .rows
            .index_at(fh + scroll_y + (grid_view_h - fh).max(0.0))
            .min(self.rows.extent.saturating_sub(1));

        let scroll_col_start = self
            .cols
            .index_at(fw + scroll_x)
            .max(self.frozen_cols);
        let scroll_col_end = self
            .cols
            .index_at(fw + scroll_x + (grid_view_w - fw).max(0.0))
            .min(self.cols.extent.saturating_sub(1));

        let mut cmds = Vec::with_capacity(512);
        let find_set: HashSet<(u32, u32)> = vp.find_matches.iter().copied().collect();

        // Helper to emit a quadrant of cells:
        // (row_range, col_range, offset_x_scroll, offset_y_scroll, clip_rect)
        let body_clip = Rect::new(
            if self.right_to_left {
                0.0
            } else {
                hdr_w + (fw as f32) * zoom
            },
            hdr_h + (fh as f32) * zoom,
            (vp.width - hdr_w - (fw as f32) * zoom).max(0.0),
            (vp.height - hdr_h - (fh as f32) * zoom).max(0.0),
        );

        // 1. Scrollable body quadrant (bottom-right in LTR, bottom-left in RTL).
        if scroll_row_start <= scroll_row_end && scroll_col_start <= scroll_col_end {
            cmds.push(DisplayCommand::PushClip(body_clip));
            self.emit_quadrant(
                wb,
                sheet,
                vp,
                scroll_row_start..=scroll_row_end,
                scroll_col_start..=scroll_col_end,
                scroll_x,
                scroll_y,
                &find_set,
                &mut cmds,
            );
            cmds.push(DisplayCommand::PopClip);
        }

        // 2. Frozen top strip (frozen rows × scrollable cols).
        if self.frozen_rows > 0 && scroll_col_start <= scroll_col_end {
            let clip = Rect::new(
                body_clip.x,
                hdr_h,
                body_clip.w,
                (fh as f32) * zoom,
            );
            cmds.push(DisplayCommand::PushClip(clip));
            self.emit_quadrant(
                wb,
                sheet,
                vp,
                0..=self.frozen_rows - 1,
                scroll_col_start..=scroll_col_end,
                scroll_x,
                0.0,
                &find_set,
                &mut cmds,
            );
            cmds.push(DisplayCommand::PopClip);
        }

        // 3. Frozen side strip (scrollable rows × frozen cols).
        if self.frozen_cols > 0 && scroll_row_start <= scroll_row_end {
            let clip_x = if self.right_to_left {
                vp.width - hdr_w - (fw as f32) * zoom
            } else {
                hdr_w
            };
            let clip = Rect::new(
                clip_x,
                hdr_h + (fh as f32) * zoom,
                (fw as f32) * zoom,
                body_clip.h,
            );
            cmds.push(DisplayCommand::PushClip(clip));
            self.emit_quadrant(
                wb,
                sheet,
                vp,
                scroll_row_start..=scroll_row_end,
                0..=self.frozen_cols - 1,
                0.0,
                scroll_y,
                &find_set,
                &mut cmds,
            );
            cmds.push(DisplayCommand::PopClip);
        }

        // 4. Frozen corner (frozen rows × frozen cols).
        if self.frozen_rows > 0 && self.frozen_cols > 0 {
            let clip_x = if self.right_to_left {
                vp.width - hdr_w - (fw as f32) * zoom
            } else {
                hdr_w
            };
            let clip = Rect::new(clip_x, hdr_h, (fw as f32) * zoom, (fh as f32) * zoom);
            cmds.push(DisplayCommand::PushClip(clip));
            self.emit_quadrant(
                wb,
                sheet,
                vp,
                0..=self.frozen_rows - 1,
                0..=self.frozen_cols - 1,
                0.0,
                0.0,
                &find_set,
                &mut cmds,
            );
            cmds.push(DisplayCommand::PopClip);
        }

        // 5. Floating drawings (charts & images), clipped to full grid area below headers.
        if !sheet.images.is_empty() || !sheet.charts.is_empty() {
            let full_grid_clip = Rect::new(
                if self.right_to_left { 0.0 } else { hdr_w },
                hdr_h,
                (vp.width - hdr_w).max(0.0),
                (vp.height - hdr_h).max(0.0),
            );
            cmds.push(DisplayCommand::PushClip(full_grid_clip));
            self.emit_drawings(sheet, vp, scroll_x, scroll_y, full_grid_clip, &mut cmds);
            cmds.push(DisplayCommand::PopClip);
        }

        // 6. Freeze pane divider lines.
        if self.frozen_rows > 0 {
            let y = hdr_h + (fh as f32) * zoom;
            let (x1, x2) = if self.right_to_left {
                (0.0, vp.width - hdr_w)
            } else {
                (hdr_w, vp.width)
            };
            cmds.push(DisplayCommand::DrawFreezeDivider { x1, y1: y, x2, y2: y });
        }
        if self.frozen_cols > 0 {
            let x = if self.right_to_left {
                vp.width - hdr_w - (fw as f32) * zoom
            } else {
                hdr_w + (fw as f32) * zoom
            };
            cmds.push(DisplayCommand::DrawFreezeDivider {
                x1: x,
                y1: hdr_h,
                x2: x,
                y2: vp.height,
            });
        }

        // 6. Column and row headers.
        if vp.show_headers {
            // Scrollable column headers
            cmds.push(DisplayCommand::PushClip(Rect::new(
                body_clip.x,
                0.0,
                body_clip.w,
                hdr_h,
            )));
            for c in scroll_col_start..=scroll_col_end {
                let w = sheet.col_width_px(c) * zoom;
                if w <= 0.0 {
                    continue;
                }
                let gx = ((self.cols.offset_of(c) - scroll_x) as f32) * zoom;
                let x = self.map_x(gx, w, vp);
                cmds.push(DisplayCommand::DrawHeaderCell {
                    rect: Rect::new(x, 0.0, w, hdr_h),
                    label: col_index_to_name(c),
                    selected: vp.selection.is_some_and(|s| s.contains_col(c)),
                    is_row_header: false,
                });
            }
            cmds.push(DisplayCommand::PopClip);

            // Frozen column headers
            if self.frozen_cols > 0 {
                for c in 0..self.frozen_cols {
                    let w = sheet.col_width_px(c) * zoom;
                    if w <= 0.0 {
                        continue;
                    }
                    let gx = (self.cols.offset_of(c) as f32) * zoom;
                    let x = self.map_x(gx, w, vp);
                    cmds.push(DisplayCommand::DrawHeaderCell {
                        rect: Rect::new(x, 0.0, w, hdr_h),
                        label: col_index_to_name(c),
                        selected: vp.selection.is_some_and(|s| s.contains_col(c)),
                        is_row_header: false,
                    });
                }
            }

            // Row headers
            let row_hdr_x = if self.right_to_left {
                vp.width - hdr_w
            } else {
                0.0
            };
            cmds.push(DisplayCommand::PushClip(Rect::new(
                row_hdr_x,
                hdr_h + (fh as f32) * zoom,
                hdr_w,
                body_clip.h,
            )));
            for r in scroll_row_start..=scroll_row_end {
                let h = sheet.row_height_px(r) * zoom;
                if h <= 0.0 {
                    continue;
                }
                let y = hdr_h + ((self.rows.offset_of(r) - scroll_y) as f32) * zoom;
                cmds.push(DisplayCommand::DrawHeaderCell {
                    rect: Rect::new(row_hdr_x, y, hdr_w, h),
                    label: (r + 1).to_string(),
                    selected: vp.selection.is_some_and(|s| s.contains_row(r)),
                    is_row_header: true,
                });
            }
            cmds.push(DisplayCommand::PopClip);

            if self.frozen_rows > 0 {
                for r in 0..self.frozen_rows {
                    let h = sheet.row_height_px(r) * zoom;
                    if h <= 0.0 {
                        continue;
                    }
                    let y = hdr_h + (self.rows.offset_of(r) as f32) * zoom;
                    cmds.push(DisplayCommand::DrawHeaderCell {
                        rect: Rect::new(row_hdr_x, y, hdr_w, h),
                        label: (r + 1).to_string(),
                        selected: vp.selection.is_some_and(|s| s.contains_row(r)),
                        is_row_header: true,
                    });
                }
            }

            // Corner header
            cmds.push(DisplayCommand::DrawCornerHeader {
                rect: Rect::new(row_hdr_x, 0.0, hdr_w, hdr_h),
            });
        }

        trace!(
            cmds = cmds.len(),
            rows = ?(scroll_row_start, scroll_row_end),
            cols = ?(scroll_col_start, scroll_col_end),
            "built virtualized display list"
        );

        DisplayList {
            viewport_width: vp.width,
            viewport_height: vp.height,
            zoom,
            right_to_left: self.right_to_left,
            header_col_width: hdr_w,
            header_row_height: hdr_h,
            visible_row_range: (scroll_row_start, scroll_row_end),
            visible_col_range: (scroll_col_start, scroll_col_end),
            commands: cmds,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_quadrant(
        &self,
        wb: &Workbook,
        sheet: &Sheet,
        vp: &Viewport,
        row_range: std::ops::RangeInclusive<u32>,
        col_range: std::ops::RangeInclusive<u32>,
        scroll_x: f64,
        scroll_y: f64,
        find_set: &HashSet<(u32, u32)>,
        cmds: &mut Vec<DisplayCommand>,
    ) {
        let zoom = vp.zoom.clamp(0.25, 4.0);
        let hdr_h = if vp.show_headers {
            self.header_row_height * zoom
        } else {
            0.0
        };

        let r_start = *row_range.start();
        let r_end = *row_range.end();
        let c_start = *col_range.start();
        let c_end = *col_range.end();

        // Collect merged ranges intersecting this quadrant.
        let active_merges: Vec<MergedRange> = sheet
            .merged_cells
            .iter()
            .copied()
            .filter(|m| {
                m.end_row >= r_start
                    && m.start_row <= r_end
                    && m.end_col >= c_start
                    && m.start_col <= c_end
            })
            .collect();

        // Gridlines first (under cell fills & borders).
        if sheet.show_gridlines {
            let y_top = hdr_h + ((self.rows.offset_of(r_start) - scroll_y) as f32) * zoom;
            let y_bot = hdr_h + ((self.rows.offset_of(r_end + 1) - scroll_y) as f32) * zoom;
            let gx_first = ((self.cols.offset_of(c_start) - scroll_x) as f32) * zoom;
            let gx_last = ((self.cols.offset_of(c_end + 1) - scroll_x) as f32) * zoom;
            let x_a = self.map_x(gx_first, 0.0, vp);
            let x_b = self.map_x(gx_last, 0.0, vp);
            let (x_min, x_max) = (x_a.min(x_b), x_a.max(x_b));

            for r in r_start..=r_end {
                let h = sheet.row_height_px(r) * zoom;
                if h <= 0.0 {
                    continue;
                }
                let y = hdr_h + ((self.rows.offset_of(r + 1) - scroll_y) as f32) * zoom;
                cmds.push(DisplayCommand::DrawGridLine {
                    x1: x_min,
                    y1: y,
                    x2: x_max,
                    y2: y,
                });
            }
            for c in c_start..=c_end {
                let w = sheet.col_width_px(c) * zoom;
                if w <= 0.0 {
                    continue;
                }
                let gx = ((self.cols.offset_of(c + 1) - scroll_x) as f32) * zoom;
                let x = self.map_x(gx, 0.0, vp);
                cmds.push(DisplayCommand::DrawGridLine {
                    x1: x,
                    y1: y_top,
                    x2: x,
                    y2: y_bot,
                });
            }
        }

        // Track emitted merged anchors so a merged cell spanning rows/cols is drawn once.
        let mut emitted_merges: HashSet<(u32, u32)> = HashSet::new();

        for r in r_start..=r_end {
            let row_h = sheet.row_height_px(r) * zoom;
            if row_h <= 0.0 {
                continue;
            }
            let cell_y = hdr_h + ((self.rows.offset_of(r) - scroll_y) as f32) * zoom;

            for c in c_start..=c_end {
                let col_w = sheet.col_width_px(c) * zoom;
                if col_w <= 0.0 {
                    continue;
                }

                // Check merged cell membership.
                let merge = active_merges.iter().copied().find(|m| m.contains(r, c));
                let (anchor_r, anchor_c, rect) = if let Some(m) = merge {
                    if !emitted_merges.insert((m.start_row, m.start_col)) {
                        continue;
                    }
                    let y0 = hdr_h + ((self.rows.offset_of(m.start_row) - scroll_y) as f32) * zoom;
                    let y1 =
                        hdr_h + ((self.rows.offset_of(m.end_row + 1) - scroll_y) as f32) * zoom;
                    let gx0 = ((self.cols.offset_of(m.start_col) - scroll_x) as f32) * zoom;
                    let gx1 = ((self.cols.offset_of(m.end_col + 1) - scroll_x) as f32) * zoom;
                    let w = (gx1 - gx0).max(0.0);
                    let x = self.map_x(gx0, w, vp);
                    (m.start_row, m.start_col, Rect::new(x, y0, w, (y1 - y0).max(0.0)))
                } else {
                    let gx = ((self.cols.offset_of(c) - scroll_x) as f32) * zoom;
                    let x = self.map_x(gx, col_w, vp);
                    (r, c, Rect::new(x, cell_y, col_w, row_h))
                };

                if let Some(cell) = sheet.get_cell(anchor_r, anchor_c) {
                    let style = wb.style(cell.style_id);

                    // Fill background (also paints over internal gridlines for merged cells).
                    if let Some(bg) = style.fill.background {
                        cmds.push(DisplayCommand::FillRect { rect, color: bg });
                    } else if merge.is_some() {
                        // Opaque paper-colored fill for unstyled merged cell would hide gridlines,
                        // handled cleanly by emitting a subtle marker or letting renderer fill.
                    }

                    // Borders (mirror left/right visually in RTL sheets for logical start/end).
                    let (left_edge, right_edge) = if self.right_to_left {
                        (style.borders.right, style.borders.left)
                    } else {
                        (style.borders.left, style.borders.right)
                    };
                    emit_border_edge(cmds, left_edge, rect.x, rect.y, rect.x, rect.bottom());
                    emit_border_edge(
                        cmds,
                        right_edge,
                        rect.right(),
                        rect.y,
                        rect.right(),
                        rect.bottom(),
                    );
                    emit_border_edge(cmds, style.borders.top, rect.x, rect.y, rect.right(), rect.y);
                    emit_border_edge(
                        cmds,
                        style.borders.bottom,
                        rect.x,
                        rect.bottom(),
                        rect.right(),
                        rect.bottom(),
                    );

                    // Formatted display text.
                    let formatted = wb.format_cell_styled(&cell.value, cell.style_id);
                    if !formatted.text.is_empty() {
                        let text_is_rtl = match style.alignment.reading_order {
                            2 => true,
                            1 => false,
                            _ => is_rtl_text(&formatted.text) || self.right_to_left,
                        };
                        let h_align = resolve_h_align(
                            style.alignment.horizontal,
                            &cell.value,
                            self.right_to_left,
                            text_is_rtl,
                        );
                        let text_color = formatted.color.or(style.font.color);
                        cmds.push(DisplayCommand::DrawText {
                            rect,
                            text: formatted.text,
                            style: TextStyleSpec {
                                font_family: style.font.family.clone(),
                                font_size_pt: style.font.size_pt * zoom,
                                bold: style.font.bold,
                                italic: style.font.italic,
                                rtl: text_is_rtl,
                            },
                            color: text_color,
                            h_align,
                            v_align: style.alignment.vertical,
                            wrap: style.alignment.wrap_text,
                            underline: style.font.underline || cell.hyperlink.is_some(),
                            strikethrough: style.font.strikethrough,
                            rotation_deg: style.alignment.text_rotation,
                            is_hyperlink: cell.hyperlink.is_some(),
                        });
                    }
                }

                // Find match highlight
                if find_set.contains(&(anchor_r, anchor_c)) {
                    let is_current = vp.current_find_match == Some((anchor_r, anchor_c));
                    cmds.push(DisplayCommand::DrawFindHighlight { rect, is_current });
                }

                // Selection overlay
                if let Some(sel) = vp.selection {
                    if sel.contains_cell(anchor_r, anchor_c) {
                        cmds.push(DisplayCommand::DrawSelectionFill { rect });
                    }
                    if sel.focus_row == anchor_r && sel.focus_col == anchor_c {
                        cmds.push(DisplayCommand::DrawSelectionBorder {
                            rect,
                            is_active: true,
                        });
                    }
                }
            }
        }
    }

    fn emit_drawings(
        &self,
        sheet: &Sheet,
        vp: &Viewport,
        scroll_x: f64,
        scroll_y: f64,
        clip: Rect,
        cmds: &mut Vec<DisplayCommand>,
    ) {
        let zoom = vp.zoom.clamp(0.25, 4.0);
        let hdr_h = if vp.show_headers {
            self.header_row_height * zoom
        } else {
            0.0
        };

        let anchor_to_rect = |a: &crate::model::DrawingAnchor| -> Rect {
            let y0 = hdr_h + ((self.rows.offset_of(a.from_row) - scroll_y) as f32) * zoom;
            let h = a.height_px.map(|px| px * zoom).unwrap_or_else(|| {
                let y1 = hdr_h + ((self.rows.offset_of(a.to_row + 1) - scroll_y) as f32) * zoom;
                (y1 - y0).max(64.0 * zoom)
            });
            let gx0 = ((self.cols.offset_of(a.from_col) - scroll_x) as f32) * zoom;
            let w = a.width_px.map(|px| px * zoom).unwrap_or_else(|| {
                let gx1 = ((self.cols.offset_of(a.to_col + 1) - scroll_x) as f32) * zoom;
                (gx1 - gx0).max(120.0 * zoom)
            });
            let x = self.map_x(gx0, w, vp);
            Rect::new(x, y0, w, h)
        };

        for img in &sheet.images {
            let rect = anchor_to_rect(&img.anchor);
            if rect.intersects(clip) {
                cmds.push(DisplayCommand::DrawImagePlaceholder {
                    rect,
                    name: img.name.clone(),
                    description: img.description.clone(),
                });
            }
        }
        for ch in &sheet.charts {
            let rect = anchor_to_rect(&ch.anchor);
            if rect.intersects(clip) {
                cmds.push(DisplayCommand::DrawChartPlaceholder {
                    rect,
                    chart: ch.clone(),
                });
            }
        }
    }
}

fn emit_border_edge(
    cmds: &mut Vec<DisplayCommand>,
    edge: BorderEdge,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) {
    if edge.style == BorderLineStyle::None {
        return;
    }
    let dashed = matches!(edge.style, BorderLineStyle::Dashed | BorderLineStyle::Dotted);
    cmds.push(DisplayCommand::StrokeLine {
        x1,
        y1,
        x2,
        y2,
        width: edge.style.width_px(),
        color: edge.color.unwrap_or(Color::rgb(64, 64, 64)),
        dashed,
    });
}

fn resolve_h_align(
    explicit: HorizontalAlign,
    value: &CellValue,
    sheet_rtl: bool,
    text_is_rtl: bool,
) -> HorizontalAlign {
    if explicit != HorizontalAlign::General {
        return explicit;
    }
    match value {
        CellValue::Number(_) => {
            if sheet_rtl {
                HorizontalAlign::Left
            } else {
                HorizontalAlign::Right
            }
        }
        CellValue::Bool(_) | CellValue::Error(_) => HorizontalAlign::Center,
        _ => {
            if text_is_rtl || sheet_rtl {
                HorizontalAlign::Right
            } else {
                HorizontalAlign::Left
            }
        }
    }
}
