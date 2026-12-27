//! Virtualized spreadsheet grid layout engine.
//!
//! Computes only the visible cell range in `O(log K + visible_cells)` time
//! (where `K` is the number of custom-sized/hidden row or column spans),
//! clamps freeze panes to the viewport, indexes merged cells in O(1), supports
//! text overflow into empty neighboring cells, and emits a renderer-agnostic
//! [`DisplayList`] with zero GUI dependencies.

mod long;

pub use long::LongText;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tracing::trace;

use crate::fit::{Room, Shown};
use crate::formula::OldResults;
use crate::model::{
    col_index_to_name, visible_size_px, BorderEdge, BorderLineStyle, CellValue, ChartModel, Color,
    HorizontalAlign, MergedRange, RichTextRun, Sheet, VerticalAlign, Workbook, MAX_CELL_TEXT_CHARS,
    MIN_CELL_SIZE_PX,
};
use crate::rules::{Look, SheetRules};
use crate::text::{is_rtl_text, is_strong_rtl_char, TextMeasurer, TextStyleSpec};

/// Most visible cells one frame lays out across all four freeze-pane quadrants.
///
/// A 4096 x 4096 viewport at 50 % zoom with default row and column sizes shows about
/// 44,000 cells, so ordinary sheets never reach this. A sheet made of minimum-size rows
/// and columns would otherwise put hundreds of thousands of cells into every frame.
pub const MAX_FRAME_CELLS: usize = 80_000;

/// A merged range of at most this many cells is listed cell by cell in a hash map.
const MERGE_DIRECT_MAX_AREA: u64 = 2_048;
/// Most cells the cell-by-cell merge map holds; further ranges go to the tile index.
const MERGE_DIRECT_MAX_CELLS: usize = 250_000;
/// Most merged ranges listed in one tile of the tile index. Ranges of a valid sheet do
/// not overlap, and at most 16 non-overlapping ranges of one size class can touch a
/// tile, so only overlapping (invalid) input reaches this.
pub const MERGE_MAX_PER_TILE: usize = 32;
/// Most size classes (height class x width class) the tile index keeps. A sheet can
/// have more (there are 21 x 15 possible classes); ranges of the classes past this cap
/// go to the row-band list instead (see [`MERGE_MAX_PER_BAND`]).
pub const MERGE_MAX_SIZE_CLASSES: usize = 64;
/// The row-band list files a range under every band of `2^MERGE_BAND_SHIFT` rows it
/// touches.
const MERGE_BAND_SHIFT: u32 = 8;
/// Most ranges one row band of the row-band list holds.
pub const MERGE_MAX_PER_BAND: usize = 64;
/// Most `(band, range)` entries the row-band list holds in total. A range as tall as
/// the sheet takes 4,096 of them.
pub const MERGE_MAX_BAND_ENTRIES: usize = 65_536;
/// Most bands the row-band list visits while it is built, whether or not the visit
/// adds an entry. A band that is already full costs a visit and adds nothing, so
/// without this budget tens of thousands of tall ranges over full bands would each walk
/// thousands of bands for nothing.
pub const MERGE_MAX_BAND_WORK: usize = 2 * MERGE_MAX_BAND_ENTRIES;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

    /// The selected cells. If there are several, merged cells that are partly among them
    /// are there as a whole, as in Excel.
    pub fn area_on(self, sheet: &Sheet) -> MergedRange {
        let (r1, c1, r2, c2) = self.normalized();
        let mut area = MergedRange::clamped(r1, c1, r2, c2);
        if (r1, c1) == (r2, c2) {
            return area;
        }
        let grow = |area: &mut MergedRange, m: &MergedRange| {
            let touches = m.start_row <= area.end_row
                && m.end_row >= area.start_row
                && m.start_col <= area.end_col
                && m.end_col >= area.start_col;
            if touches {
                area.start_row = area.start_row.min(m.start_row);
                area.start_col = area.start_col.min(m.start_col);
                area.end_row = area.end_row.max(m.end_row);
                area.end_col = area.end_col.max(m.end_col);
            }
        };
        // One merged cell can bring in the next. Going both ways follows a chain in
        // either order; the limit is for files made to have endless ones.
        for _ in 0..32 {
            let before = area;
            sheet.merged_cells.iter().for_each(|m| grow(&mut area, m));
            if area == before {
                break;
            }
            let back = sheet.merged_cells.iter().rev();
            back.for_each(|m| grow(&mut area, m));
        }
        area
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
    /// More areas that are selected with it.
    pub more: Vec<SelectionRange>,
    /// Those of them, or of `selection`, that are only the cells they say. The rest of a
    /// merged cell does not come along, because it may be hidden.
    pub exact: HashSet<SelectionRange>,
    pub find_matches: Vec<(u32, u32)>,
    pub current_find_match: Option<(u32, u32)>,
    /// The cells that one formula fills, if the active cell is among them.
    pub filled: Option<MergedRange>,
    /// The cells that were picked for the formula that is being typed.
    pub pointed: Option<MergedRange>,
    /// The cells that the formula names, each with its color.
    pub named: Vec<(MergedRange, Color)>,
    /// A part of a printed page: text that starts on another page goes on here, however
    /// many empty cells it runs over.
    pub on_paper: bool,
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
            more: Vec::new(),
            exact: HashSet::new(),
            find_matches: Vec::new(),
            current_find_match: None,
            filled: None,
            pointed: None,
            named: Vec::new(),
            on_paper: false,
        }
    }
}

impl Viewport {
    /// All selected areas, with the merged cells that are partly in them as a whole.
    fn selected(&self, sheet: &Sheet) -> Vec<MergedRange> {
        let more = self.more.iter().filter(|_| self.selection.is_some());
        let areas = self.selection.iter().chain(more);
        areas.map(|&area| self.cells_of(area, sheet)).collect()
    }

    /// The cells of one selected area.
    pub fn cells_of(&self, area: SelectionRange, sheet: &Sheet) -> MergedRange {
        if self.exact.contains(&area) {
            let (r1, c1, r2, c2) = area.normalized();
            return MergedRange::clamped(r1, c1, r2, c2);
        }
        area.area_on(sheet)
    }
}

/// Around the cells that are picked for a formula. It is seen on white and on dark pages.
const POINTED: Color = Color::rgb(38, 134, 235);

/// A transient override for one chart, indexed in sheet drawing order.
pub enum ChartPreview {
    Picture(usize, [f64; 4]),
    Place(usize, [f64; 4]),
    Content(usize, Box<ChartModel>, Vec<Option<Color>>),
}

/// Renderer-agnostic drawing command emitted by [`GridLayout::build_display_list`].
#[derive(Debug, Clone, PartialEq)]
pub enum DisplayCommand {
    PushClip(Rect),
    PopClip,
    CellFill {
        rect: Rect,
        fill: Arc<crate::model::ImportedFill>,
    },
    FillRect {
        rect: Rect,
        color: Color,
    },
    DrawShape {
        rect: Rect,
        kind: crate::shapes::Kind,
        fill: Option<Color>,
        stroke: Option<Color>,
        width: f32,
        flip: (bool, bool),
        ends: (bool, bool),
    },
    SparkSegment {
        from: (f32, f32),
        to: (f32, f32),
        width: f32,
        color: Color,
    },
    StrokeLine {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: Color,
        style: BorderLineStyle,
        /// The fill that the line is on.
        background: Option<Color>,
    },
    StrokeRect {
        rect: Rect,
        width: f32,
        color: Color,
        dashed: bool,
    },
    /// The bar of a rule. It may get paler from one end to the other.
    DrawBar {
        rect: Rect,
        color: Color,
        border: Option<Color>,
        /// Whether the pale end is on the left, if there is one.
        pale_left: Option<bool>,
        background: Option<Color>,
    },
    /// The corner of a cell whose result may be out of date.
    DrawMark {
        /// The cell.
        rect: Rect,
        /// How long the sides of the corner are.
        size: f32,
        on_right: bool,
        background: Option<Color>,
    },
    /// The icon of a rule.
    DrawIcon {
        rect: Rect,
        icon: crate::rules::Icon,
        background: Option<Color>,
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
        theme_text: bool,
        background: Option<Color>,
        /// Something is behind the text that `background` does not say, such as a gradient
        /// that is not drawn, or a bar.
        other_fill: bool,
        h_align: HorizontalAlign,
        v_align: VerticalAlign,
        wrap: bool,
        effects: crate::model::FontEffects,
        underline: bool,
        strikethrough: bool,
        rotation_deg: i16,
        is_hyperlink: bool,
        /// A rule chose the color of the text or the fill.
        by_rule: bool,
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
    /// A picture in this box, before it is turned.
    DrawPicture {
        rect: Rect,
        picture: crate::picture::Picture,
        /// It is the content of a cell, and the box is that cell.
        in_cell: Option<crate::picture::InCell>,
        name: String,
        description: Option<String>,
    },
    DrawChartPlaceholder {
        rect: Rect,
        chart: ChartModel,
        colors: Vec<Option<Color>>,
        number_format: Option<String>,
        date_1904: bool,
        /// Of the numbers on its axis.
        signs: crate::typing::Signs,
        rtl: bool,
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
///
/// Marked `#[non_exhaustive]`: it is produced by [`GridLayout::build_display_list`] and
/// read by renderers; fields may be added.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DisplayList {
    pub outline: Vec<OutlineMark>,
    pub viewport_width: f32,
    pub viewport_height: f32,
    /// A tile of a printed sheet, including when rasterized for a preview.
    pub on_paper: bool,
    pub zoom: f32,
    pub right_to_left: bool,
    pub header_col_width: f32,
    pub header_row_height: f32,
    pub visible_row_range: (u32, u32),
    pub visible_col_range: (u32, u32),
    /// `true` when the frame hit [`MAX_FRAME_CELLS`] and the remaining visible cells
    /// were left out.
    pub cells_truncated: bool,
    /// Cells that show `####`, because their number does not fit. A merged cell is there
    /// with its first one.
    pub cut_numbers: Vec<(u32, u32)>,
    /// Cells whose result may be out of date, in the same way.
    pub old_cells: Vec<(u32, u32)>,
    pub commands: Vec<DisplayCommand>,
}

/// Remaining per-frame cell allowance shared by the freeze-pane quadrants.
#[derive(Debug, Clone)]
struct FrameBudget {
    plots: std::collections::BTreeMap<(u32, u32), crate::sparkline::Plot>,
    cells_left: usize,
    truncated: bool,
    cut_numbers: Vec<(u32, u32)>,
    old_cells: Vec<(u32, u32)>,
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

/// Spatial index for merged ranges. The cost of a lookup is bounded by constants
/// (see [`MergeIndex::lookup`]), not by the number of ranges, and memory is linear in
/// the number of ranges.
///
/// Small ranges are listed cell by cell. Every other range goes into a tile index:
/// the range is filed under its size class `(i, j)`, the smallest powers of two with
/// `height <= 2^i` and `width <= 2^j`, in each tile of the `2^i x 2^j` grid it touches.
/// Because a range is never larger than a tile of its class it touches at most four
/// tiles, and a cell lies in exactly one tile per class, so a lookup reads one short
/// list per class in use.
///
/// The ranges of a valid sheet do not overlap. Then at most 16 ranges of one class can
/// touch a tile (each covers more than a quarter tile inside the tile grown by half its
/// size on every side), so the per-tile cap [`MERGE_MAX_PER_TILE`] never leaves out a
/// range of a valid sheet; only overlapping ranges can fill a tile past it.
///
/// The number of classes is capped as well ([`MERGE_MAX_SIZE_CLASSES`]), and a valid
/// sheet *can* use more: one whose large ranges come in more than 64 different size
/// classes. Ranges of the classes past the cap are kept in a row-band list: each is
/// filed under every band of 256 rows it touches, and a lookup reads the one band of
/// its row. That list is small on purpose - [`MERGE_MAX_PER_BAND`] ranges per band,
/// [`MERGE_MAX_BAND_ENTRIES`] entries in total and [`MERGE_MAX_BAND_WORK`] band visits
/// to build it - so it is not a guarantee: a sheet that overflows it too loses ranges,
/// valid or not.
///
/// Whatever does not fit anywhere is left out and `truncated` is set, so the loss is
/// reported instead of silent.
#[derive(Debug, Clone, Default)]
struct MergeIndex {
    /// Direct lookup for small merged ranges (area <= [`MERGE_DIRECT_MAX_AREA`]).
    cell_to_merge: HashMap<(u32, u32), MergedRange>,
    /// Size classes in use, in order of first appearance.
    classes: Vec<(u8, u8)>,
    /// `(i, j, row >> i, col >> j)` -> ranges of class `(i, j)` touching that tile.
    tiles: HashMap<(u8, u8, u32, u32), Vec<MergedRange>>,
    /// `row >> MERGE_BAND_SHIFT` -> ranges of classes past the class cap touching that
    /// band of rows.
    bands: HashMap<u32, Vec<MergedRange>>,
    /// Number of `(band, range)` entries in `bands`.
    band_entries: usize,
    /// Bands visited while building `bands` (at most [`MERGE_MAX_BAND_WORK`]).
    band_work: usize,
    /// `true` when at least one range could not be indexed.
    truncated: bool,
}

/// Smallest `k` with `len <= 2^k`.
fn size_class(len: u64) -> u8 {
    if len <= 1 {
        0
    } else {
        (64 - (len - 1).leading_zeros()) as u8
    }
}

impl MergeIndex {
    fn build(merges: &[MergedRange]) -> Self {
        let mut index = Self::default();
        let mut seen: HashSet<MergedRange> = HashSet::new();

        for &m in merges {
            if !seen.insert(m) {
                continue;
            }
            let (r1, r2) = (m.start_row.min(m.end_row), m.start_row.max(m.end_row));
            let (c1, c2) = (m.start_col.min(m.end_col), m.start_col.max(m.end_col));
            let rows = (r2 - r1) as u64 + 1;
            let cols = (c2 - c1) as u64 + 1;
            if rows.saturating_mul(cols) <= MERGE_DIRECT_MAX_AREA
                && index.cell_to_merge.len() < MERGE_DIRECT_MAX_CELLS
            {
                for r in r1..=r2 {
                    for c in c1..=c2 {
                        index.cell_to_merge.entry((r, c)).or_insert(m);
                    }
                }
                continue;
            }
            let class = (size_class(rows), size_class(cols));
            if !index.classes.contains(&class) {
                if index.classes.len() >= MERGE_MAX_SIZE_CLASSES {
                    index.add_to_bands(m, r1, r2);
                    continue;
                }
                index.classes.push(class);
            }
            let (i, j) = class;
            // A range is at most one tile high and one tile wide, so these loops run
            // once or twice each.
            let (tr1, tr2) = ((r1 as u64 >> i) as u32, (r2 as u64 >> i) as u32);
            let (tc1, tc2) = ((c1 as u64 >> j) as u32, (c2 as u64 >> j) as u32);
            for tr in tr1..=tr2 {
                for tc in tc1..=tc2 {
                    let list = index.tiles.entry((i, j, tr, tc)).or_default();
                    if list.len() < MERGE_MAX_PER_TILE {
                        list.push(m);
                    } else {
                        index.truncated = true;
                    }
                }
            }
        }
        if index.truncated {
            tracing::warn!(
                merges = merges.len(),
                "more merged ranges than the merge index holds; some are ignored"
            );
        }
        index
    }

    /// Files `m` (rows `r1..=r2`) in the row-band list, or sets `truncated` when the
    /// list has no room for it.
    fn add_to_bands(&mut self, m: MergedRange, r1: u32, r2: u32) {
        let (b1, b2) = (r1 >> MERGE_BAND_SHIFT, r2 >> MERGE_BAND_SHIFT);
        let needed = (b2 - b1) as usize + 1;
        if self.band_entries.saturating_add(needed) > MERGE_MAX_BAND_ENTRIES
            || self.band_work.saturating_add(needed) > MERGE_MAX_BAND_WORK
        {
            self.truncated = true;
            return;
        }
        // Charged whether or not the bands have room: a full band is still visited.
        self.band_work += needed;
        for band in b1..=b2 {
            let list = self.bands.entry(band).or_default();
            if list.len() < MERGE_MAX_PER_BAND {
                list.push(m);
                self.band_entries += 1;
            } else {
                self.truncated = true;
            }
        }
    }

    fn get(&self, row: u32, col: u32) -> Option<MergedRange> {
        self.lookup(row, col).0
    }

    /// Finds the merged range holding `(row, col)` and reports how many map probes and
    /// range tests the lookup made (at most
    /// `2 + MERGE_MAX_SIZE_CLASSES * (1 + MERGE_MAX_PER_TILE) + MERGE_MAX_PER_BAND`).
    fn lookup(&self, row: u32, col: u32) -> (Option<MergedRange>, usize) {
        let mut cost = 1usize;
        if let Some(&m) = self.cell_to_merge.get(&(row, col)) {
            return (Some(m), cost);
        }
        for &(i, j) in &self.classes {
            cost += 1;
            let key = (i, j, (row as u64 >> i) as u32, (col as u64 >> j) as u32);
            if let Some(list) = self.tiles.get(&key) {
                for &m in list {
                    cost += 1;
                    if m.contains(row, col) {
                        return (Some(m), cost);
                    }
                }
            }
        }
        if !self.bands.is_empty() {
            cost += 1;
            if let Some(list) = self.bands.get(&(row >> MERGE_BAND_SHIFT)) {
                for &m in list {
                    cost += 1;
                    if m.contains(row, col) {
                        return (Some(m), cost);
                    }
                }
            }
        }
        (None, cost)
    }

    /// Number of `(band, range)` entries held by the row-band list.
    fn band_entries(&self) -> usize {
        self.band_entries
    }

    /// Bands visited while the row-band list was built.
    fn band_work(&self) -> usize {
        self.band_work
    }

    /// Number of `(tile, range)` entries held by the tile index.
    fn tile_entries(&self) -> usize {
        self.tiles.values().map(Vec::len).sum()
    }
}

/// How near to the edge of a header the pointer takes hold of it.
const HEADER_EDGE_PX: f64 = 5.0;

/// A place in the headers of the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderHit {
    Column(u32),
    Row(u32),
    /// The far edge of a column, which sets its width. The one after a hidden column
    /// shows the column again.
    ColumnEdge(u32),
    /// The lower edge of a row.
    RowEdge(u32),
    /// Where the headers meet: the whole sheet.
    Corner,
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
    depths: [u8; 2],
    header_col_width: f32,
    header_row_height: f32,
    rules: Option<Arc<SheetRules>>,
    /// The results that may be out of date, and which sheet this is.
    old_results: Option<(usize, OldResults)>,
    /// Force formula display for a temporary layout without editing the sheet.
    pub show_formulas: bool,
}

/// A bar, level selector or fold button, in the same coordinates as the grid.
#[derive(Debug, Clone)]
pub struct OutlineMark {
    pub rect: Rect,
    pub columns: bool,
    pub index: u32,
    pub symbol: String,
}

struct Gutter<'a> {
    sheet: &'a Sheet,
    step: f32,
    width: f32,
    marks: Vec<OutlineMark>,
}
impl Gutter<'_> {
    fn rect(&self, cols: bool, across: f32, along: f32, w: f32, h: f32) -> Rect {
        let mut rect = if cols {
            Rect::new(along, across, h, w)
        } else {
            Rect::new(across, along, w, h)
        };
        if !cols && self.sheet.right_to_left {
            rect.x = self.width - rect.right();
        }
        rect
    }
    fn levels(&mut self, cols: bool, n: u8, span: f32) {
        if n == 0 {
            return;
        }
        for i in 0..=n {
            let pos = if cols && self.sheet.right_to_left {
                self.width - span
            } else {
                span - self.step
            };
            let rect = self.rect(cols, f32::from(i) * self.step, pos, self.step, self.step);
            self.marks.push(OutlineMark {
                rect,
                columns: cols,
                index: u32::from(i) + 1,
                symbol: (i + 1).to_string(),
            });
        }
    }
    fn line(&mut self, cols: bool, index: u32, start: f32, size: f32, clip: f32) {
        let (d, closed) = self.sheet.outline_line(cols, index);
        let end = if cols && self.sheet.right_to_left {
            (start + size).min(clip)
        } else {
            start + size
        };
        let start = if cols && self.sheet.right_to_left {
            start.max(0.)
        } else {
            start.max(clip)
        };
        if end <= start {
            return;
        }
        for level in 0..d.min(7) {
            let rect = self.rect(
                cols,
                (f32::from(level) + 0.5) * self.step - 1.,
                start,
                2.,
                end - start,
            );
            self.marks.push(OutlineMark {
                rect,
                columns: cols,
                index,
                symbol: String::new(),
            });
        }
        let detail = if self.sheet.summary_after(cols) {
            index.checked_sub(1)
        } else {
            index.checked_add(1)
        };
        if detail.is_some_and(|i| self.sheet.outline_line(cols, i).0 > d) {
            let side = self.step.min(end - start);
            let rect = self.rect(
                cols,
                f32::from(d) * self.step,
                start + (end - start - side) / 2.,
                self.step,
                side,
            );
            self.marks.push(OutlineMark {
                rect,
                columns: cols,
                index,
                symbol: if closed { "+" } else { "−" }.into(),
            });
        }
    }
}
fn gutter_size(depth: u8) -> f32 {
    if depth == 0 {
        0.
    } else {
        18. * f32::from(depth + 1)
    }
}

impl GridLayout {
    /// Mark the cells of the sheet with this index whose result may be out of date.
    pub fn set_old_results(&mut self, sheet: usize, old: &OldResults) {
        self.old_results = (!old.is_empty()).then(|| (sheet, old.clone()));
    }

    fn is_old(&self, sheet: &Sheet, row: u32, col: u32) -> bool {
        let Some((index, old)) = &self.old_results else {
            return false;
        };
        let is_old = |row, col| old.contains_key(&(*index, row, col));
        is_old(row, col)
            || (sheet.filled_by(row, col))
                .is_some_and(|area| is_old(area.start_row, area.start_col))
    }

    /// Show what the formatting rules of the sheet make of its cells.
    pub fn set_rules(&mut self, rules: Option<Arc<SheetRules>>) {
        self.rules = rules;
    }

    /// What the rules make of a cell.
    pub fn look(&self, wb: &Workbook, row: u32, col: u32) -> Option<Arc<Look>> {
        self.rules.as_ref()?.look(wb, (row, col))
    }

    /// Builds a virtualized layout index for `sheet` in `O(custom_rows + custom_cols)` time.
    #[tracing::instrument(skip(sheet), fields(custom_rows = sheet.rows.len(), custom_cols = sheet.columns.len()))]
    pub fn for_sheet(sheet: &Sheet) -> Self {
        Self::with_extent(sheet, sheet.extent_rows(), sheet.extent_cols())
    }

    /// An editable sheet also exposes empty cells beyond its used range.
    /// Sparse axes keep the cost independent of these bounds.
    pub fn for_editor(sheet: &Sheet) -> Self {
        Self::with_extent(
            sheet,
            crate::model::MAX_EXCEL_ROWS,
            crate::model::MAX_EXCEL_COLS,
        )
    }

    fn with_extent(sheet: &Sheet, extent_rows: u32, extent_cols: u32) -> Self {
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
        let depths = sheet.outline_depths();
        let header_col_width =
            gutter_size(depths[0]) + (digits as f32 * 8.5 + 16.0).clamp(42.0, 80.0);

        Self {
            rows,
            cols,
            merges: MergeIndex::build(&sheet.merged_cells),
            frozen_rows,
            frozen_cols,
            right_to_left: sheet.right_to_left,
            header_col_width,
            depths,
            header_row_height: 24.0 + gutter_size(depths[1]),
            rules: None,
            old_results: None,
            show_formulas: false,
        }
    }

    /// The merged range that holds `(row, col)`, if any.
    pub fn merged_range_at(&self, row: u32, col: u32) -> Option<MergedRange> {
        self.merges.get(row, col)
    }

    /// `true` when some of the sheet's merged ranges could not be indexed and are
    /// therefore ignored by layout and hit testing. That happens to ranges that overlap
    /// each other far beyond anything a valid file contains ([`MERGE_MAX_PER_TILE`]),
    /// and to a sheet whose large ranges come in more than [`MERGE_MAX_SIZE_CLASSES`]
    /// size classes *and* overflow the row-band list that takes the rest
    /// ([`MERGE_MAX_PER_BAND`], [`MERGE_MAX_BAND_ENTRIES`]).
    pub fn merges_truncated(&self) -> bool {
        self.merges.truncated
    }

    /// Work one merged-range lookup at `(row, col)` takes: map probes plus range tests.
    #[doc(hidden)]
    pub fn merge_lookup_cost(&self, row: u32, col: u32) -> usize {
        self.merges.lookup(row, col).1
    }

    /// Entries held by the merged-range tile index (at most four per range).
    #[doc(hidden)]
    pub fn merge_index_entries(&self) -> usize {
        self.merges.tile_entries()
    }

    /// Entries held by the row-band list for ranges past the size-class cap.
    #[doc(hidden)]
    pub fn merge_band_entries(&self) -> usize {
        self.merges.band_entries()
    }

    /// Bands the row-band list visited while it was built (bounded by
    /// [`MERGE_MAX_BAND_WORK`] whatever the sheet contains).
    #[doc(hidden)]
    pub fn merge_band_visits(&self) -> usize {
        self.merges.band_work()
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

    /// Where a chart or a picture is on the sheet: its start, its top, its width and its
    /// height, at a zoom of 100%. A right-to-left sheet counts from the right.
    pub fn place_of(&self, anchor: &crate::model::DrawingAnchor) -> [f64; 4] {
        let edge = |axis: &SparseAxis, index: u32, offset: f32| {
            let start = axis.offset_of(index);
            // It cannot be further in the cell than the cell is wide.
            let size = axis.offset_of(index.saturating_add(1)) - start;
            start + f64::from(offset).clamp(0., size.max(0.))
        };
        let (dx, dy) = anchor.from_offset;
        let (x, y) = match anchor.is_absolute {
            true => (f64::from(dx), f64::from(dy)),
            false => (
                edge(&self.cols, anchor.from_col, dx),
                edge(&self.rows, anchor.from_row, dy),
            ),
        };
        let right = edge(&self.cols, anchor.to_col, anchor.to_offset.0);
        let bottom = edge(&self.rows, anchor.to_row, anchor.to_offset.1);
        let size = |own: Option<f32>, end: f64, start: f64| {
            own.map_or_else(|| (end - start).max(0.), f64::from)
        };
        [
            x,
            y,
            size(anchor.width_px, right, x),
            size(anchor.height_px, bottom, y),
        ]
    }

    /// Apply the same per-axis frozen offsets and RTL mapping as the cell painter.
    pub fn audit_rect(&self, area: MergedRange, vp: &Viewport) -> Rect {
        let x = self.col_offset(area.start_col);
        let y = self.row_offset(area.start_row);
        let w = self.col_offset(area.end_col + 1) - x;
        let h = self.row_offset(area.end_row + 1) - y;
        let sx = if x < self.frozen_width() {
            0.
        } else {
            vp.scroll_x
        };
        let sy = if y < self.frozen_height() {
            0.
        } else {
            vp.scroll_y
        };
        self.scrolled([x, y, w, h], (sx, sy), vp)
    }

    /// Where a chart or a picture with this place on the sheet is in the view.
    pub fn on_screen(&self, place: [f64; 4], vp: &Viewport) -> Rect {
        self.scrolled(place, (vp.scroll_x.max(0.), vp.scroll_y.max(0.)), vp)
    }

    fn scrolled(&self, [x, y, w, h]: [f64; 4], scroll: (f64, f64), vp: &Viewport) -> Rect {
        let zoom = vp.zoom.clamp(0.25, 4.0);
        let hdr_h = if vp.show_headers {
            self.header_row_height * zoom
        } else {
            0.0
        };
        let y = hdr_h + ((y - scroll.1) as f32) * zoom;
        let (w, h) = ((w as f32) * zoom, (h as f32) * zoom);
        let x = self.map_x(((x - scroll.0) as f32) * zoom, w, vp);
        Rect::new(x, y, w, h)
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

    /// The header at `(px, py)`, or the edge between two headers when it is near.
    pub fn header_at(&self, px: f32, py: f32, vp: &Viewport) -> Option<HeaderHit> {
        if !vp.show_headers || px < 0.0 || py < 0.0 || px >= vp.width || py >= vp.height {
            return None;
        }
        let zoom = f64::from(vp.zoom.clamp(0.25, 4.0));
        let (hdr_w, hdr_h) = (
            self.header_col_width * vp.zoom,
            self.header_row_height * vp.zoom,
        );
        let from_side = if self.right_to_left {
            vp.width - px
        } else {
            px
        };
        let (in_rows, in_cols) = (from_side <= hdr_w, py < hdr_h);
        if in_rows && in_cols {
            return Some(HeaderHit::Corner);
        }
        if !in_rows && !in_cols {
            return None;
        }
        let view = (
            f64::from((vp.width - hdr_w).max(0.0)) / zoom,
            f64::from((vp.height - hdr_h).max(0.0)) / zoom,
        );
        let (_, _, fw, fh) = self.effective_frozen_counts(view.0, view.1);
        let reach = HEADER_EDGE_PX / zoom;
        // The index at a position, and whether its far edge or the one before is near.
        let find = |axis: &SparseAxis, at: f64, frozen: f64, scroll: f64| {
            let scroll = if at < frozen { 0.0 } else { scroll.max(0.0) };
            let index = axis.index_at(at + scroll);
            let (start, end) = (axis.offset_of(index), axis.offset_of(index + 1));
            // A thin row or column can still be picked in its middle.
            let reach = reach.min((end - start) / 3.0);
            if end - (at + scroll) <= reach {
                (index, true)
            } else if index > 0 && at + scroll - start < reach && start - scroll >= frozen - 0.5 {
                (index - 1, true)
            } else {
                (index, false)
            }
        };
        Some(if in_cols {
            let at = f64::from(from_side - hdr_w) / zoom;
            match find(&self.cols, at, fw, vp.scroll_x) {
                (col, true) => HeaderHit::ColumnEdge(col),
                (col, false) => HeaderHit::Column(col),
            }
        } else {
            let at = f64::from(py - hdr_h) / zoom;
            match find(&self.rows, at, fh, vp.scroll_y) {
                (row, true) => HeaderHit::RowEdge(row),
                (row, false) => HeaderHit::Row(row),
            }
        })
    }

    /// Builds the virtualized [`DisplayList`] for only the visible cells in `vp`.
    pub fn build_display_list(
        &self,
        wb: &Workbook,
        sheet: &Sheet,
        vp: &Viewport,
        measurer: &dyn TextMeasurer,
    ) -> DisplayList {
        self.build_display_list_with_preview(wb, sheet, vp, measurer, None)
    }

    /// Render a draft in place of the saved chart, including clipping and RTL placement.
    #[tracing::instrument(skip_all, fields(w = vp.width, h = vp.height, zoom = vp.zoom))]
    pub fn build_display_list_with_preview(
        &self,
        wb: &Workbook,
        sheet: &Sheet,
        vp: &Viewport,
        measurer: &dyn TextMeasurer,
        preview: Option<&ChartPreview>,
    ) -> DisplayList {
        let zoom = vp.zoom.clamp(0.25, 4.0);
        let z = zoom as f64;
        let selected = vp.selected(sheet);
        let selected_row = |r| selected.iter().any(|s| s.contains(r, s.start_col));
        let selected_col = |c| selected.iter().any(|s| s.contains(s.start_row, c));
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

        let mut panes = Vec::new();
        let mut rows = Vec::new();
        let mut cols = Vec::new();
        if self.rules.is_some() {
            if has_scroll_rows && scroll_row_start <= scroll_row_end {
                rows.push(scroll_row_start..=scroll_row_end);
            }
            if has_scroll_cols && scroll_col_start <= scroll_col_end {
                cols.push(scroll_col_start..=scroll_col_end);
            }
            if vis_frozen_rows > 0 {
                rows.push(0..=vis_frozen_rows - 1);
            }
            if vis_frozen_cols > 0 {
                cols.push(0..=vis_frozen_cols - 1);
            }
            for rows in &rows {
                panes.extend(cols.iter().map(|cols| (rows.clone(), cols.clone())));
            }
        }
        let looks = self.looks(wb, sheet, &panes);

        let mut cmds = Vec::with_capacity(512);
        let find_set: HashSet<(u32, u32)> = vp.find_matches.iter().copied().collect();
        let mut budget = FrameBudget {
            plots: crate::sparkline::plots(wb, sheet),
            cells_left: MAX_FRAME_CELLS,
            truncated: false,
            cut_numbers: Vec::new(),
            old_cells: Vec::new(),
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
                &looks,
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
                &looks,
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
                &looks,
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
                &looks,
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
        if !sheet.images.is_empty() || !sheet.charts.is_empty() || !sheet.shapes().is_empty() {
            let full_grid_clip = Rect::new(
                if self.right_to_left { 0.0 } else { hdr_w },
                hdr_h,
                (vp.width - hdr_w).max(0.0),
                (vp.height - hdr_h).max(0.0),
            );
            cmds.push(DisplayCommand::PushClip(full_grid_clip));
            self.emit_drawings(
                wb,
                sheet,
                vp,
                scroll_x,
                scroll_y,
                full_grid_clip,
                &mut cmds,
                preview,
            );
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
            cmds.push(DisplayCommand::DrawFreezeDivider {
                x1,
                y1: y,
                x2,
                y2: y,
            });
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

        let mut gutter = Gutter {
            sheet,
            step: 18. * zoom,
            width: vp.width,
            marks: Vec::new(),
        };
        // 7. Column and row headers (strictly bounded to visible rows/cols).
        if vp.show_headers {
            let [rd, cd] = self.depths;
            let rw = gutter_size(rd) * zoom;
            let ch = gutter_size(cd) * zoom;
            gutter.levels(false, rd, hdr_h);
            gutter.levels(true, cd, hdr_w);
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
                    if cd > 0 {
                        gutter.line(
                            true,
                            c,
                            x,
                            w,
                            if self.right_to_left {
                                body_clip.right()
                            } else {
                                body_clip.x
                            },
                        );
                    }
                    cmds.push(DisplayCommand::DrawHeaderCell {
                        rect: Rect::new(x, ch, w, hdr_h - ch),
                        label: col_index_to_name(c),
                        selected: selected_col(c),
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
                    if cd > 0 {
                        gutter.line(
                            true,
                            c,
                            x,
                            w,
                            if self.right_to_left {
                                vp.width - hdr_w
                            } else {
                                hdr_w
                            },
                        );
                    }
                    cmds.push(DisplayCommand::DrawHeaderCell {
                        rect: Rect::new(x, ch, w, hdr_h - ch),
                        label: col_index_to_name(c),
                        selected: selected_col(c),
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
                    if rd > 0 {
                        gutter.line(false, r, y, h, hdr_h + (fh as f32) * zoom);
                    }
                    cmds.push(DisplayCommand::DrawHeaderCell {
                        rect: Rect::new(
                            row_hdr_x + if self.right_to_left { 0. } else { rw },
                            y,
                            hdr_w - rw,
                            h,
                        ),
                        label: r.saturating_add(1).to_string(),
                        selected: selected_row(r),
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
                    if rd > 0 {
                        gutter.line(false, r, y, h, hdr_h);
                    }
                    cmds.push(DisplayCommand::DrawHeaderCell {
                        rect: Rect::new(
                            row_hdr_x + if self.right_to_left { 0. } else { rw },
                            y,
                            hdr_w - rw,
                            h,
                        ),
                        label: r.saturating_add(1).to_string(),
                        selected: selected_row(r),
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
            outline: gutter.marks,
            viewport_width: vp.width,
            viewport_height: vp.height,
            on_paper: vp.on_paper,
            zoom,
            right_to_left: self.right_to_left,
            header_col_width: hdr_w,
            header_row_height: hdr_h,
            visible_row_range: (scroll_row_start, scroll_row_end),
            visible_col_range: (scroll_col_start, scroll_col_end),
            cells_truncated: budget.truncated,
            cut_numbers: budget.cut_numbers,
            old_cells: budget.old_cells,
            commands: cmds,
        }
    }

    /// What the formatting rules make of the visible cells.
    fn looks(
        &self,
        wb: &Workbook,
        sheet: &Sheet,
        panes: &[(std::ops::RangeInclusive<u32>, std::ops::RangeInclusive<u32>)],
    ) -> HashMap<(u32, u32), Arc<Look>> {
        let Some(rules) = &self.rules else {
            return HashMap::new();
        };
        let mut cells = Vec::new();
        for (rows, cols) in panes {
            let cols: Vec<u32> = cols
                .clone()
                .filter(|&c| sheet.col_width_px(c) > 0.0)
                .collect();
            for row in rows.clone().filter(|&r| sheet.row_height_px(r) > 0.0) {
                if cells.len() >= MAX_FRAME_CELLS {
                    break;
                }
                cells.extend(cols.iter().map(|&col| match self.merges.get(row, col) {
                    Some(merge) => (merge.start_row, merge.start_col),
                    None => (row, col),
                }));
            }
        }
        rules.looks(wb, &cells)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_quadrant(
        &self,
        looks: &HashMap<(u32, u32), Arc<Look>>,
        wb: &Workbook,
        sheet: &Sheet,
        vp: &Viewport,
        row_range: std::ops::RangeInclusive<u32>,
        col_range: std::ops::RangeInclusive<u32>,
        pane_col_min: u32,
        scroll_x: f64,
        scroll_y: f64,
        find_set: &HashSet<(u32, u32)>,
        measurer: &dyn TextMeasurer,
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
        // There can be thousands of areas. A single cell can be a merged one that begins
        // before this part of the sheet.
        let mut selected = vp.selected(sheet);
        selected.retain(|s| {
            let is_near = s.start_row <= r_end
                && s.end_row >= r_start
                && s.start_col <= c_end
                && s.end_col >= c_start;
            is_near || (s.start_row, s.start_col) == (s.end_row, s.end_col)
        });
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
        // Resolve each unique table style_id once per frame and borrow `&TableStyleDef`
        // without cloning across tables sharing a style.
        let mut style_defs: Vec<(&str, Option<crate::table::TableStyleDef>)> = Vec::new();
        let visible_table_refs: Vec<(&crate::table::Table, Option<usize>)> =
            if sheet.tables.is_empty() {
                Vec::new()
            } else {
                sheet
                    .tables
                    .iter()
                    .filter(|t| {
                        let is_beside = t.range.start_col > c_end || t.range.end_col < c_start;
                        t.range.start_row <= r_end
                            && t.range.end_row >= r_start
                            && (vp.on_paper || !is_beside)
                    })
                    .map(|t| {
                        let def_idx = t.style_id.as_deref().map(|id| {
                            if let Some(pos) = style_defs.iter().position(|(k, _)| *k == id) {
                                pos
                            } else {
                                let resolved = wb.resolve_table_style(id);
                                let pos = style_defs.len();
                                style_defs.push((id, resolved));
                                pos
                            }
                        });
                        (t, def_idx)
                    })
                    .collect()
            };
        let visible_tables: Vec<crate::table::TableStyleCache<'_>> = visible_table_refs
            .into_iter()
            .map(|(t, def_idx)| {
                let def = def_idx.and_then(|i| style_defs[i].1.as_ref());
                crate::table::TableStyleCache::with_style_def(wb, t, def, Some((r_start, r_end)))
            })
            .collect();
        let vis_cols = c_end.saturating_sub(c_start).saturating_add(1) as usize;
        // A dense table needs space for fills, borders and text. Bound the estimate
        // for extreme zoom levels and reuse one row of cell references per pane.
        let mut row_cells = Vec::new();
        // The lines of all cells come after all fills: a fill must not cover half of the
        // line that its neighbour has on the shared edge.
        let mut border_cmds = Vec::new();
        let mut text_cmds = Vec::new();
        if !visible_tables.is_empty() {
            let vis_rows = (r_end.saturating_sub(r_start).saturating_add(1) as usize).min(128);
            let estimate = vis_rows * vis_cols.min(32);
            cmds.reserve(estimate * 4);
            text_cmds.reserve(estimate);
            if vis_cols <= 256 && c_start <= c_end {
                row_cells.resize(vis_cols, None);
            }
        }
        let mut emitted_merges: HashSet<(u32, u32)> = HashSet::new();
        let mut overlay_cmds: Vec<DisplayCommand> = Vec::new();
        // Per-column O(1) lookup table for the active row's overlapping tables, rebuilt
        // only when the active table set changes between rows.
        let mut row_tables: Vec<usize> = Vec::with_capacity(visible_tables.len());
        // Sweep table starts in row order. Hidden rows may skip multiple events.
        let mut starts: Vec<usize> = (0..visible_tables.len()).collect();
        starts.sort_unstable_by_key(|&i| (visible_tables[i].table.range.start_row, i));
        let mut starts = starts.into_iter().peekable();
        let mut col_table_map: Vec<Option<usize>> = if visible_tables.is_empty() {
            Vec::new()
        } else {
            vec![None; vis_cols]
        };
        let mut next_end = u32::MAX;

        let long = (vp.on_paper).then(|| LongText::new(self, wb, sheet));
        'rows: for r in r_start..=r_end {
            let row_h = sheet.row_height_px(r) * zoom;
            if row_h <= 0.0 {
                continue;
            }
            let cell_y = hdr_h + ((self.rows.offset_of(r) - scroll_y) as f32) * zoom;
            if r > next_end
                || starts
                    .peek()
                    .is_some_and(|&i| visible_tables[i].table.range.start_row <= r)
            {
                row_tables.retain(|&i| visible_tables[i].table.range.end_row >= r);
                while let Some(i) =
                    starts.next_if(|&i| visible_tables[i].table.range.start_row <= r)
                {
                    if visible_tables[i].table.range.end_row >= r {
                        row_tables.push(i);
                    }
                }
                next_end = row_tables
                    .iter()
                    .map(|&i| visible_tables[i].table.range.end_row)
                    .min()
                    .unwrap_or(u32::MAX);
                col_table_map.fill(None);
                for &idx in &row_tables {
                    let rng = visible_tables[idx].table.range;
                    let lo = rng.start_col.max(c_start);
                    let hi = rng.end_col.min(c_end);
                    for col_i in lo..=hi {
                        let slot = &mut col_table_map[(col_i - c_start) as usize];
                        if slot.is_none() {
                            *slot = Some(idx);
                        }
                    }
                }
            }

            // Walk the ordered cells once for this row. Text overflow also probes
            // neighbors, including cells outside the pane, so keep a sparse fallback.
            if !row_cells.is_empty() {
                row_cells.fill(None);
                for (&(_, col), cell) in sheet.cells.range((r, c_start)..=(r, c_end)) {
                    row_cells[(col - c_start) as usize] = Some(cell);
                }
            }
            let cell_at = |col: u32| {
                row_cells
                    .get(col.wrapping_sub(c_start) as usize)
                    .copied()
                    .unwrap_or_else(|| sheet.get_cell(r, col))
            };

            let (before, after) = match &long {
                Some(long) => self.reaching(long, wb, sheet, r, c_start..=c_end, measurer),
                None => (None, None),
            };
            for c in before.into_iter().chain(c_start..=c_end).chain(after) {
                // Only the text of such a cell gets here.
                let is_outside = c < c_start || c > c_end;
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
                    let y0 = hdr_h + ((self.rows.offset_of(m.start_row) - scroll_y) as f32) * zoom;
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

                let cell_opt = if anchor_r == r {
                    cell_at(anchor_c)
                } else {
                    sheet.get_cell(anchor_r, anchor_c)
                };
                let control = sheet.control(wb, anchor_r, anchor_c, false);
                let shown_control = control.map(|state| crate::model::Cell {
                    value: CellValue::text(state.display),
                    style_id: cell_opt.map_or(0, |cell| cell.style_id),
                    ..Default::default()
                });
                let formula_text = cell_opt
                    .filter(|cell| {
                        (self.show_formulas || (!vp.on_paper && sheet.show_formulas()))
                            && cell.formula.is_some()
                            && !sheet.hides_formula(wb, cell)
                    })
                    .map(|cell| crate::model::Cell {
                        value: CellValue::text(wb.input_text(cell)),
                        style_id: cell.style_id,
                        ..Default::default()
                    });
                let cell_opt = formula_text
                    .as_ref()
                    .or(shown_control.as_ref())
                    .or(cell_opt);
                let table_hit = if row_tables.is_empty() {
                    None
                } else if anchor_r == r && anchor_c == c && !is_outside {
                    col_table_map[(c - c_start) as usize].map(|idx| &visible_tables[idx])
                } else {
                    visible_tables
                        .iter()
                        .find(|tc| tc.table.range.contains(anchor_r, anchor_c))
                };

                // An empty cell looks like its row or column.
                let empty_style = if cell_opt.is_none() {
                    sheet.empty_style(anchor_r, anchor_c)
                } else {
                    None
                };
                let own_look = if is_outside {
                    self.look(wb, r, c)
                } else {
                    None
                };
                let look = looks.get(&(anchor_r, anchor_c)).or(own_look.as_ref());
                let look = look.map(|look| &**look);
                let spark = budget
                    .plots
                    .get(&(anchor_r, anchor_c))
                    .filter(|_| !is_outside);
                if spark.is_some()
                    || cell_opt.is_some()
                    || table_hit.is_some()
                    || empty_style.is_some()
                    || look.is_some()
                {
                    let mut style_cow: std::borrow::Cow<'_, crate::model::CellStyle> =
                        if let Some(tc) = table_hit {
                            let sid =
                                cell_opt.map_or(empty_style.unwrap_or(0), |cell| cell.style_id);
                            tc.resolve_cell(wb, sheet, anchor_r, anchor_c, sid)
                        } else {
                            std::borrow::Cow::Borrowed(wb.style(
                                cell_opt.map_or(empty_style.unwrap_or(0), |cell| cell.style_id),
                            ))
                        };
                    if let Some(look) = look {
                        look.apply(style_cow.to_mut());
                    }
                    if shown_control.is_some() {
                        let alignment = &mut style_cow.to_mut().alignment;
                        alignment.horizontal = if self.right_to_left {
                            HorizontalAlign::Right
                        } else {
                            HorizontalAlign::Left
                        };
                        alignment.reading_order = if self.right_to_left { 2 } else { 1 };
                    }
                    let style: &crate::model::CellStyle = style_cow.as_ref();

                    if let Some(fill) = style.fill.imported.as_ref().filter(|f| {
                        !is_outside
                            && style.fill.has_other_fill
                            && style.fill.background == f.background
                    }) {
                        cmds.push(DisplayCommand::CellFill {
                            rect,
                            fill: fill.clone(),
                        });
                    } else if let Some(bg) = style.fill.background.filter(|_| !is_outside) {
                        cmds.push(DisplayCommand::FillRect { rect, color: bg });
                    }
                    if let Some(bar) = look.and_then(|look| look.bar).filter(|_| !is_outside) {
                        self.emit_bar(cmds, bar, rect, zoom, style.fill.background);
                    }

                    if let Some(plot) = spark {
                        plot.draw(rect, zoom, cmds);
                    }
                    // Every cell of a merged one keeps its own lines. Those on the far
                    // sides belong to the last row and column.
                    let mut borders = style.borders;
                    if is_outside {
                        borders = Default::default();
                    }
                    if let Some(m) = merge {
                        let far = |r: u32, c: u32| {
                            let cell = sheet.get_cell(r, c);
                            cell.map_or_else(Default::default, |cell| {
                                wb.style(cell.style_id).borders
                            })
                        };
                        let (right, bottom) = (
                            far(m.start_row, m.end_col).right,
                            far(m.end_row, m.start_col).bottom,
                        );
                        if right.style != BorderLineStyle::None {
                            borders.right = right;
                        }
                        if bottom.style != BorderLineStyle::None {
                            borders.bottom = bottom;
                        }
                    }
                    let (left_edge, right_edge) = if self.right_to_left {
                        (borders.right, borders.left)
                    } else {
                        (borders.left, borders.right)
                    };
                    let fill = style.fill.background;
                    let cmds = &mut border_cmds;
                    if borders.diagonal_up {
                        emit_border_edge(
                            cmds,
                            borders.diagonal,
                            fill,
                            rect.x,
                            rect.bottom(),
                            rect.right(),
                            rect.y,
                        );
                    }
                    if borders.diagonal_down {
                        emit_border_edge(
                            cmds,
                            borders.diagonal,
                            fill,
                            rect.x,
                            rect.y,
                            rect.right(),
                            rect.bottom(),
                        );
                    }
                    emit_border_edge(cmds, left_edge, fill, rect.x, rect.y, rect.x, rect.bottom());
                    emit_border_edge(
                        cmds,
                        right_edge,
                        fill,
                        rect.right(),
                        rect.y,
                        rect.right(),
                        rect.bottom(),
                    );
                    emit_border_edge(
                        cmds,
                        borders.top,
                        fill,
                        rect.x,
                        rect.y,
                        rect.right(),
                        rect.y,
                    );
                    emit_border_edge(
                        cmds,
                        borders.bottom,
                        fill,
                        rect.x,
                        rect.bottom(),
                        rect.right(),
                        rect.bottom(),
                    );

                    if let Some(cell) = cell_opt {
                        let code = look.and_then(|look| look.number_format(wb));
                        let mut formatted = match code {
                            Some(code) => wb.format_with_code(&cell.value, code),
                            None => wb.format_cell_styled(&cell.value, cell.style_id),
                        };
                        if matches!(cell.value, CellValue::Number(0.)) && !sheet.show_zeros() {
                            formatted.text.clear();
                        }
                        if !is_outside && self.is_old(sheet, r, c) {
                            budget.old_cells.push((anchor_r, anchor_c));
                            text_cmds.push(DisplayCommand::DrawMark {
                                rect,
                                size: (7.0 * zoom).min(rect.w / 2.0).min(rect.h / 2.0),
                                on_right: self.right_to_left,
                                background: style.fill.background,
                            });
                        }
                        let mut rect = rect;
                        if let Some(icon) = look.and_then(|look| look.icon) {
                            let alone = look.is_some_and(|look| look.hides_value);
                            let place = self.icon_rect(&cell.value, style, rect, zoom, alone);
                            if !self.right_to_left {
                                rect.x = place.right();
                            }
                            rect.w = (rect.w - place.w - ICON_GAP_PX * zoom).max(0.0);
                            text_cmds.push(DisplayCommand::DrawIcon {
                                rect: place,
                                icon,
                                background: style.fill.background,
                            });
                        }
                        if look.is_some_and(|look| look.hides_value) {
                            formatted.text.clear();
                        }
                        if let Some(own) = cell.picture() {
                            formatted.text.clear();
                            let gap = zoom.min(rect.w / 2.0).min(rect.h / 2.0);
                            if !is_outside && rect.w > 0.0 && rect.h > 0.0 {
                                text_cmds.push(DisplayCommand::DrawPicture {
                                    rect: Rect::new(
                                        rect.x + gap,
                                        rect.y + gap,
                                        rect.w - 2.0 * gap,
                                        rect.h - 2.0 * gap,
                                    ),
                                    picture: own.picture.clone(),
                                    in_cell: Some(crate::picture::InCell {
                                        across: style.alignment.horizontal,
                                        down: style.alignment.vertical,
                                    }),
                                    name: crate::model::format_cell_ref(anchor_r, anchor_c),
                                    description: own.description.clone(),
                                });
                            }
                        }
                        if let Some(formula) = &formula_text {
                            formatted.text = formula.value.to_plain_string();
                        }
                        if !formatted.text.is_empty() {
                            // Cap text length to Excel's 32,767 char limit before display list emission.
                            let mut text = truncate_chars(formatted.text, MAX_CELL_TEXT_CHARS);
                            let text_is_rtl =
                                resolve_base_rtl(&cell.value, &text, style.alignment.reading_order);
                            let h_align = resolve_h_align(
                                style.alignment.horizontal,
                                &cell.value,
                                self.right_to_left,
                                style.alignment.reading_order,
                                text_is_rtl,
                            );
                            let is_colored =
                                look.is_some_and(|look| look.format.text_color.is_some());
                            // An error is red unless the file says something else.
                            let is_own = matches!(cell.value, CellValue::Error(_))
                                && style.font.color.is_some()
                                && (is_colored || !style.font.theme_text);
                            let number_color = formatted.color.filter(|_| !is_own);
                            let runs = match &cell.value {
                                CellValue::RichText(runs) => Some(match is_colored {
                                    true => runs.iter().map(without_color).collect(),
                                    false => runs.clone(),
                                }),
                                _ => None,
                            };

                            // Compute overflow clip rect into empty neighboring cells when
                            // unwrapped, unrotated, and non-merged. A number stays in its cell.
                            let number = match cell.value {
                                CellValue::Number(number) => Some(number),
                                _ => None,
                            };
                            if h_align == HorizontalAlign::CenterContinuous && merge.is_none() {
                                for next in anchor_c + 1..=pane_col_max {
                                    if self.merges.get(anchor_r, next).is_some()
                                        || !cell_at(next).is_some_and(|c| {
                                            c.value.is_empty()
                                                && wb.style(c.style_id).alignment.horizontal
                                                    == HorizontalAlign::CenterContinuous
                                        })
                                    {
                                        break;
                                    }
                                    let w = sheet.col_width_px(next) * zoom;
                                    rect.w += w;
                                    if self.right_to_left {
                                        rect.x -= w;
                                    }
                                }
                            }
                            let clip_rect = if shown_control.is_none()
                                && number.is_none()
                                && !style.alignment.shrink_to_fit
                                && h_align != HorizontalAlign::CenterContinuous
                                && !style.alignment.wrap_text
                                && style.alignment.text_rotation == 0
                                && merge.is_none()
                            {
                                self.compute_overflow_clip_rect(
                                    sheet,
                                    cell_at,
                                    anchor_r,
                                    anchor_c,
                                    rect,
                                    h_align,
                                    pane_col_min,
                                    pane_col_max,
                                    zoom,
                                    vp.on_paper.then_some(vp.width),
                                )
                            } else {
                                rect
                            };

                            // Room between the text and the side it is aligned to.
                            let indent = f32::from(style.alignment.indent) * INDENT_PX * zoom;
                            let indent = indent.min((rect.w - 12.0 * zoom).max(0.0));
                            match h_align {
                                HorizontalAlign::Left => {
                                    rect.x += indent;
                                    rect.w -= indent;
                                }
                                HorizontalAlign::Right => rect.w -= indent,
                                _ => {}
                            }

                            let mut font = TextStyleSpec {
                                font_family: style.font.family.to_string(),
                                font_size_pt: style.font.size_pt,
                                bold: style.font.bold,
                                italic: style.font.italic,
                                rtl: text_is_rtl,
                            };
                            let mut wrap = style.alignment.wrap_text;
                            if style.alignment.text_rotation == 255 {
                                wrap = true;
                                let mut stacked = String::with_capacity(text.len());
                                for c in text.chars() {
                                    if !stacked.is_empty() {
                                        stacked.push('\n');
                                    }
                                    stacked.push(c);
                                }
                                text = stacked;
                            }
                            if style.alignment.shrink_to_fit && !wrap {
                                let width = measurer.measure(&text, &font, None).width;
                                if width > 0. {
                                    font.font_size_pt *= ((rect.w - TEXT_PADDING_PX)
                                        / (width * zoom))
                                        .clamp(0.01, 1.);
                                }
                            } else if let Some(number) = number {
                                wrap &= text.contains('\n');
                                let room = Room {
                                    measurer,
                                    style: font.clone(),
                                    width: rect.w / zoom,
                                    height: rect.h / zoom,
                                    degrees: style.alignment.text_rotation,
                                    signs: wb.region.signs(),
                                };
                                if !room.is_ample(&text, TEXT_PADDING_PX / zoom) {
                                    let mut share = 1.0;
                                    let in_force =
                                        code.or_else(|| wb.format_code_for(cell.style_id));
                                    let is_general = crate::numfmt::is_general(in_force);
                                    match room.show(number, &text, is_general) {
                                        Shown::Whole(part) => share = part,
                                        Shown::Rounded(shorter) => text = shorter,
                                        Shown::Cut(hashes) => {
                                            text = hashes;
                                            budget.cut_numbers.push((anchor_r, anchor_c));
                                        }
                                    }
                                    font.font_size_pt *= share;
                                    // Text keeps away from the edges of its cell. If a number
                                    // only fits without that, it is in the middle.
                                    let length = room.measure(&text) * share * zoom;
                                    let needed = length + TEXT_PADDING_PX;
                                    let more = needed - rect.w;
                                    if room.is_level() && more > 0.0 {
                                        rect.x -= more / 2.0;
                                        rect.w += more;
                                    }
                                }
                            }
                            font.font_size_pt *= zoom;

                            text_cmds.push(DisplayCommand::DrawText {
                                rect,
                                clip_rect,
                                text,
                                runs,
                                style: font,
                                color: number_color.or(style.font.color),
                                theme_text: number_color.is_none() && style.font.theme_text,
                                background: style.fill.background,
                                other_fill: style.fill.has_other_fill
                                    || look.is_some_and(|look| look.bar.is_some()),
                                h_align,
                                v_align: style.alignment.vertical,
                                wrap,
                                effects: style.font.effects.clone(),
                                underline: style.font.underline || cell.hyperlink.is_some(),
                                strikethrough: style.font.strikethrough,
                                rotation_deg: style.alignment.text_rotation,
                                is_hyperlink: cell.hyperlink.is_some(),
                                by_rule: look.is_some_and(|look| {
                                    look.format.text_color.is_some()
                                        || look.format.fill_color.is_some()
                                }),
                            });
                        }
                    }
                }

                if sheet.has_comments && wb.has_cell_comment(sheet, anchor_r, anchor_c) {
                    let size = (7.0 * zoom).min(rect.w).min(rect.h);
                    let x = if sheet.right_to_left {
                        rect.x
                    } else {
                        rect.x + rect.w - size
                    };
                    overlay_cmds.push(DisplayCommand::FillRect {
                        rect: Rect::new(x, rect.y, size, size),
                        color: Color::rgb(204, 46, 66),
                    });
                }
                if find_set.contains(&(anchor_r, anchor_c)) {
                    let is_current = vp.current_find_match == Some((anchor_r, anchor_c));
                    overlay_cmds.push(DisplayCommand::DrawFindHighlight { rect, is_current });
                }

                if let Some(sel) = vp.selection {
                    if selected.iter().any(|s| s.contains(anchor_r, anchor_c)) {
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

        // The cells that are being picked have a frame of their own.
        let named = (vp.named.iter())
            .filter(|(area, _)| Some(*area) != vp.pointed)
            .map(|&(area, color)| (area, Some((color, false))));
        let marked = (vp.filled.map(|area| (area, None)).into_iter())
            .chain(named)
            .chain(vp.pointed.map(|area| (area, Some((POINTED, true)))));
        for (area, frame) in marked.filter(|(area, _)| {
            area.start_row <= r_end
                && area.end_row >= r_start
                && area.start_col <= c_end
                && area.end_col >= c_start
        }) {
            // A side that is not in this pane is drawn beyond its edge.
            let beyond = |inside: bool| if inside { 0.0 } else { 8.0 };
            let y = |row: u32| hdr_h + ((self.rows.offset_of(row) - scroll_y) as f32) * zoom;
            let x = |col: u32| ((self.cols.offset_of(col) - scroll_x) as f32) * zoom;
            let top = y(area.start_row.max(r_start)) - beyond(area.start_row >= r_start);
            let bottom =
                y(area.end_row.min(r_end).saturating_add(1)) + beyond(area.end_row <= r_end);
            let start = x(area.start_col.max(c_start)) - beyond(area.start_col >= c_start);
            let end = x(area.end_col.min(c_end).saturating_add(1)) + beyond(area.end_col <= c_end);
            let (a, b) = (self.map_x(start, 0.0, vp), self.map_x(end, 0.0, vp));
            let rect = Rect::new(a.min(b), top, (a - b).abs(), bottom - top);
            let Some((color, dashed)) = frame else {
                overlay_cmds.push(DisplayCommand::DrawSelectionBorder {
                    rect,
                    is_active: false,
                });
                continue;
            };
            overlay_cmds.push(DisplayCommand::FillRect {
                rect,
                color: Color::rgba(color.r, color.g, color.b, 40),
            });
            // Within its cells, so that the sides at the edge of the grid are seen.
            overlay_cmds.push(DisplayCommand::StrokeRect {
                rect: Rect::new(rect.x + 1., rect.y + 1., rect.w - 2., rect.h - 2.),
                width: 2.,
                color,
                dashed,
            });
        }

        cmds.extend(border_cmds);
        cmds.extend(text_cmds);
        cmds.extend(overlay_cmds);
    }

    /// Where the text of a cell ends on the sheet when it is this wide, if it goes on over
    /// empty cells towards the last column. It does so exactly as it is drawn. The cells
    /// after it can still stop it.
    pub fn text_end(
        &self,
        col: u32,
        cell: &crate::model::Cell,
        style: &crate::model::CellStyle,
        text: &str,
        width: f64,
    ) -> Option<f64> {
        let (_, end) = self.text_span(col, cell, style, text, width)?;
        (end > self.col_offset(col + 1)).then_some(end)
    }

    /// Horizontal reach in logical sheet coordinates, before clipping at other cells.
    /// Column numbers increase from the right on RTL sheets.
    fn text_span(
        &self,
        col: u32,
        cell: &crate::model::Cell,
        style: &crate::model::CellStyle,
        text: &str,
        width: f64,
    ) -> Option<(f64, f64)> {
        let alignment = &style.alignment;
        let is_number = matches!(cell.value, CellValue::Number(_));
        if is_number
            || alignment.wrap_text
            || alignment.shrink_to_fit
            || alignment.text_rotation != 0
        {
            return None;
        }
        let order = alignment.reading_order;
        let h_align = resolve_h_align(
            alignment.horizontal,
            &cell.value,
            self.right_to_left,
            order,
            resolve_base_rtl(&cell.value, text, order),
        );
        let (left, right) = goes_on(h_align);
        let (back, forward) = if self.right_to_left {
            (right, left)
        } else {
            (left, right)
        };
        let (from, to) = (self.col_offset(col), self.col_offset(col + 1));
        let indent =
            f64::from(f32::from(alignment.indent) * INDENT_PX).min((to - from - 12.).max(0.));
        // Allow for cell padding and glyph overhang on the open sides.
        Some(match (back, forward) {
            (true, true) => {
                let center = (from + to) / 2.;
                (center - width / 2. - 8., center + width / 2. + 8.)
            }
            (false, true) => (from, from + indent + width + 8.),
            (true, false) => (to - indent - width - 8., to),
            (false, false) => return None,
        })
    }

    /// Each nonempty cell stops the previous text. Thus only the nearest one
    /// on each side can cross into a page, however many overflow in this row.
    /// Use the sparse row index, then intersect their spans with the page.
    fn reaching(
        &self,
        long: &LongText,
        wb: &Workbook,
        sheet: &Sheet,
        row: u32,
        columns: std::ops::RangeInclusive<u32>,
        measurer: &dyn TextMeasurer,
    ) -> (Option<u32>, Option<u32>) {
        let (first, last) = columns.into_inner();
        let shows = |cell: &&crate::model::Cell| !cell.value.is_empty();
        let before = sheet.cells.range((row, 0)..(row, first)).rev();
        let before = before.map(|(at, cell)| (at.1, cell)).find(|c| shows(&c.1));
        let after = (row, last.saturating_add(1))..=(row, u32::MAX);
        let after = sheet.cells.range(after);
        let after = after.map(|(at, cell)| (at.1, cell)).find(|c| shows(&c.1));
        let page = (
            self.col_offset(first),
            self.col_offset(last.saturating_add(1)),
        );
        let reaches = |col: u32, cell: &crate::model::Cell| {
            if self.merges.get(row, col).is_some() || sheet.is_col_hidden(col) {
                return false;
            }
            let Some(longest) = long.most(wb, cell) else {
                return false;
            };
            let gap = (page.0 - self.col_offset(col + 1)).max(self.col_offset(col) - page.1);
            if longest < gap {
                return false;
            }
            let Some((style, text)) = self.drawn(wb, sheet, row, col) else {
                return false;
            };
            // Mixed fonts are shaped run by run by the renderer. Keep their
            // conservative bound here so a wider run never loses its tail.
            let width = match cell.value {
                CellValue::RichText(_) => longest,
                _ => {
                    let font = TextStyleSpec {
                        font_family: style.font.family.to_string(),
                        font_size_pt: style.font.size_pt,
                        bold: style.font.bold,
                        italic: style.font.italic,
                        rtl: resolve_base_rtl(&cell.value, &text, style.alignment.reading_order),
                    };
                    f64::from(measurer.measure(&text, &font, None).width)
                }
            };
            self.text_span(col, cell, &style, &text, width)
                .is_some_and(|(start, end)| start < page.1 && end > page.0)
        };
        let before = before.filter(|&(col, cell)| reaches(col, cell));
        let after = after.filter(|&(col, cell)| reaches(col, cell));
        (before.map(|c| c.0), after.map(|c| c.0))
    }

    /// Expands a cell's horizontal text clip rect into adjacent empty, unmerged
    /// cells (up to 16 columns, or on `paper` of this width to its edges) within the
    /// same freeze-pane strip.
    #[allow(clippy::too_many_arguments)]
    fn compute_overflow_clip_rect<'a>(
        &self,
        sheet: &Sheet,
        cell_at: impl Fn(u32) -> Option<&'a crate::model::Cell>,
        row: u32,
        col: u32,
        cell_rect: Rect,
        h_align: HorizontalAlign,
        pane_col_min: u32,
        pane_col_max: u32,
        zoom: f32,
        paper: Option<f32>,
    ) -> Rect {
        let most = paper.map_or(16, |_| crate::model::MAX_EXCEL_COLS);
        let edge = paper.unwrap_or(f32::MAX);
        let is_empty_neighbor = |c: u32| -> bool {
            if self.merges.get(row, c).is_some() {
                return false;
            }
            cell_at(c).map(|cell| cell.value.is_empty()).unwrap_or(true)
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

        let (expand_left, expand_right) = goes_on(h_align);

        if expand_right {
            let mut cur = col;
            for _ in 0..most {
                if x1 >= edge {
                    break;
                }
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
            for _ in 0..most {
                if paper.is_some() && x0 <= 0.0 {
                    break;
                }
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

    #[allow(clippy::too_many_arguments)]
    fn emit_drawings(
        &self,
        wb: &Workbook,
        sheet: &Sheet,
        vp: &Viewport,
        scroll_x: f64,
        scroll_y: f64,
        clip: Rect,
        cmds: &mut Vec<DisplayCommand>,
        preview: Option<&ChartPreview>,
    ) {
        let anchor_to_rect = |a: &crate::model::DrawingAnchor| -> Rect {
            self.scrolled(self.place_of(a), (scroll_x, scroll_y), vp)
        };

        for (ordinal, img) in sheet
            .images
            .iter()
            .enumerate()
            .filter(|(_, img)| !img.is_hidden)
        {
            let rect = match preview {
                Some(ChartPreview::Picture(at, place)) if *at == ordinal => {
                    self.scrolled(*place, (scroll_x, scroll_y), vp)
                }
                _ => anchor_to_rect(&img.anchor),
            };
            // Its rows or columns are hidden.
            if rect.w < 0.1 || rect.h < 0.1 {
                continue;
            }
            if let Some(picture) = &img.picture {
                let (x, y) = (rect.x + rect.w / 2., rect.y + rect.h / 2.);
                let half = rect.w.hypot(rect.h) / 2.;
                let around = match picture.turn == 0. {
                    true => rect,
                    false => Rect::new(x - half, y - half, half * 2., half * 2.),
                };
                let rect = match picture.is_on_its_side() {
                    true => Rect::new(x - rect.h / 2., y - rect.w / 2., rect.h, rect.w),
                    false => rect,
                };
                if around.intersects(clip) {
                    cmds.push(DisplayCommand::DrawPicture {
                        rect,
                        picture: picture.clone(),
                        in_cell: None,
                        name: img.name.clone(),
                        description: img.description.clone(),
                    });
                }
            } else if rect.intersects(clip) {
                cmds.push(DisplayCommand::DrawImagePlaceholder {
                    rect,
                    name: img.name.clone(),
                    description: img.description.clone(),
                });
            }
        }
        for (ordinal, ch) in sheet.charts.iter().enumerate() {
            let rect = match preview {
                Some(ChartPreview::Place(at, place)) if *at == ordinal => {
                    self.scrolled(*place, (scroll_x, scroll_y), vp)
                }
                _ => anchor_to_rect(&ch.anchor),
            };
            if rect.w >= 0.1 && rect.h >= 0.1 && rect.intersects(clip) {
                let (ch, colors) = match preview {
                    Some(ChartPreview::Content(at, draft, colors)) if *at == ordinal => {
                        (draft.as_ref(), colors.clone())
                    }
                    _ => (
                        ch,
                        sheet.chart_colors.get(ordinal).cloned().unwrap_or_default(),
                    ),
                };
                cmds.push(DisplayCommand::DrawChartPlaceholder {
                    rect,
                    chart: ch.resolved(wb, sheet),
                    colors,
                    date_1904: wb.date_1904,
                    signs: wb.region.signs(),
                    number_format: ch.number_format(wb, sheet).map(str::to_owned),
                    rtl: sheet.right_to_left,
                });
            }
        }
        for shape in sheet.shapes() {
            shape.draw(
                anchor_to_rect(&shape.anchor),
                clip,
                vp.zoom.clamp(0.25, 4.),
                cmds,
            );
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

/// One step of indent.
pub(crate) const INDENT_PX: f32 = 9.0;

/// Room between the text and the left and right edges of its cell together, at any zoom.
pub(crate) const TEXT_PADDING_PX: f32 = 10.0;

/// Room between the icon of a rule and the edge of its cell.
const ICON_GAP_PX: f32 = 2.0;
/// The size of an icon in pixels for each point of the font size.
const ICON_SHARE: f32 = 1.35;

/// How much of a cell the icon of a rule takes.
pub(crate) fn icon_width(font_size_pt: f32) -> f32 {
    font_size_pt * ICON_SHARE + ICON_GAP_PX
}

fn without_color(run: &crate::model::RichTextRun) -> crate::model::RichTextRun {
    let mut run = run.clone();
    if let Some(font) = &mut run.font {
        font.color = None;
    }
    run
}

impl GridLayout {
    /// The bar of a rule, with some room around it, and its axis.
    fn emit_bar(
        &self,
        cmds: &mut Vec<DisplayCommand>,
        bar: crate::rules::Bar,
        cell: Rect,
        zoom: f32,
        background: Option<Color>,
    ) {
        let gap = (2.0 * zoom).min(cell.w / 4.0).min(cell.h / 4.0);
        let room = Rect::new(
            cell.x + gap,
            cell.y + gap,
            cell.w - 2.0 * gap,
            cell.h - 2.0 * gap,
        );
        let to_left = bar.to_left.unwrap_or(self.right_to_left);
        let x = |share: f32| {
            let share = share.clamp(0.0, 1.0);
            room.x + room.w * if to_left { 1.0 - share } else { share }
        };
        let (from, to) = (x(bar.from), x(bar.to));
        if (to - from).abs() > 0.0 {
            cmds.push(DisplayCommand::DrawBar {
                rect: Rect::new(from.min(to), room.y, (to - from).abs(), room.h),
                color: bar.color,
                border: bar.border,
                pale_left: bar.fades.then_some(to < from),
                background,
            });
        }
        if let Some((at, color)) = bar.axis {
            let edge = BorderEdge {
                style: BorderLineStyle::Dashed,
                color: Some(color),
            };
            let at = x(at);
            emit_border_edge(cmds, edge, background, at, cell.y, at, cell.bottom());
        }
    }

    /// Where the icon of a cell is: where the row starts, or in place of the value.
    fn icon_rect(
        &self,
        value: &CellValue,
        style: &crate::model::CellStyle,
        cell: Rect,
        zoom: f32,
        alone: bool,
    ) -> Rect {
        let gap = ICON_GAP_PX * zoom;
        let size = (style.font.size_pt * ICON_SHARE * zoom)
            .min(cell.h - gap)
            .min(cell.w)
            .max(0.0);
        let order = style.alignment.reading_order;
        let align = style.alignment.horizontal;
        let align = resolve_h_align(align, value, self.right_to_left, order, false);
        let end = cell.right() - size - gap;
        let x = match align {
            HorizontalAlign::Center if alone => cell.x + (cell.w - size) / 2.0,
            HorizontalAlign::Right if alone => end,
            HorizontalAlign::Left if alone => cell.x + gap,
            _ if self.right_to_left => end,
            _ => cell.x + gap,
        };
        let y = match style.alignment.vertical {
            crate::model::VerticalAlign::Top => cell.y + gap / 2.0,
            crate::model::VerticalAlign::Bottom => cell.bottom() - size - gap / 2.0,
            _ => cell.y + (cell.h - size) / 2.0,
        };
        Rect::new(x.max(cell.x), y, size, size)
    }
}

fn emit_border_edge(
    cmds: &mut Vec<DisplayCommand>,
    edge: BorderEdge,
    background: Option<Color>,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) {
    if edge.style == BorderLineStyle::None {
        return;
    }
    cmds.push(DisplayCommand::StrokeLine {
        x1,
        y1,
        x2,
        y2,
        color: edge.color.unwrap_or(Color::rgb(64, 64, 64)),
        style: edge.style,
        background,
    });
}

/// Base (paragraph) direction a cell's displayed text is shaped with.
///
/// The sheet's own right-to-left flag is deliberately not an input: it mirrors the grid
/// and picks the default alignment, but it must not reorder the characters inside a cell.
/// - A number, boolean or error whose displayed text has no strong right-to-left
///   character (bidi class R or AL) is always left-to-right, so `-1,234.50`, `58.0%` or
///   the same number in Arabic-Indic digits can never come out reordered. Digits,
///   separators and signs of the Arabic blocks are weak, not strong.
/// - Otherwise an explicit reading order wins (`1` = LTR, `2` = RTL).
/// - Otherwise the first strong character of the displayed text decides (weak and
///   neutral characters are skipped), and text with no strong character at all is
///   left-to-right.
fn resolve_base_rtl(value: &CellValue, text: &str, reading_order: u8) -> bool {
    let numeric_like = matches!(
        value,
        CellValue::Number(_) | CellValue::Bool(_) | CellValue::Error(_)
    );
    if numeric_like && !text.chars().any(is_strong_rtl_char) {
        return false;
    }
    match reading_order {
        2 => true,
        1 => false,
        _ => is_rtl_text(text),
    }
}

/// Whether a text that is too long goes on over the cells to its left and to its right.
fn goes_on(h_align: HorizontalAlign) -> (bool, bool) {
    match h_align {
        HorizontalAlign::Center | HorizontalAlign::CenterContinuous => (true, true),
        HorizontalAlign::Right => (true, false),
        HorizontalAlign::Left | HorizontalAlign::General => (false, true),
        HorizontalAlign::Distributed | HorizontalAlign::Justify | HorizontalAlign::Fill => {
            (false, false)
        }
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
            if reading_order == 2 || (sheet_rtl && reading_order != 1) {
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
