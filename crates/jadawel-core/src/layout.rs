//! Virtualized spreadsheet grid layout engine.
//!
//! Computes only the visible cell range in `O(log K + visible_cells)` time
//! (where `K` is the number of custom-sized/hidden row or column spans),
//! clamps freeze panes to the viewport, indexes merged cells in O(1), supports
//! text overflow into empty neighboring cells, and emits a renderer-agnostic
//! [`DisplayList`] with zero GUI dependencies.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tracing::trace;

use crate::model::{
    col_index_to_name, visible_size_px, BorderEdge, BorderLineStyle, CellValue, ChartModel, Color,
    HorizontalAlign, MergedRange, RichTextRun, Sheet, VerticalAlign, Workbook,
    MAX_CELL_TEXT_CHARS, MIN_CELL_SIZE_PX,
};
use crate::text::{is_rtl_char, is_rtl_text, TextMeasurer, TextStyleSpec};

/// Most visible cells one frame lays out across all four freeze-pane quadrants.
///
/// A 4096 x 4096 viewport at 50 % zoom with default row and column sizes shows about
/// 44,000 cells, so ordinary sheets never reach this. A sheet made of minimum-size rows
/// and columns would otherwise put hundreds of thousands of cells into every frame.
pub const MAX_FRAME_CELLS: usize = 80_000;

/// Rows per band in the large-merge index.
const MERGE_ROW_BAND: u32 = 32;
/// A large merge spanning more bands than this is kept in the short "tall" list instead.
const MERGE_MAX_BANDS_PER_RANGE: u32 = 512;
/// Most large merges indexed in one row band (valid sheets cannot overlap merges, so
/// only overlapping, hostile input gets anywhere near this).
const MERGE_MAX_PER_BAND: usize = 1_024;
/// Most "tall" large merges kept.
const MERGE_MAX_TALL: usize = 1_024;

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
        /// Anchor cell rectangle used for alignment and baseline positioning.
        rect: Rect,
        /// Clip rectangle (equals `rect` normally, or expands into empty neighboring
        /// cells when unwrapped text overflows).
        clip_rect: Rect,
        text: String,
        /// Optional rich-text runs for multi-styled cells.
        runs: Option<Arc<[RichTextRun]>>,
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
    /// `true` when the frame hit [`MAX_FRAME_CELLS`] and the remaining visible cells
    /// were left out.
    pub cells_truncated: bool,
    pub commands: Vec<DisplayCommand>,
}

/// Remaining per-frame cell allowance shared by the freeze-pane quadrants.
#[derive(Debug, Clone, Copy)]
struct FrameBudget {
    cells_left: usize,
    truncated: bool,
}

/// Piecewise constant custom-size span `(start..=end)` for `SparseAxis`.
#[derive(Debug, Clone, Copy)]
struct AxisSpan {
    start: u32,
    end: u32,
    size: f64,
    /// Cumulative `(actual - default)` strictly before `start`.
    prefix_delta_before: f64,
}

/// Sparse piecewise-delta axis index providing O(log K) offset lookups for
/// sheets with up to 1,048,576 rows AND huge hidden empty-row runs.
#[derive(Debug, Clone)]
struct SparseAxis {
    default_size: f64,
    extent: u32,
    spans: Vec<AxisSpan>,
}

impl SparseAxis {
    fn build(
        default_size: f64,
        extent: u32,
        point_sizes: impl Iterator<Item = (u32, f64)>,
        hidden_ranges: &[(u32, u32)],
    ) -> Self {
        let mut raw: Vec<(u32, u32, f64)> = Vec::new();
        for &(s, e) in hidden_ranges {
            if s < extent {
                raw.push((s, e.min(extent.saturating_sub(1)), 0.0));
            }
        }
        for (idx, sz) in point_sizes {
            if idx < extent && (sz - default_size).abs() > 1e-6 {
                raw.push((idx, idx, sz));
            }
        }
        raw.sort_by_key(|&(s, e, _)| (s, e));

        // Coalesce overlapping/adjacent spans cleanly so `spans` is strictly disjoint and sorted.
        let mut disjoint: Vec<(u32, u32, f64)> = Vec::with_capacity(raw.len());
        for (s, e, sz) in raw {
            let mut next_push: Option<(u32, u32, f64)> = Some((s, e, sz));
            if let Some(last) = disjoint.last_mut() {
                if s <= last.1 {
                    if (last.2 - sz).abs() < 1e-6 {
                        last.1 = last.1.max(e);
                        next_push = None;
                    } else if e > last.1 {
                        next_push = Some((last.1.saturating_add(1), e, sz));
                    } else {
                        next_push = None;
                    }
                } else if s == last.1.saturating_add(1) && (last.2 - sz).abs() < 1e-6 {
                    last.1 = e;
                    next_push = None;
                }
            }
            if let Some(item) = next_push {
                disjoint.push(item);
            }
        }

        let mut spans = Vec::with_capacity(disjoint.len());
        let mut acc = 0.0f64;
        for (s, e, sz) in disjoint {
            spans.push(AxisSpan {
                start: s,
                end: e,
                size: sz,
                prefix_delta_before: acc,
            });
            let count = e.saturating_sub(s).saturating_add(1) as f64;
            acc += count * (sz - default_size);
        }

        Self {
            default_size,
            extent,
            spans,
        }
    }

    /// Logical start offset of item `index` (in unscaled sheet pixels).
    fn offset_of(&self, index: u32) -> f64 {
        let idx = index.min(self.extent);
        let base = idx as f64 * self.default_size;
        if idx == 0 || self.spans.is_empty() {
            return base;
        }
        // Last span with `start < idx`.
        let pos = self.spans.partition_point(|sp| sp.start < idx);
        if pos == 0 {
            return base;
        }
        let sp = self.spans[pos - 1];
        if idx <= sp.end {
            let inside = (idx - sp.start) as f64;
            base + sp.prefix_delta_before + inside * (sp.size - self.default_size)
        } else {
            let full = sp.end.saturating_sub(sp.start).saturating_add(1) as f64;
            base + sp.prefix_delta_before + full * (sp.size - self.default_size)
        }
    }

    fn total_size(&self) -> f64 {
        self.offset_of(self.extent)
    }

    fn index_at(&self, pos: f64) -> u32 {
        if pos <= 0.0 || self.extent == 0 {
            return 0;
        }
        let mut lo = 0u32;
        let mut hi = self.extent.saturating_sub(1);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.offset_of(mid.saturating_add(1)) <= pos {
                lo = mid.saturating_add(1);
            } else {
                hi = mid;
            }
        }
        lo
    }
}

/// Fast spatial index for merged ranges so per-cell lookup stays cheap even with
/// tens of thousands of merges.
#[derive(Debug, Clone, Default)]
struct MergeIndex {
    /// Direct lookup for small/medium merged cells (area <= 2,048).
    cell_to_merge: HashMap<(u32, u32), MergedRange>,
    /// Giant merged ranges (deduplicated), addressed by the two indexes below.
    large_merges: Vec<MergedRange>,
    /// `row / MERGE_ROW_BAND` -> indices into `large_merges` that touch that band.
    row_bands: HashMap<u32, Vec<u32>>,
    /// Indices of large merges too tall to list in every band they cross.
    tall_merges: Vec<u32>,
}

impl MergeIndex {
    fn build(merges: &[MergedRange]) -> Self {
        let mut cell_to_merge = HashMap::new();
        let mut large_merges: Vec<MergedRange> = Vec::new();
        let mut row_bands: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut tall_merges: Vec<u32> = Vec::new();
        let mut seen: HashSet<MergedRange> = HashSet::new();

        for &m in merges {
            if !seen.insert(m) {
                continue;
            }
            let rows = m.end_row.saturating_sub(m.start_row).saturating_add(1) as u64;
            let cols = m.end_col.saturating_sub(m.start_col).saturating_add(1) as u64;
            if rows.saturating_mul(cols) <= 2_048 && cell_to_merge.len() < 250_000 {
                for r in m.start_row..=m.end_row {
                    for c in m.start_col..=m.end_col {
                        cell_to_merge.entry((r, c)).or_insert(m);
                    }
                }
                continue;
            }
            if large_merges.len() >= u32::MAX as usize {
                break;
            }
            let idx = large_merges.len() as u32;
            let first_band = m.start_row / MERGE_ROW_BAND;
            let last_band = m.end_row.max(m.start_row) / MERGE_ROW_BAND;
            if last_band - first_band < MERGE_MAX_BANDS_PER_RANGE {
                for band in first_band..=last_band {
                    let list = row_bands.entry(band).or_default();
                    if list.len() < MERGE_MAX_PER_BAND {
                        list.push(idx);
                    }
                }
            } else if tall_merges.len() < MERGE_MAX_TALL {
                tall_merges.push(idx);
            }
            large_merges.push(m);
        }
        Self {
            cell_to_merge,
            large_merges,
            row_bands,
            tall_merges,
        }
    }

    fn get(&self, row: u32, col: u32) -> Option<MergedRange> {
        if let Some(&m) = self.cell_to_merge.get(&(row, col)) {
            return Some(m);
        }
        if self.large_merges.is_empty() {
            return None;
        }
        if let Some(list) = self.row_bands.get(&(row / MERGE_ROW_BAND)) {
            for &idx in list {
                let m = self.large_merges[idx as usize];
                if m.contains(row, col) {
                    return Some(m);
                }
            }
        }
        self.tall_merges
            .iter()
            .map(|&idx| self.large_merges[idx as usize])
            .find(|m| m.contains(row, col))
    }
}

/// Virtualized layout state for a single [`Sheet`].
#[derive(Debug, Clone)]
pub struct GridLayout {
    rows: SparseAxis,
    cols: SparseAxis,
    merges: MergeIndex,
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
        // Sizes go through `visible_size_px`, exactly like `Sheet::row_height_px` and
        // `Sheet::col_width_px`, so offsets and per-cell sizes can never disagree.
        let rows = SparseAxis::build(
            sheet.default_row_height_px.max(MIN_CELL_SIZE_PX) as f64,
            extent_rows,
            sheet.rows.iter().map(|(&r, spec)| {
                let h = if spec.hidden {
                    0.0
                } else {
                    visible_size_px(spec.height_px, sheet.default_row_height_px) as f64
                };
                (r, h)
            }),
            &sheet.hidden_row_ranges,
        );
        let cols = SparseAxis::build(
            sheet.default_col_width_px.max(MIN_CELL_SIZE_PX) as f64,
            extent_cols,
            sheet.columns.iter().map(|(&c, spec)| {
                let w = if spec.hidden {
                    0.0
                } else {
                    visible_size_px(spec.width_px, sheet.default_col_width_px) as f64
                };
                (c, w)
            }),
            &[],
        );

        let frozen_rows = sheet.freeze_panes.frozen_rows.min(extent_rows);
        let frozen_cols = sheet.freeze_panes.frozen_cols.min(extent_cols);

        let digits = extent_rows.to_string().len().max(3);
        let header_col_width = (digits as f32 * 8.5 + 16.0).clamp(42.0, 80.0);

        Self {
            rows,
            cols,
            merges: MergeIndex::build(&sheet.merged_cells),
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

    pub fn header_col_width(&self) -> f32 {
        self.header_col_width
    }

    pub fn header_row_height(&self) -> f32 {
        self.header_row_height
    }

    /// Computes effective visible frozen row/col counts clamped to viewport dimensions
    /// so hostile `ySplit=1048575` cannot force emitting millions of off-screen rows.
    fn effective_frozen_counts(&self, grid_view_w: f64, grid_view_h: f64) -> (u32, u32, f64, f64) {
        let vis_frozen_rows = if self.frozen_rows == 0 || grid_view_h <= 0.0 {
            0
        } else {
            let max_vis_row = self.rows.index_at(grid_view_h).saturating_add(1);
            self.frozen_rows.min(max_vis_row)
        };
        let vis_frozen_cols = if self.frozen_cols == 0 || grid_view_w <= 0.0 {
            0
        } else {
            let max_vis_col = self.cols.index_at(grid_view_w).saturating_add(1);
            self.frozen_cols.min(max_vis_col)
        };
        let fh = self.rows.offset_of(vis_frozen_rows).min(grid_view_h);
        let fw = self.cols.offset_of(vis_frozen_cols).min(grid_view_w);
        (vis_frozen_rows, vis_frozen_cols, fw, fh)
    }

    fn map_x(&self, grid_offset_px: f32, width_px: f32, vp: &Viewport) -> f32 {
        let hdr_w = if vp.show_headers {
            self.header_col_width * vp.zoom
        } else {
            0.0
        };
        if self.right_to_left {
            vp.width - hdr_w - grid_offset_px - width_px
        } else {
            hdr_w + grid_offset_px
        }
    }

    /// Hit-tests viewport coordinates `(px, py)` back into a sheet cell `(row, col)`,
    /// honoring RTL layout, zoom, headers, freeze panes, and resolving merged cells
    /// to their anchor `(start_row, start_col)`.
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

        let grid_view_w = ((vp.width - hdr_w).max(0.0)) as f64 / z;
        let grid_view_h = ((vp.height - hdr_h).max(0.0)) as f64 / z;
        let (_, _, fw, fh) = self.effective_frozen_counts(grid_view_w, grid_view_h);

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
        if let Some(m) = self.merges.get(row, col) {
            Some((m.start_row, m.start_col))
        } else {
            Some((row, col))
        }
    }

    /// Builds the virtualized [`DisplayList`] for only the visible cells in `vp`.
    #[tracing::instrument(skip(self, wb, sheet, vp, measurer), fields(sheet = %sheet.name, w = vp.width, h = vp.height, zoom = vp.zoom))]
    pub fn build_display_list(
        &self,
        wb: &Workbook,
        sheet: &Sheet,
        vp: &Viewport,
        measurer: &dyn TextMeasurer,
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

        let (vis_frozen_rows, vis_frozen_cols, fw, fh) =
            self.effective_frozen_counts(grid_view_w, grid_view_h);

        let scroll_x = vp.scroll_x.max(0.0);
        let scroll_y = vp.scroll_y.max(0.0);

        let has_scroll_rows = grid_view_h > fh + 0.5 && self.frozen_rows < self.rows.extent;
        let has_scroll_cols = grid_view_w > fw + 0.5 && self.frozen_cols < self.cols.extent;

        let scroll_row_start = self.rows.index_at(fh + scroll_y).max(self.frozen_rows);
        let scroll_row_end = self
            .rows
            .index_at(fh + scroll_y + (grid_view_h - fh).max(0.0))
            .min(self.rows.extent.saturating_sub(1));

        let scroll_col_start = self.cols.index_at(fw + scroll_x).max(self.frozen_cols);
        let scroll_col_end = self
            .cols
            .index_at(fw + scroll_x + (grid_view_w - fw).max(0.0))
            .min(self.cols.extent.saturating_sub(1));

        let mut cmds = Vec::with_capacity(512);
        let find_set: HashSet<(u32, u32)> = vp.find_matches.iter().copied().collect();
        let mut budget = FrameBudget {
            cells_left: MAX_FRAME_CELLS,
            truncated: false,
        };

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

        // 1. Scrollable body quadrant
        if has_scroll_rows
            && has_scroll_cols
            && scroll_row_start <= scroll_row_end
            && scroll_col_start <= scroll_col_end
        {
            cmds.push(DisplayCommand::PushClip(body_clip));
            self.emit_quadrant(
                wb,
                sheet,
                vp,
                scroll_row_start..=scroll_row_end,
                scroll_col_start..=scroll_col_end,
                self.frozen_cols,
                scroll_x,
                scroll_y,
                &find_set,
                measurer,
                &mut budget,
                &mut cmds,
            );
            cmds.push(DisplayCommand::PopClip);
        }

        // 2. Frozen top strip (visible frozen rows × scrollable cols)
        if vis_frozen_rows > 0 && has_scroll_cols && scroll_col_start <= scroll_col_end {
            let clip = Rect::new(body_clip.x, hdr_h, body_clip.w, (fh as f32) * zoom);
            cmds.push(DisplayCommand::PushClip(clip));
            self.emit_quadrant(
                wb,
                sheet,
                vp,
                0..=vis_frozen_rows - 1,
                scroll_col_start..=scroll_col_end,
                self.frozen_cols,
                scroll_x,
                0.0,
                &find_set,
                measurer,
                &mut budget,
                &mut cmds,
            );
            cmds.push(DisplayCommand::PopClip);
        }

        // 3. Frozen side strip (scrollable rows × visible frozen cols)
        if vis_frozen_cols > 0 && has_scroll_rows && scroll_row_start <= scroll_row_end {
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
                0..=vis_frozen_cols - 1,
                0,
                0.0,
                scroll_y,
                &find_set,
                measurer,
                &mut budget,
                &mut cmds,
            );
            cmds.push(DisplayCommand::PopClip);
        }

        // 4. Frozen corner (visible frozen rows × visible frozen cols)
        if vis_frozen_rows > 0 && vis_frozen_cols > 0 {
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
                0..=vis_frozen_rows - 1,
                0..=vis_frozen_cols - 1,
                0,
                0.0,
                0.0,
                &find_set,
                measurer,
                &mut budget,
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

        // 6. Freeze pane divider lines (only if divider falls inside viewport).
        if vis_frozen_rows > 0 && fh < grid_view_h {
            let y = hdr_h + (fh as f32) * zoom;
            let (x1, x2) = if self.right_to_left {
                (0.0, vp.width - hdr_w)
            } else {
                (hdr_w, vp.width)
            };
            cmds.push(DisplayCommand::DrawFreezeDivider { x1, y1: y, x2, y2: y });
        }
        if vis_frozen_cols > 0 && fw < grid_view_w {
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

        // 7. Column and row headers (strictly bounded to visible rows/cols).
        if vp.show_headers {
            if has_scroll_cols && scroll_col_start <= scroll_col_end {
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
            }

            if vis_frozen_cols > 0 {
                for c in 0..vis_frozen_cols {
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

            let row_hdr_x = if self.right_to_left {
                vp.width - hdr_w
            } else {
                0.0
            };
            if has_scroll_rows && scroll_row_start <= scroll_row_end {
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
                        label: r.saturating_add(1).to_string(),
                        selected: vp.selection.is_some_and(|s| s.contains_row(r)),
                        is_row_header: true,
                    });
                }
                cmds.push(DisplayCommand::PopClip);
            }

            if vis_frozen_rows > 0 {
                for r in 0..vis_frozen_rows {
                    let h = sheet.row_height_px(r) * zoom;
                    if h <= 0.0 {
                        continue;
                    }
                    let y = hdr_h + (self.rows.offset_of(r) as f32) * zoom;
                    cmds.push(DisplayCommand::DrawHeaderCell {
                        rect: Rect::new(row_hdr_x, y, hdr_w, h),
                        label: r.saturating_add(1).to_string(),
                        selected: vp.selection.is_some_and(|s| s.contains_row(r)),
                        is_row_header: true,
                    });
                }
            }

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
            cells_truncated: budget.truncated,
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
        pane_col_min: u32,
        scroll_x: f64,
        scroll_y: f64,
        find_set: &HashSet<(u32, u32)>,
        _measurer: &dyn TextMeasurer,
        budget: &mut FrameBudget,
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
        let pane_col_max = if pane_col_min == 0 && self.frozen_cols > 0 {
            self.frozen_cols.saturating_sub(1)
        } else {
            self.cols.extent.saturating_sub(1)
        };

        // 1. Gridlines first (under fills & borders).
        if sheet.show_gridlines {
            let y_top = hdr_h + ((self.rows.offset_of(r_start) - scroll_y) as f32) * zoom;
            let y_bot =
                hdr_h + ((self.rows.offset_of(r_end.saturating_add(1)) - scroll_y) as f32) * zoom;
            let gx_first = ((self.cols.offset_of(c_start) - scroll_x) as f32) * zoom;
            let gx_last = ((self.cols.offset_of(c_end.saturating_add(1)) - scroll_x) as f32) * zoom;
            let x_a = self.map_x(gx_first, 0.0, vp);
            let x_b = self.map_x(gx_last, 0.0, vp);
            let (x_min, x_max) = (x_a.min(x_b), x_a.max(x_b));

            for r in r_start..=r_end {
                let h = sheet.row_height_px(r) * zoom;
                if h <= 0.0 {
                    continue;
                }
                let y =
                    hdr_h + ((self.rows.offset_of(r.saturating_add(1)) - scroll_y) as f32) * zoom;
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
                let gx = ((self.cols.offset_of(c.saturating_add(1)) - scroll_x) as f32) * zoom;
                let x = self.map_x(gx, 0.0, vp);
                cmds.push(DisplayCommand::DrawGridLine {
                    x1: x,
                    y1: y_top,
                    x2: x,
                    y2: y_bot,
                });
            }
        }

        // 2. Collect cell fills/borders first, then text (so overflowing text paints
        //    cleanly on top of empty neighboring cells' gridlines!).
        let mut emitted_merges: HashSet<(u32, u32)> = HashSet::new();
        let mut text_cmds: Vec<DisplayCommand> = Vec::new();
        let mut overlay_cmds: Vec<DisplayCommand> = Vec::new();

        'rows: for r in r_start..=r_end {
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
                if budget.cells_left == 0 {
                    budget.truncated = true;
                    break 'rows;
                }
                budget.cells_left -= 1;

                let merge = self.merges.get(r, c);
                let (anchor_r, anchor_c, rect) = if let Some(m) = merge {
                    if !emitted_merges.insert((m.start_row, m.start_col)) {
                        continue;
                    }
                    let y0 =
                        hdr_h + ((self.rows.offset_of(m.start_row) - scroll_y) as f32) * zoom;
                    let y1 = hdr_h
                        + ((self.rows.offset_of(m.end_row.saturating_add(1)) - scroll_y) as f32)
                            * zoom;
                    let gx0 = ((self.cols.offset_of(m.start_col) - scroll_x) as f32) * zoom;
                    let gx1 = ((self.cols.offset_of(m.end_col.saturating_add(1)) - scroll_x)
                        as f32)
                        * zoom;
                    let w = (gx1 - gx0).max(0.0);
                    let x = self.map_x(gx0, w, vp);
                    (
                        m.start_row,
                        m.start_col,
                        Rect::new(x, y0, w, (y1 - y0).max(0.0)),
                    )
                } else {
                    let gx = ((self.cols.offset_of(c) - scroll_x) as f32) * zoom;
                    let x = self.map_x(gx, col_w, vp);
                    (r, c, Rect::new(x, cell_y, col_w, row_h))
                };

                if let Some(cell) = sheet.get_cell(anchor_r, anchor_c) {
                    let style = wb.style(cell.style_id);

                    if let Some(bg) = style.fill.background {
                        cmds.push(DisplayCommand::FillRect { rect, color: bg });
                    }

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

                    let formatted = wb.format_cell_styled(&cell.value, cell.style_id);
                    if !formatted.text.is_empty() {
                        // Cap text length to Excel's 32,767 char limit before display list emission.
                        let text = truncate_chars(formatted.text, MAX_CELL_TEXT_CHARS);
                        let text_is_rtl =
                            resolve_base_rtl(&cell.value, &text, style.alignment.reading_order);
                        let h_align = resolve_h_align(
                            style.alignment.horizontal,
                            &cell.value,
                            self.right_to_left,
                            style.alignment.reading_order,
                            text_is_rtl,
                        );
                        let text_color = formatted.color.or(style.font.color);
                        let runs = match &cell.value {
                            CellValue::RichText(r_arc) => Some(r_arc.clone()),
                            _ => None,
                        };

                        // Compute overflow clip rect into empty neighboring cells when
                        // unwrapped, unrotated, and non-merged.
                        let clip_rect = if !style.alignment.wrap_text
                            && style.alignment.text_rotation == 0
                            && merge.is_none()
                        {
                            self.compute_overflow_clip_rect(
                                sheet,
                                anchor_r,
                                anchor_c,
                                rect,
                                h_align,
                                pane_col_min,
                                pane_col_max,
                                zoom,
                            )
                        } else {
                            rect
                        };

                        text_cmds.push(DisplayCommand::DrawText {
                            rect,
                            clip_rect,
                            text,
                            runs,
                            style: TextStyleSpec {
                                font_family: style.font.family.to_string(),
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

                if find_set.contains(&(anchor_r, anchor_c)) {
                    let is_current = vp.current_find_match == Some((anchor_r, anchor_c));
                    overlay_cmds.push(DisplayCommand::DrawFindHighlight { rect, is_current });
                }

                if let Some(sel) = vp.selection {
                    if sel.contains_cell(anchor_r, anchor_c) {
                        overlay_cmds.push(DisplayCommand::DrawSelectionFill { rect });
                    }
                    if sel.focus_row == anchor_r && sel.focus_col == anchor_c {
                        overlay_cmds.push(DisplayCommand::DrawSelectionBorder {
                            rect,
                            is_active: true,
                        });
                    }
                }
            }
        }

        cmds.extend(text_cmds);
        cmds.extend(overlay_cmds);
    }

    /// Expands a cell's horizontal text clip rect into adjacent empty, unmerged
    /// cells (up to 16 columns) within the same freeze-pane strip.
    #[allow(clippy::too_many_arguments)]
    fn compute_overflow_clip_rect(
        &self,
        sheet: &Sheet,
        row: u32,
        col: u32,
        cell_rect: Rect,
        h_align: HorizontalAlign,
        pane_col_min: u32,
        pane_col_max: u32,
        zoom: f32,
    ) -> Rect {
        let is_empty_neighbor = |c: u32| -> bool {
            if self.merges.get(row, c).is_some() {
                return false;
            }
            sheet
                .get_cell(row, c)
                .map(|cell| cell.value.is_empty())
                .unwrap_or(true)
        };

        // Visual direction helpers:
        // In LTR, visual right = col + 1, visual left = col - 1.
        // In RTL, visual right = col - 1, visual left = col + 1.
        let step_visual_right = |c: u32| -> Option<u32> {
            if self.right_to_left {
                if c > pane_col_min {
                    Some(c - 1)
                } else {
                    None
                }
            } else if c < pane_col_max {
                Some(c + 1)
            } else {
                None
            }
        };
        let step_visual_left = |c: u32| -> Option<u32> {
            if self.right_to_left {
                if c < pane_col_max {
                    Some(c + 1)
                } else {
                    None
                }
            } else if c > pane_col_min {
                Some(c - 1)
            } else {
                None
            }
        };

        let mut x0 = cell_rect.x;
        let mut x1 = cell_rect.right();

        let expand_right = matches!(
            h_align,
            HorizontalAlign::Left | HorizontalAlign::Center | HorizontalAlign::General
        );
        let expand_left = matches!(h_align, HorizontalAlign::Right | HorizontalAlign::Center);

        if expand_right {
            let mut cur = col;
            for _ in 0..16 {
                let Some(next) = step_visual_right(cur) else {
                    break;
                };
                if !is_empty_neighbor(next) {
                    break;
                }
                x1 += sheet.col_width_px(next) * zoom;
                cur = next;
            }
        }
        if expand_left {
            let mut cur = col;
            for _ in 0..16 {
                let Some(prev) = step_visual_left(cur) else {
                    break;
                };
                if !is_empty_neighbor(prev) {
                    break;
                }
                x0 -= sheet.col_width_px(prev) * zoom;
                cur = prev;
            }
        }

        Rect::new(x0, cell_rect.y, (x1 - x0).max(cell_rect.w), cell_rect.h)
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
                let y1 = hdr_h
                    + ((self.rows.offset_of(a.to_row.saturating_add(1)) - scroll_y) as f32) * zoom;
                (y1 - y0).max(64.0 * zoom)
            });
            let gx0 = ((self.cols.offset_of(a.from_col) - scroll_x) as f32) * zoom;
            let w = a.width_px.map(|px| px * zoom).unwrap_or_else(|| {
                let gx1 = ((self.cols.offset_of(a.to_col.saturating_add(1)) - scroll_x) as f32)
                    * zoom;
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

fn truncate_chars(s: String, max_chars: usize) -> String {
    if s.len() <= max_chars {
        return s;
    }
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => s[..byte_idx].to_string(),
        None => s,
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

/// Base (paragraph) direction a cell's displayed text is shaped with.
///
/// The sheet's own right-to-left flag is deliberately not an input: it mirrors the grid
/// and picks the default alignment, but it must not reorder the characters inside a cell.
/// - A number, boolean or error whose displayed text has no right-to-left letters is
///   always left-to-right, so `-1,234.50` or `58.0%` can never come out reordered.
/// - Otherwise an explicit reading order wins (`1` = LTR, `2` = RTL).
/// - Otherwise the first strong character of the displayed text decides, and text with
///   no strong character at all is left-to-right.
fn resolve_base_rtl(value: &CellValue, text: &str, reading_order: u8) -> bool {
    let numeric_like = matches!(
        value,
        CellValue::Number(_) | CellValue::Bool(_) | CellValue::Error(_)
    );
    if numeric_like && !text.chars().any(is_rtl_char) {
        return false;
    }
    match reading_order {
        2 => true,
        1 => false,
        _ => is_rtl_text(text),
    }
}

fn resolve_h_align(
    explicit: HorizontalAlign,
    value: &CellValue,
    sheet_rtl: bool,
    reading_order: u8,
    text_is_rtl: bool,
) -> HorizontalAlign {
    if explicit != HorizontalAlign::General {
        return explicit;
    }
    match value {
        CellValue::Number(_) => {
            if sheet_rtl && reading_order != 1 {
                HorizontalAlign::Left
            } else {
                HorizontalAlign::Right
            }
        }
        CellValue::Bool(_) | CellValue::Error(_) => HorizontalAlign::Center,
        _ => {
            // Respect explicit reading_order: 1 = LTR (Left), 2 = RTL (Right),
            // even on an RTL or LTR sheet.
            match reading_order {
                1 => HorizontalAlign::Left,
                2 => HorizontalAlign::Right,
                _ => {
                    if text_is_rtl || sheet_rtl {
                        HorizontalAlign::Right
                    } else {
                        HorizontalAlign::Left
                    }
                }
            }
        }
    }
}
