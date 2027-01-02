use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use crate::columns::Columns;
use crate::numfmt;
pub use crate::search::{FindMatcher, FindOptions};
use crate::security::SecurityLimits;
use crate::table::{self, DxfStyle, OpaqueTablePart, Table, TableStyleDef};

mod cell_store;
pub use cell_store::{
    CellIntoIter, CellIter, CellIterMut, CellKey, CellKeys, CellRange, CellScan, CellStore,
};

/// How many cells a workbook has at least that is worth packing after each edit.
const PACKED_FROM: usize = 50_000;

/// Default Excel column width in logical pixels (MDW=7, 8.43 chars -> 64px).
pub const DEFAULT_COL_WIDTH_PX: f32 = 64.0;
/// Default Excel row height in logical pixels (15pt = 20px, 24px roomy for Arabic).
pub const DEFAULT_ROW_HEIGHT_PX: f32 = 24.0;
/// Maximum logical Excel row count (1,048,576).
pub const MAX_EXCEL_ROWS: u32 = 1_048_576;
/// Maximum logical Excel column count (16,384 = XFD).
pub const MAX_EXCEL_COLS: u32 = 16_384;
/// Excel maximum character count per cell.
pub const MAX_CELL_TEXT_CHARS: usize = 32_767;
/// Smallest size, in logical pixels, a visible (non-hidden) row or column is laid out at.
///
/// A hostile file can declare thousands of 1 px rows and columns, which makes a single frame
/// cover hundreds of thousands of cells. Sizes are clamped up to this floor wherever they are
/// read, so the parsers, the layout index and hit-testing all agree.
pub const MIN_CELL_SIZE_PX: f32 = 3.0;
/// Number of leading characters of a cell's text that Find inspects (the same cap the
/// layout applies before a cell is drawn).
pub const FIND_SCAN_CHARS: usize = MAX_CELL_TEXT_CHARS;

/// Effective size of a visible row or column: an explicit size of zero (or less) means
/// "hidden", anything else is clamped up to [`MIN_CELL_SIZE_PX`]. `NaN` becomes the floor.
pub fn visible_size_px(explicit: Option<f32>, default_px: f32) -> f32 {
    match explicit {
        Some(px) if px <= 0.0 => 0.0,
        Some(px) => px.max(MIN_CELL_SIZE_PX),
        None => default_px.max(MIN_CELL_SIZE_PX),
    }
}

/// Source format detected or requested when loading a workbook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceFormat {
    Xlsx,
    Xls,
    Xlsb,
    Ods,
    Ots,
    Fods,
    Csv,
    Tsv,
    Markdown,
}

/// RGBA color with 8-bit channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Parses `#RRGGBB`, `RRGGBB`, or `AARRGGBB` (Excel OOXML ARGB format).
    pub fn from_hex(hex: &str) -> Option<Self> {
        let s = hex.trim().trim_start_matches('#');
        if !s.is_ascii() {
            return None;
        }
        match s.len() {
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                let a = u8::from_str_radix(&s[0..2], 16).ok()?;
                let r = u8::from_str_radix(&s[2..4], 16).ok()?;
                let g = u8::from_str_radix(&s[4..6], 16).ok()?;
                let b = u8::from_str_radix(&s[6..8], 16).ok()?;
                Some(Self::rgba(r, g, b, a))
            }
            _ => None,
        }
    }

    /// Applies an OOXML tint factor in `[-1.0, 1.0]` in **HLS luminance space**
    /// per ECMA-376 §18.8.31 (`tint < 0` darkens `L' = L * (1 + tint)`,
    /// `tint > 0` lightens `L' = L * (1 - tint) + tint`).
    pub fn with_tint(self, tint: f64) -> Self {
        let t = tint.clamp(-1.0, 1.0);
        if t.abs() < f64::EPSILON {
            return self;
        }
        let r = self.r as f64 / 255.0;
        let g = self.g as f64 / 255.0;
        let b = self.b as f64 / 255.0;

        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let l = (max + min) * 0.5;

        let (h, s) = if (max - min).abs() < 1e-12 {
            (0.0, 0.0)
        } else {
            let d = max - min;
            let s = if l > 0.5 {
                d / (2.0 - max - min)
            } else {
                d / (max + min)
            };
            let mut h = if (max - r).abs() < 1e-12 {
                (g - b) / d + if g < b { 6.0 } else { 0.0 }
            } else if (max - g).abs() < 1e-12 {
                (b - r) / d + 2.0
            } else {
                (r - g) / d + 4.0
            };
            h /= 6.0;
            (h, s)
        };

        let new_l = if t < 0.0 {
            l * (1.0 + t)
        } else {
            l * (1.0 - t) + t
        }
        .clamp(0.0, 1.0);

        let (nr, ng, nb) = if s.abs() < 1e-12 {
            (new_l, new_l, new_l)
        } else {
            let q = if new_l < 0.5 {
                new_l * (1.0 + s)
            } else {
                new_l + s - new_l * s
            };
            let p = 2.0 * new_l - q;
            let hue2rgb = |mut tc: f64| -> f64 {
                if tc < 0.0 {
                    tc += 1.0;
                }
                if tc > 1.0 {
                    tc -= 1.0;
                }
                if tc < 1.0 / 6.0 {
                    p + (q - p) * 6.0 * tc
                } else if tc < 0.5 {
                    q
                } else if tc < 2.0 / 3.0 {
                    p + (q - p) * (2.0 / 3.0 - tc) * 6.0
                } else {
                    p
                }
            };
            (hue2rgb(h + 1.0 / 3.0), hue2rgb(h), hue2rgb(h - 1.0 / 3.0))
        };

        Self::rgba(
            (nr * 255.0).round().clamp(0.0, 255.0) as u8,
            (ng * 255.0).round().clamp(0.0, 255.0) as u8,
            (nb * 255.0).round().clamp(0.0, 255.0) as u8,
            self.a,
        )
    }
}

/// Default Office theme color palette (indices 0..12).
pub fn default_theme_colors() -> Vec<Color> {
    vec![
        Color::rgb(255, 255, 255), // 0: lt1 (background 1)
        Color::rgb(0, 0, 0),       // 1: dk1 (text 1)
        Color::rgb(231, 230, 230), // 2: lt2
        Color::rgb(68, 84, 106),   // 3: dk2
        Color::rgb(68, 114, 196),  // 4: accent1
        Color::rgb(237, 125, 49),  // 5: accent2
        Color::rgb(165, 165, 165), // 6: accent3
        Color::rgb(255, 192, 0),   // 7: accent4
        Color::rgb(91, 155, 213),  // 8: accent5
        Color::rgb(112, 173, 71),  // 9: accent6
        Color::rgb(5, 99, 193),    // 10: hlink
        Color::rgb(149, 79, 114),  // 11: folHlink
    ]
}

/// Full standard ECMA-376 §18.8.27 legacy indexed color palette (indices 0..=63).
pub fn default_indexed_colors() -> Vec<Color> {
    const HEX: [&str; 64] = [
        "000000", "FFFFFF", "FF0000", "00FF00", "0000FF", "FFFF00", "FF00FF", "00FFFF", "000000",
        "FFFFFF", "FF0000", "00FF00", "0000FF", "FFFF00", "FF00FF", "00FFFF", "800000", "008000",
        "000080", "808000", "800080", "008080", "C0C0C0", "808080", "9999FF", "993366", "FFFFCC",
        "CCFFFF", "660066", "FF8080", "0066CC", "CCCCFF", "000080", "FF00FF", "FFFF00", "00FFFF",
        "800080", "800000", "008080", "0000FF", "00CCFF", "CCFFFF", "CCFFCC", "FFFF99", "99CCFF",
        "FF99CC", "CC99FF", "FFCC99", "3366FF", "33CCCC", "99CC00", "FFCC00", "FF9900", "FF6600",
        "666699", "969696", "003366", "339966", "003300", "333300", "993300", "993366", "333399",
        "333333",
    ];
    HEX.iter()
        .map(|h| Color::from_hex(h).unwrap_or(Color::rgb(0, 0, 0)))
        .collect()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Underline {
    #[default]
    Single,
    Double,
    SingleAccounting,
    DoubleAccounting,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ScriptPosition {
    #[default]
    Baseline,
    Superscript,
    Subscript,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct FontEffects {
    pub underline: Underline,
    pub position: ScriptPosition,
    pub outline: bool,
    pub shadow: bool,
    pub condense: bool,
    pub extend: bool,
    pub charset: Option<u8>,
    pub family_class: Option<u8>,
    pub scheme: Option<Arc<str>>,
}

/// Font styling for a cell or rich-text run.
/// Uses `Arc<str>` for `family` to prevent O(fonts × xfs) memory amplification.
#[derive(Debug, Clone, PartialEq)]
pub struct FontStyle {
    pub effects: FontEffects,
    pub family: Arc<str>,
    pub size_pt: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    /// Untinted Excel Text 1. Keep the resolved color for file output and light mode.
    pub theme_text: bool,
    pub color: Option<Color>,
}

impl Default for FontStyle {
    fn default() -> Self {
        Self {
            effects: Default::default(),
            family: Arc::from("Carlito"),
            size_pt: 11.0,
            bold: false,
            italic: false,
            underline: false,
            strikethrough: false,
            theme_text: false,
            color: None,
        }
    }
}

/// Shared between all formats using a fill. Only the parser builds the XML.
#[derive(Clone, PartialEq)]
pub struct ImportedFill {
    pub(crate) xml: Arc<str>,
    pub(crate) nodes: usize,
    pub background: Option<Color>,
    pub pattern: Option<Arc<str>>,
    pub foreground: Option<Color>,
    pub stops: Vec<(f32, Color)>,
    pub geometry: [f32; 5],
    pub path: bool,
}

// A style index formats this value for every cell. Do not expand shared XML or stops.
impl std::fmt::Debug for ImportedFill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportedFill")
            .field("nodes", &self.nodes)
            .field("stops", &self.stops.len())
            .finish_non_exhaustive()
    }
}

/// Background fill style.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FillStyle {
    pub imported: Option<Arc<ImportedFill>>,
    pub background: Option<Color>,
    /// The fill cannot be described by a single background color.
    pub has_other_fill: bool,
}

/// Line weight / dash pattern for a cell border edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BorderLineStyle {
    #[default]
    None,
    Hair,
    Thin,
    Medium,
    Thick,
    Dashed,
    Dotted,
    Double,
    MediumDashed,
    DashDot,
    DashDotDot,
    MediumDashDot,
    MediumDashDotDot,
    SlantDashDot,
}

impl BorderLineStyle {
    pub fn width_px(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Hair => 0.75,
            Self::DashDot | Self::DashDotDot | Self::Thin | Self::Dashed | Self::Dotted => 1.0,
            Self::MediumDashed
            | Self::MediumDashDot
            | Self::MediumDashDotDot
            | Self::SlantDashDot
            | Self::Medium => 2.0,
            Self::Thick | Self::Double => 3.0,
        }
    }
}

/// Single border edge specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BorderEdge {
    pub style: BorderLineStyle,
    pub color: Option<Color>,
}

/// Cell edges, diagonals and interior grid lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Borders {
    pub diagonal: BorderEdge,
    pub diagonal_up: bool,
    pub diagonal_down: bool,
    pub vertical: BorderEdge,
    pub horizontal: BorderEdge,
    pub no_outline: bool,

    pub left: BorderEdge,
    pub right: BorderEdge,
    pub top: BorderEdge,
    pub bottom: BorderEdge,
}

/// The font sizes that Excel takes, in points.
pub const MIN_FONT_SIZE_PT: f32 = 1.0;
pub const MAX_FONT_SIZE_PT: f32 = 409.0;
/// The largest indent that Excel's dialog takes.
pub const MAX_INDENT: u8 = 250;

/// Horizontal text alignment within a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HorizontalAlign {
    #[default]
    General,
    Left,
    Center,
    Right,
    Justify,
    Distributed,
    CenterContinuous,
    Fill,
}

/// Vertical text alignment within a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VerticalAlign {
    Justify,
    Distributed,
    Top,
    Center,
    #[default]
    Bottom,
}

/// Text alignment, wrapping, and rotation for a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Alignment {
    pub shrink_to_fit: bool,
    pub justify_last_line: bool,
    pub relative_indent: i32,
    pub merge_cell: bool,
    pub horizontal: HorizontalAlign,
    pub vertical: VerticalAlign,
    pub wrap_text: bool,
    /// Rotation angle in degrees (`-90..=90`, or `255` for vertical stack).
    pub text_rotation: i16,
    /// Explicit reading order from OOXML (`0` = context, `1` = LTR, `2` = RTL).
    pub reading_order: u8,
    pub indent: u8,
}

/// How this session chose the number format. Files carry the code alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FormatSource {
    #[default]
    Original,
    TypedClock,
    ChosenGeneral,
}

impl FormatSource {
    /// Only a clock inferred from input can turn into elapsed hours. Other
    /// inferred formats can share the workbook's existing style records.
    pub(crate) fn inferred(code: &str) -> Self {
        match code {
            "h:mm" | "h:mm:ss" | "h:mm AM/PM" | "h:mm:ss AM/PM" => Self::TypedClock,
            _ => Self::Original,
        }
    }
}

/// Complete resolved cell style record.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CellStyle {
    pub format_source: FormatSource,
    pub checkbox: bool,
    pub named: Option<Arc<str>>,
    pub theme_fill: Option<crate::styles::Link>,
    pub theme_ink: Option<crate::styles::Link>,
    pub font: FontStyle,
    pub fill: FillStyle,
    pub borders: Borders,
    pub alignment: Alignment,
    pub num_fmt_id: u32,
    pub num_fmt_code: Option<Arc<str>>,
    /// Excel OOXML `xf/@quotePrefix`: leading apostrophe text marker (prefix hidden in grid).
    pub quote_prefix: bool,
    /// Editable even when the sheet is protected. Excel locks cells by default.
    pub unlocked: bool,
    /// Hide the formula in the editor while sheet protection is active.
    pub hidden_formula: bool,
    /// The format of the opened file that this one was made from.
    #[doc(hidden)]
    pub origin: crate::keep::Origin,
}

/// A styled segment inside a rich-text cell.
#[derive(Debug, Clone, PartialEq)]
pub struct RichTextRun {
    pub text: Arc<str>,
    pub font: Option<FontStyle>,
}

/// Standard spreadsheet formula/cell error values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CellError {
    Div0,
    Na,
    Name,
    Null,
    Num,
    Ref,
    Value,
    Circular,
    Limit,
    /// Something is in the way of a result with several cells.
    Spill,
    /// There is nothing to show, as when `FILTER` finds nothing.
    Calc,
    /// Jadawel cannot say for sure what Excel would show.
    Unknown,
}

impl CellError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Div0 => "#DIV/0!",
            Self::Na => "#N/A",
            Self::Name => "#NAME?",
            Self::Null => "#NULL!",
            Self::Num => "#NUM!",
            Self::Ref => "#REF!",
            Self::Value => "#VALUE!",
            Self::Circular => "#CIRC!",
            Self::Limit => "#LIMIT!",
            Self::Spill => "#SPILL!",
            Self::Calc => "#CALC!",
            Self::Unknown => "#UNKNOWN!",
        }
    }

    /// Whether this only says that there is no result here. Excel does not know it.
    pub(crate) fn is_ours(self) -> bool {
        matches!(self, Self::Unknown | Self::Limit | Self::Circular)
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "#DIV/0!" => Some(Self::Div0),
            "#N/A" => Some(Self::Na),
            "#NAME?" => Some(Self::Name),
            "#NULL!" => Some(Self::Null),
            "#NUM!" => Some(Self::Num),
            "#REF!" => Some(Self::Ref),
            "#VALUE!" => Some(Self::Value),
            "#CIRC!" => Some(Self::Circular),
            "#LIMIT!" => Some(Self::Limit),
            "#SPILL!" => Some(Self::Spill),
            "#CALC!" => Some(Self::Calc),
            "#UNKNOWN!" => Some(Self::Unknown),
            _ => None,
        }
    }
}

impl fmt::Display for CellError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Value stored in a spreadsheet cell (either literal or cached formula output).
/// Text and rich-text runs use `Arc<str>` / `Arc<[RichTextRun]>` to prevent
/// memory amplification when shared strings or repeated ODS cells are referenced
/// across thousands of cells.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum CellValue {
    #[default]
    Empty,
    Number(f64),
    Text(Arc<str>),
    RichText(Arc<[RichTextRun]>),
    Bool(bool),
    Error(CellError),
}

impl CellValue {
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    pub fn text(s: impl Into<Arc<str>>) -> Self {
        Self::Text(s.into())
    }

    /// Plain unformatted string representation of the value.
    pub fn to_plain_string(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Number(n) => numfmt::plain_number(*n),
            Self::Text(s) => s.to_string(),
            Self::RichText(runs) => runs.iter().map(|r| r.text.as_ref()).collect(),
            Self::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            Self::Error(e) => e.as_str().to_string(),
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            _ => None,
        }
    }
}

/// Hyperlink attached to a cell. External targets are always stored as inert
/// metadata and never automatically fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hyperlink {
    pub target: Arc<str>,
    pub display: Option<Arc<str>>,
    pub tooltip: Option<Arc<str>>,
    pub is_external: bool,
}

impl Hyperlink {
    /// How many bytes its texts have.
    pub(crate) fn bytes(&self) -> usize {
        let others = [&self.display, &self.tooltip].into_iter().flatten();
        self.target.len() + others.map(|text| text.len()).sum::<usize>()
    }
}

/// Whether the value of a formula was worked out here, and is not the one of the file. It
/// goes out of date when the formula cannot be worked out any more. Two cells that only
/// differ in this are the same.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkedOut(pub(crate) bool);

impl PartialEq for WorkedOut {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A number for what the formula read when the file was opened, or 0 if nobody took it down
/// yet. Two cells that only differ in this are the same.
#[derive(Debug, Clone, Copy, Default)]
pub struct InputsBefore(pub(crate) u64);

impl PartialEq for InputsBefore {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A single sparse cell in a worksheet.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cell {
    pub value: CellValue,
    /// Formula text without leading `=` (e.g., `"SUM(A1:A10)"`).
    pub formula: Option<Arc<str>>,
    /// Index into `Workbook::styles`.
    pub style_id: usize,
    pub hyperlink: Option<Arc<Hyperlink>>,
    /// The cells that hold the results of this formula, if there are several.
    pub array_range: Option<MergedRange>,
    /// The formula fills as many cells as its result needs (Excel calls it a dynamic
    /// array). Without this, `array_range` was chosen by somebody and stays as it is.
    pub spill: Option<Arc<Spill>>,
    pub worked_out: WorkedOut,
    pub inputs: InputsBefore,
    /// What it shows in place of its value, as long as nobody changes that.
    pub picture: Option<Arc<crate::picture::CellPicture>>,
}

impl Cell {
    /// Put a new result of the formula in the cell. The same result again is still the one
    /// of the file.
    pub(crate) fn set_result(&mut self, value: CellValue) {
        if self.value != value {
            self.value = value;
            self.worked_out = WorkedOut(true);
        }
    }

    /// Whether a file has results around this formula and none in its own cell. The others are
    /// still those of the file, and nobody knows what belongs here.
    pub(crate) fn lacks_first_result(&self) -> bool {
        let is_large = |a: MergedRange| (a.start_row, a.start_col) != (a.end_row, a.end_col);
        let has_others = |spill: &Arc<Spill>| match &*spill.values {
            // They are in their cells.
            [] => self.array_range.is_some_and(is_large),
            values => values.iter().any(|value| !value.is_empty()),
        };
        self.formula.is_some()
            && self.value.is_empty()
            && !self.worked_out.0
            && self.spill.as_ref().is_some_and(has_others)
    }

    /// The cells of an array formula that can only be changed together.
    pub fn fixed_array(&self) -> Option<MergedRange> {
        self.array_range.filter(|_| self.spill.is_none())
    }

    /// The same formula on its way to another place, where it fills other cells.
    pub(crate) fn alone(mut self) -> Self {
        if self.spill.is_some() {
            self.spill = Some(Arc::default());
            self.array_range = None;
        }
        self
    }
}

/// What a formula that spills keeps with it. Between recalculations its results are in
/// the cells, so this is only a mark.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Spill {
    pub(crate) rows: u32,
    pub(crate) cols: u32,
    /// The last results, row by row, while they are not in the cells.
    pub(crate) values: Vec<CellValue>,
    /// They were in the cells until an edit began.
    pub(crate) out: bool,
    /// How many of the results somebody cleared while they are in the cells.
    pub(crate) cleared: usize,
}

impl Spill {
    /// What is left of this while the results are in the cells.
    pub(crate) fn mark(&self) -> Self {
        Self {
            cleared: self.cleared,
            ..Self::default()
        }
    }

    pub(crate) fn range(&self, (row, col): (u32, u32)) -> MergedRange {
        MergedRange::clamped(
            row,
            col,
            row + self.rows.max(1) - 1,
            col + self.cols.max(1) - 1,
        )
    }
}

/// Inclusive rectangular range of merged cells (0-based coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MergedRange {
    pub start_row: u32,
    pub start_col: u32,
    pub end_row: u32,
    pub end_col: u32,
}

impl MergedRange {
    /// Constructs a `MergedRange` clamped to Excel's maximum grid bounds.
    pub fn clamped(start_row: u32, start_col: u32, end_row: u32, end_col: u32) -> Self {
        let max_r = MAX_EXCEL_ROWS - 1;
        let max_c = MAX_EXCEL_COLS - 1;
        let sr = start_row.min(max_r);
        let sc = start_col.min(max_c);
        let er = end_row.min(max_r).max(sr);
        let ec = end_col.min(max_c).max(sc);
        Self {
            start_row: sr,
            start_col: sc,
            end_row: er,
            end_col: ec,
        }
    }

    pub fn contains(&self, row: u32, col: u32) -> bool {
        row >= self.start_row && row <= self.end_row && col >= self.start_col && col <= self.end_col
    }

    pub fn is_anchor(&self, row: u32, col: u32) -> bool {
        row == self.start_row && col == self.start_col
    }
}

/// Column width / visibility override.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ColumnSpec {
    /// Original Excel width and flags, before rounding to screen pixels.
    pub excel_width: Option<crate::columns::ExcelWidth>,
    pub width_px: Option<f32>,
    /// The width came from a number that was typed, not from the user, and can still grow.
    pub fitted: bool,
    pub hidden: bool,
    pub default_style_id: Option<usize>,
    /// Depth in the outline, from 1 to 7 in a group.
    pub outline: u8,
    /// The group that ends here is closed.
    pub collapsed: bool,
    /// Set while a fold covers a line that was already manually hidden.
    pub hidden_before_fold: bool,
}

/// Row height / visibility override.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RowSpec {
    pub height_px: Option<f32>,
    pub hidden: bool,
    pub default_style_id: Option<usize>,
    /// The height came from the content, not from the user, and follows the content.
    pub fitted: bool,
    /// Depth in the outline, from 1 to 7 in a group.
    pub outline: u8,
    /// The group that ends here is closed.
    pub collapsed: bool,
    /// Set while a fold covers a line that was already manually hidden.
    pub hidden_before_fold: bool,
}

/// Frozen header rows and columns at the leading edges of the sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FreezePanes {
    pub frozen_rows: u32,
    pub frozen_cols: u32,
}

/// Drawing anchor in sheet cell coordinates.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DrawingAnchor {
    pub from_row: u32,
    pub from_col: u32,
    pub to_row: u32,
    pub to_col: u32,
    pub width_px: Option<f32>,
    pub height_px: Option<f32>,
    /// How far into its first cell the object begins, to the side and down.
    pub from_offset: (f32, f32),
    /// How far into its last cell it ends.
    pub to_offset: (f32, f32),
    /// It has a place on the sheet, whatever the size of the cells.
    pub is_absolute: bool,
}

impl DrawingAnchor {
    pub fn clamped(mut self) -> Self {
        let max_r = MAX_EXCEL_ROWS - 1;
        let max_c = MAX_EXCEL_COLS - 1;
        self.from_row = self.from_row.min(max_r);
        self.from_col = self.from_col.min(max_c);
        self.to_row = self.to_row.min(max_r).max(self.from_row);
        self.to_col = self.to_col.min(max_c).max(self.from_col);
        self
    }
}

/// An embedded image in a worksheet.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImagePlaceholder {
    pub name: String,
    pub description: Option<String>,
    pub target_part: Option<String>,
    /// The OpenDocument frame, including alternate representations and local namespaces.
    pub ods_frame: Option<Arc<str>>,
    pub anchor: DrawingAnchor,
    /// Without it, a frame shows where the image is.
    pub picture: Option<crate::picture::Picture>,
    pub is_hidden: bool,
}

/// Chart type modeled so Jadawel or Rosoom can render full charts later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartKind {
    Bar,
    Column,
    Line,
    Pie,
    Area,
    Scatter,
    Doughnut,
    Radar,
    BarStacked,
    BarPercent,
    ColumnStacked,
    ColumnPercent,
    LineStacked,
    LinePercent,
    AreaStacked,
    AreaPercent,
    ScatterStraight,
    ScatterSmooth,
    Bubble,
    StockHlc,
    StockOhlc,
    StockVolumeHlc,
    StockVolumeOhlc,
    Combo,
    Surface,
    Waterfall,
    Histogram,
    Pareto,
    BoxWhisker,
    Treemap,
    Sunburst,
    Funnel,
    RegionMap,

    #[default]
    Unknown,
}

impl ChartKind {
    pub fn modern(self) -> bool {
        use ChartKind::*;
        matches!(
            self,
            Waterfall | Histogram | Pareto | BoxWhisker | Treemap | Sunburst | Funnel | RegionMap
        )
    }

    pub fn base(self) -> Self {
        use ChartKind::*;
        match self {
            BarStacked | BarPercent => Bar,
            ColumnStacked | ColumnPercent => Column,
            LineStacked | LinePercent => Line,
            AreaStacked | AreaPercent => Area,
            ScatterStraight | ScatterSmooth => Scatter,
            StockVolumeHlc | StockHlc | StockVolumeOhlc => StockOhlc,
            _ => self,
        }
    }
    pub fn percent(self) -> bool {
        matches!(
            self,
            Self::ColumnPercent | Self::BarPercent | Self::LinePercent | Self::AreaPercent
        )
    }
    pub fn stacked(self) -> bool {
        self.percent()
            || matches!(
                self,
                Self::ColumnStacked | Self::BarStacked | Self::LineStacked | Self::AreaStacked
            )
    }
    pub fn xy(self) -> bool {
        matches!(self.base(), Self::Scatter | Self::Bubble)
    }
    pub fn accepts(self, count: usize) -> bool {
        use ChartKind::*;
        match self {
            Unknown | Surface => false,
            Waterfall | Histogram | Pareto | Funnel | RegionMap => count == 1,
            StockHlc => count == 3,
            StockOhlc | StockVolumeHlc => count == 4,
            StockVolumeOhlc => count == 5,
            Combo => count >= 2,
            _ => count > 0,
        }
    }
    pub fn supports_analysis(self) -> bool {
        matches!(
            self.base(),
            Self::Column | Self::Bar | Self::Area | Self::Line | Self::Scatter | Self::Bubble
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bar => "Bar Chart",
            Self::Column => "Column Chart",
            Self::Line => "Line Chart",
            Self::Pie => "Pie Chart",
            Self::Area => "Area Chart",
            Self::Scatter => "Scatter Chart",
            Self::Doughnut => "Doughnut Chart",
            Self::Radar => "Radar Chart",
            Self::BarStacked => "Stacked bar",
            Self::BarPercent => "100% stacked bar",
            Self::ColumnStacked => "Stacked column",
            Self::ColumnPercent => "100% stacked column",
            Self::LineStacked => "Stacked line",
            Self::LinePercent => "100% stacked line",
            Self::AreaStacked => "Stacked area",
            Self::AreaPercent => "100% stacked area",
            Self::ScatterStraight => "Straight scatter",
            Self::ScatterSmooth => "Smooth scatter",
            Self::Bubble => "Bubble",
            Self::StockHlc => "High-low-close",
            Self::StockOhlc => "Open-high-low-close",
            Self::StockVolumeHlc => "Volume and HLC",
            Self::StockVolumeOhlc => "Volume and OHLC",
            Self::Combo => "Column and line, second axis",
            Self::Surface => "Surface",
            Self::Waterfall => "Waterfall",
            Self::Histogram => "Histogram",
            Self::Pareto => "Pareto",
            Self::BoxWhisker => "Box and whisker",
            Self::Treemap => "Treemap",
            Self::Sunburst => "Sunburst",
            Self::Funnel => "Funnel",
            Self::RegionMap => "Region map",
            Self::Unknown => "Chart",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum ChartBlanks {
    #[default]
    Gap,
    Zero,
    Span,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Trend {
    Linear,
    Exponential,
    Logarithmic,
    Polynomial(u8),
    Power,
    MovingAverage(usize),
}
#[derive(Debug, Clone, PartialEq)]
pub enum Errors {
    Fixed(f64),
    Percentage(f64),
    Deviation(f64),
    Standard,
    Custom { plus: Vec<f64>, minus: Vec<f64> },
}
/// A single data series inside a modeled chart.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChartSeries {
    pub group: ChartKind,
    pub modern: crate::modern_chart::Options,
    pub secondary: bool,
    pub size_formula: Option<String>,
    pub sizes: Vec<f64>,
    pub trend: Option<Trend>,
    pub equation: bool,
    pub r_squared: bool,
    pub errors: Option<Errors>,
    pub error_x: bool,
    pub error_side: i8,
    pub name_formula: Option<String>,
    pub plot_hidden: bool,
    pub blanks: ChartBlanks,
    pub missing: std::collections::BTreeSet<usize>,
    pub too_large: bool,
    pub name: Option<String>,
    pub categories_formula: Option<String>,
    pub values_formula: Option<String>,
    pub cached_categories: Vec<String>,
    pub cached_values: Vec<f64>,
}

/// Structured chart model captured from `.xlsx` (`xl/charts/chart*.xml`) or `.ods`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChartModel {
    pub title: Option<String>,
    pub kind: ChartKind,
    pub series: Vec<ChartSeries>,
    pub show_legend: bool,
    pub anchor: DrawingAnchor,
    pub look: crate::chart_look::ChartLook,
}

/// Inert representation of external workbook links, data connections, or web
/// queries found in a file. Never fetched or executed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalReference {
    pub kind: String,
    pub target: String,
}

/// Result of exporting a range to TSV, with explicit truncation reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TsvExport {
    pub text: String,
    pub truncated: bool,
    pub rows_exported: usize,
    pub cols_exported: usize,
}

/// What an edit did to the drawing parts of the workbook.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum DrawingChange {
    #[default]
    None,
    Rewritten,
    TooLarge,
}

/// Original DrawingML containers and dependent parts, shared by undo snapshots.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DrawingParts {
    pub shapes: Arc<[crate::shapes::Shape]>,
    pub shape_theme: Arc<[Color]>,
    pub rel_id: String,
    pub xml: Arc<str>,
    pub rels: Arc<str>,
    pub files: BTreeMap<String, Arc<[u8]>>,
    pub types: BTreeMap<String, String>,
}

/// A single worksheet inside a [`Workbook`].
///
/// Cells are stored sparsely in a [`CellStore`] so a sheet with
/// cells at row 1,000,000 uses O(populated cells) memory.
#[derive(Debug, Clone)]
pub struct Sheet {
    pub scenarios: Vec<crate::what_if::Scenario>,
    /// How it looks in the named views of the workbook.
    pub(crate) views: crate::custom_view::SheetViews,
    pub(crate) named_views: Vec<crate::named_view::NamedSheetView>,
    /// Somebody made, changed or deleted one of these, or they followed their cells.
    pub(crate) named_views_changed: bool,
    /// The cells of a filter in the opened file that only its named views need.
    pub(crate) made_filter: Option<MergedRange>,
    /// One could not be read, or could not follow its cells.
    pub(crate) lost_views: bool,
    /// The opened file has named views for this sheet, also if none of them could be read.
    pub(crate) had_views: bool,
    pub(crate) summaries: BTreeMap<(u32, u32), PivotSummary>,
    pub(crate) slicers: Vec<crate::slicer::Slicer>,
    /// The script of its query as somebody wrote it.
    pub(crate) query_script: Option<Arc<str>>,
    pub(crate) controls: BTreeMap<(u32, u32), crate::controls::Control>,
    pub name: String,
    pub right_to_left: bool,
    pub show_gridlines: bool,
    pub protected: bool,
    pub(crate) visibility: Option<String>,
    pub(crate) protection: Option<Vec<(String, String)>>,
    /// The password of an OpenDocument file, as its attributes have it. Nobody can check it
    /// here.
    pub(crate) ods_keys: Vec<(String, String)>,
    pub(crate) protected_ranges: Option<Arc<str>>,
    pub(crate) local_names: BTreeMap<String, String>,
    pub(crate) page_parts: crate::page_setup::PageParts,
    /// Extra XLSX attributes by original spelling, including the comment.
    pub(crate) name_attributes: BTreeMap<String, BTreeMap<String, String>>,
    /// Those of them that the file keeps out of lists, in small letters.
    pub(crate) hidden_names: std::collections::HashSet<String>,
    /// Data was left out while loading (a cell, row, column or range cap was reached).
    /// Viewers show a warning for this.
    pub truncated: bool,
    /// The file has this sheet, but not what is in its cells.
    pub(crate) is_unread: bool,
    /// Only formatting was left out while loading: a run of formatted but empty cells
    /// was longer than the loader expands. No value is missing, so this is not a reason
    /// to warn that the sheet is incomplete.
    pub formatting_truncated: bool,
    pub tab_color: Option<Color>,
    pub(crate) excel_view: crate::sheet_view::ExcelView,
    pub cells: CellStore,
    pub merged_cells: Vec<MergedRange>,
    pub columns: Columns,
    pub rows: BTreeMap<u32, RowSpec>,
    /// Compact inclusive `(start_row, end_row)` hidden empty-row runs (e.g. from ODS repeats).
    pub hidden_row_ranges: Vec<(u32, u32)>,
    pub has_comments: bool,
    /// Plain text notes imported from binary Excel sheets.
    pub(crate) note_authors: BTreeMap<(u32, u32), Arc<str>>,
    pub comments: BTreeMap<(u32, u32), Arc<str>>,
    /// Conversations that somebody changed here. The first entry is in `comments` too. One
    /// without entries is gone, or is only a note now.
    pub(crate) threads: BTreeMap<(u32, u32), crate::comment_thread::Posts>,
    pub has_conditional_formats: bool,
    /// What the file had here that saving leaves out.
    pub(crate) unkept: crate::losses::Unkept,
    /// The sheet as it was in the opened file.
    pub(crate) kept: Option<Arc<crate::keep::Kept>>,
    /// The formatting rules since somebody changed one, instead of those of the file.
    pub(crate) rules: Option<Arc<crate::keep::OwnRules>>,
    /// The same for the rules that say what may be typed.
    pub(crate) entry_rules: Option<Arc<crate::keep::OwnRules>>,
    /// What cells of the opened file had besides a value, a formula and a format.
    pub(crate) special: Arc<crate::keep::Special>,
    /// Cells have changed places, so what is kept may point to the wrong ones.
    pub(crate) moved: bool,
    /// What happened before this became a copy of another sheet, wherever the two are now.
    pub(crate) copied: Option<Arc<crate::keep::Copied>>,
    pub auto_filter: Option<crate::filter::AutoFilter>,
    pub(crate) filter_parts: crate::filter::FilterParts,
    /// Union of records hidden by worksheet and table criteria, excluding manual hides.
    pub filter_hidden_rows: std::collections::BTreeSet<u32>,
    /// A filter may match every row and still restrict commands to visible records.
    pub(crate) table_filter_active: bool,
    pub default_col_width_px: f32,
    pub default_row_height_px: f32,
    /// The user chose the height of all rows. Otherwise it comes from the font.
    pub(crate) custom_default_height: bool,
    pub freeze_panes: FreezePanes,
    pub images: Vec<ImagePlaceholder>,
    pub sparklines: Vec<crate::sparkline::Group>,
    pub(crate) sparks_changed: bool,
    pub charts: Vec<ChartModel>,
    /// Original chart parts, indexed by imported chart ordinal.
    pub(crate) drawing_parts: Option<Arc<DrawingParts>>,
    /// A picture, chart or shape could not be read, or did not fit the limits.
    pub(crate) lost_drawings: bool,
    /// See [`Self::has_undrawn`].
    pub(crate) undrawn: bool,
    pub(crate) chart_paths: Vec<String>,
    pub(crate) chart_parts: Vec<Arc<str>>,
    pub(crate) chart_colors: Vec<Vec<Option<Color>>>,
    /// If Excel saved a stale or missing cache, compare edits to the source
    /// values present on open, keeping an untouched chart byte-identical.
    pub(crate) chart_baselines: Vec<Option<Arc<ChartModel>>>,
    /// Structured tables (`xl/tables/*.xml` / ODS database ranges) on this sheet.
    pub tables: Vec<Table>,
    /// Unreadable, overlapping, or out-of-bounds table parts preserved verbatim so
    /// untouched saves never silently drop them.
    pub opaque_tables: Vec<OpaqueTablePart>,
    /// Highest populated row index (0-based), used to size scroll extents.
    pub max_row: u32,
    /// Highest populated column index (0-based), used to size scroll extents.
    pub max_col: u32,
}

/// Matching cells and the next search cursor.
pub type FindBatch = (Vec<(u32, u32)>, Option<(u32, u32)>);

#[derive(Debug, Clone)]
pub(crate) struct PivotOrigin {
    pub table: String,
    pub cache: String,
    /// What slicers call it.
    pub name: String,
    pub protected: MergedRange,
    /// The fields that a timeline filtered in the file.
    pub timelines: Vec<u32>,
    pub dirty: bool,
}

/// The fields above a report with the items that are left, in the order that they are shown in.
/// An empty list has all items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Filters(Vec<(u32, Vec<String>)>);

impl Filters {
    pub fn get(&self, field: u32) -> Option<&Vec<String>> {
        let own = self.0.iter().find(|(own, _)| *own == field);
        own.map(|(_, items)| items)
    }

    pub fn has(&self, field: u32) -> bool {
        self.get(field).is_some()
    }

    /// A field that is there keeps its place.
    pub fn insert(&mut self, field: u32, items: Vec<String>) {
        match self.0.iter_mut().find(|(own, _)| *own == field) {
            Some((_, old)) => *old = items,
            None => self.0.push((field, items)),
        }
    }

    pub fn remove(&mut self, field: u32) {
        self.0.retain(|(own, _)| *own != field);
    }

    pub fn iter(&self) -> std::slice::Iter<'_, (u32, Vec<String>)> {
        self.0.iter()
    }
}

impl FromIterator<(u32, Vec<String>)> for Filters {
    fn from_iter<I: IntoIterator<Item = (u32, Vec<String>)>>(all: I) -> Self {
        let mut own = Self::default();
        for (field, items) in all {
            own.insert(field, items);
        }
        own
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PivotSummary {
    pub origin: Option<PivotOrigin>,
    pub filters: Filters,
    pub source: String,
    pub range: MergedRange,
    pub output: MergedRange,
    pub rows: Vec<u32>,
    pub columns: Vec<u32>,
    pub measures: Vec<crate::pivot_show::PivotMeasure>,
    /// The items of a field in the order of the file, if it is another than the usual one.
    /// Those that the source does not have now are there too, and keep their places.
    pub order: BTreeMap<u32, Vec<CellValue>>,
    /// Whether the last row and the last columns have grand totals.
    pub grand_totals: (bool, bool),
    /// `None` if the results in the file are not laid out as they are here.
    pub frame: Option<crate::pivot_show::Frame>,
    /// The fields that a formula makes.
    pub calculated: Vec<crate::CalculatedField>,
    /// The numbers of the slicers that filter it.
    pub slicers: Vec<u32>,
}

impl PivotSummary {
    /// The place of a field in a file: first the columns of the source, then those that a
    /// formula makes.
    pub(crate) fn number_of(&self, field: u32) -> u32 {
        match field.checked_sub(crate::pivot_calc::CALCULATED) {
            Some(at) => self.range.end_col - self.range.start_col + 1 + at,
            None => field - self.range.start_col,
        }
    }

    pub(crate) fn order_of(&self, field: u32) -> &[CellValue] {
        self.order.get(&field).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn command(&self) -> String {
        let number = |c: &u32| (self.number_of(*c) + 1).to_string();
        let fields = |cs: &[u32]| cs.iter().map(number).collect::<Vec<_>>().join(",");
        let mut words = vec![format!(
            "rows={}",
            if self.rows.is_empty() {
                "-".into()
            } else {
                fields(&self.rows)
            }
        )];
        if !self.columns.is_empty() {
            words.push(format!("columns={}", fields(&self.columns)));
        }
        let values = self
            .measures
            .iter()
            .map(|measure| {
                let op = match measure.op.as_str() {
                    "countNums" => "numbers",
                    op => op,
                };
                let show = measure.show.as_ref();
                let show = show.map(|show| show.command(|c| self.number_of(c) + 1));
                format!(
                    "{}:{op}{}",
                    number(&measure.field),
                    show.unwrap_or_default()
                )
            })
            .collect::<Vec<_>>();
        words.push(format!("values={}", values.join(",")));
        for (c, items) in self.filters.iter() {
            if items.is_empty() {
                words.push(format!("filter={}:*", number(c)));
                continue;
            }
            let items = items
                .iter()
                .map(|s| crate::pivot_show::packed_item(s))
                .collect::<Vec<_>>();
            words.push(format!("filter={}:{}", number(c), items.join("|")));
        }
        for own in &self.calculated {
            let (name, formula) = (&own.name, &own.formula);
            let packed = crate::pivot_show::packed;
            words.push(format!("calc={}:{}", packed(name), packed(formula)));
        }
        words.join(" ")
    }
}

impl Sheet {
    pub(crate) fn shift_comments(&mut self, at: u32, count: u32, rows: bool, delete: bool) {
        if self.comments.is_empty() {
            return;
        }
        let mut authors = std::mem::take(&mut self.note_authors);
        let mut threads = std::mem::take(&mut self.threads);
        for ((mut r, mut c), text) in std::mem::take(&mut self.comments) {
            let author = authors.remove(&(r, c));
            let thread = threads.remove(&(r, c));
            let axis = if rows { &mut r } else { &mut c };
            if *axis >= at {
                if delete {
                    if *axis - at < count {
                        continue;
                    }
                    *axis -= count;
                } else {
                    *axis = axis.saturating_add(count);
                }
            }
            if r < MAX_EXCEL_ROWS && c < MAX_EXCEL_COLS {
                if let Some(author) = author {
                    self.note_authors.insert((r, c), author);
                }
                if let Some(thread) = thread {
                    self.threads.insert((r, c), thread);
                }
                self.comments.insert((r, c), text);
            }
        }
        self.has_comments = !self.comments.is_empty()
            || self
                .kept
                .as_ref()
                .is_some_and(|k| !k.comments.text.is_empty());
    }

    pub fn is_visible(&self) -> bool {
        matches!(self.visibility.as_deref(), None | Some("visible"))
    }
    pub fn can_unhide(&self) -> bool {
        self.visibility.as_deref() == Some("hidden")
    }

    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            right_to_left: false,
            show_gridlines: true,
            protected: false,
            visibility: None,
            protection: None,
            ods_keys: Vec::new(),
            protected_ranges: None,
            local_names: BTreeMap::new(),
            page_parts: Default::default(),
            name_attributes: Default::default(),
            hidden_names: Default::default(),
            truncated: false,
            is_unread: false,
            formatting_truncated: false,
            tab_color: None,
            excel_view: Default::default(),
            scenarios: Vec::new(),
            views: Default::default(),
            named_views: Vec::new(),
            named_views_changed: false,
            made_filter: None,
            lost_views: false,
            had_views: false,
            summaries: BTreeMap::new(),
            slicers: Vec::new(),
            query_script: None,
            controls: BTreeMap::new(),
            cells: CellStore::new(),
            merged_cells: Vec::new(),
            columns: Columns::default(),
            rows: BTreeMap::new(),
            hidden_row_ranges: Vec::new(),
            has_comments: false,
            note_authors: BTreeMap::new(),
            comments: BTreeMap::new(),
            threads: BTreeMap::new(),
            has_conditional_formats: false,
            rules: None,
            entry_rules: None,
            unkept: Default::default(),
            kept: None,
            special: Default::default(),
            moved: false,
            copied: None,
            auto_filter: None,
            filter_parts: Default::default(),
            table_filter_active: false,
            filter_hidden_rows: Default::default(),
            default_col_width_px: DEFAULT_COL_WIDTH_PX,
            default_row_height_px: DEFAULT_ROW_HEIGHT_PX,
            custom_default_height: false,
            freeze_panes: FreezePanes::default(),
            images: Vec::new(),
            sparklines: Vec::new(),
            sparks_changed: false,
            charts: Vec::new(),
            drawing_parts: None,
            lost_drawings: false,
            undrawn: false,
            chart_paths: Vec::new(),
            chart_parts: Vec::new(),
            chart_colors: Vec::new(),
            chart_baselines: Vec::new(),
            tables: Vec::new(),
            opaque_tables: Vec::new(),
            max_row: 0,
            max_col: 0,
        }
    }

    /// Inserts or replaces a cell and updates `max_row` / `max_col`.
    pub fn set_cell(&mut self, row: u32, col: u32, cell: Cell) {
        let row = row.min(MAX_EXCEL_ROWS - 1);
        let col = col.min(MAX_EXCEL_COLS - 1);
        if row > self.max_row {
            self.max_row = row;
        }
        if col > self.max_col {
            self.max_col = col;
        }
        self.cells.insert((row, col), cell);
    }

    pub fn get_cell(&self, row: u32, col: u32) -> Option<&Cell> {
        self.cells.get(&(row, col))
    }

    pub fn get_cell_mut(&mut self, row: u32, col: u32) -> Option<&mut Cell> {
        self.cells.get_mut(&(row, col))
    }

    /// Whether saving as XLSX keeps the pictures and shapes on this sheet.
    pub fn keeps_pictures(&self) -> bool {
        if self.images.is_empty() {
            return self.drawing_parts.is_some();
        }
        self.images.iter().all(|img| {
            if img.ods_frame.is_some() {
                crate::chart_edit::worksheet_pictures::media(img).is_some()
            } else {
                self.drawing_parts.is_some()
            }
        })
    }

    /// ODS retains native frames and embedded media. Other drawings and Excel effects
    /// need an omission warning even when all of the picture files were copied.
    pub fn loses_ods_drawings(&self) -> bool {
        self.lost_drawings
            || !self.shapes().is_empty()
            || self.has_undrawn()
            || self.images.iter().any(|i| {
                i.ods_frame.is_none()
                    && (crate::chart_edit::worksheet_pictures::media(i).is_none()
                        || i.is_hidden
                        || i.picture.as_ref().is_some_and(|p| {
                            p.turn != 0.
                                || p.crop != [0.; 4]
                                || p.flip != (false, false)
                                || p.opacity != 1.
                                || p.svg.is_some()
                        }))
            })
    }

    /// Whether the file has pictures, charts or shapes that could not be read,
    /// so saving leaves them out.
    pub fn loses_drawings(&self) -> bool {
        self.lost_drawings
    }

    /// Whether some drawing content could not be displayed in full.
    pub fn has_undrawn(&self) -> bool {
        self.undrawn
    }

    pub fn local_names(&self) -> &BTreeMap<String, String> {
        &self.local_names
    }

    /// Effective column width in logical pixels (0 if hidden, never below
    /// [`MIN_CELL_SIZE_PX`] when visible).
    pub fn col_width_px(&self, col: u32) -> f32 {
        match self.columns.get(&col) {
            Some(spec) if spec.hidden => 0.0,
            Some(spec) => visible_size_px(spec.width_px, self.default_col_width_px),
            None => visible_size_px(None, self.default_col_width_px),
        }
    }

    /// Effective row height in logical pixels (0 if hidden, never below
    /// [`MIN_CELL_SIZE_PX`] when visible).
    pub fn row_height_px(&self, row: u32) -> f32 {
        if self.is_row_in_hidden_range(row) {
            return 0.0;
        }
        match self.rows.get(&row) {
            Some(spec) if spec.hidden => 0.0,
            Some(spec) => visible_size_px(spec.height_px, self.default_row_height_px),
            None => visible_size_px(None, self.default_row_height_px),
        }
    }

    /// The cells that a formula fills with its result, if this cell is one of them.
    pub fn filled_by(&self, row: u32, col: u32) -> Option<MergedRange> {
        self.get_cell(row, col)?;
        let mut before = (self.cells.busy().rev()).skip_while(|(place, _)| place.0 > row);
        before.find_map(|(_, cell)| {
            let range = cell.array_range.filter(|_| cell.spill.is_some())?;
            let one = (range.start_row, range.start_col) == (range.end_row, range.end_col);
            (range.contains(row, col) && !one).then_some(range)
        })
    }

    /// Whether the editor must suppress this formula and expose only its result.
    pub fn hides_formula(&self, wb: &Workbook, cell: &Cell) -> bool {
        self.protected && cell.formula.is_some() && wb.style(cell.style_id).hidden_formula
    }

    /// The style that an empty cell has from its row, or else from its column.
    pub fn empty_style(&self, row: u32, col: u32) -> Option<usize> {
        let row = self.rows.get(&row).and_then(|spec| spec.default_style_id);
        row.or_else(|| {
            let spec = self.columns.get(&col);
            spec.and_then(|spec| spec.default_style_id)
        })
        .filter(|&id| id != 0)
    }

    pub fn is_col_hidden(&self, col: u32) -> bool {
        self.columns.get(&col).map(|s| s.hidden).unwrap_or(false)
    }

    fn is_row_in_hidden_range(&self, row: u32) -> bool {
        self.hidden_row_ranges
            .iter()
            .any(|&(s, e)| row >= s && row <= e)
    }

    /// Whether the filter dialog can clear or reapply saved criteria.
    pub fn has_filter(&self) -> bool {
        self.auto_filter.is_some() || self.table_filter_active
    }

    /// Normal rectangular selections include manually hidden rows. With an
    /// active filter only visible records participate in selection commands.
    pub fn filtered_out(&self, row: u32) -> bool {
        self.skip_row(row, self.has_filter())
    }

    /// Both selection commands and SUBTOTAL exclude rows hidden by criteria.
    /// SUBTOTAL 1–11 includes manually hidden rows, 101–111 excludes them.
    pub(crate) fn skip_row(&self, row: u32, ignore_manual: bool) -> bool {
        if ignore_manual {
            return self.is_row_hidden(row);
        }
        self.filter_hidden_rows.contains(&row)
    }

    pub fn is_row_hidden(&self, row: u32) -> bool {
        self.is_row_in_hidden_range(row) || self.rows.get(&row).map(|s| s.hidden).unwrap_or(false)
    }

    /// Returns the merged range containing `(row, col)`, if any.
    pub fn merged_range_at(&self, row: u32, col: u32) -> Option<MergedRange> {
        self.merged_cells
            .iter()
            .copied()
            .find(|m| m.contains(row, col))
    }

    /// Returns the worksheet [`Table`] containing `(row, col)`, if any.
    pub fn table_at(&self, row: u32, col: u32) -> Option<&Table> {
        self.tables.iter().find(|t| t.range.contains(row, col))
    }

    /// Returns the worksheet [`Table`] with the given `id`, if any.
    pub fn table_by_id(&self, id: u32) -> Option<&Table> {
        self.tables.iter().find(|t| t.id == id)
    }

    /// Returns the worksheet [`Table`] matching `name` or `display_name` (case-insensitive).
    pub fn table_by_name(&self, name: &str) -> Option<&Table> {
        let lower = name.to_lowercase();
        self.tables
            .iter()
            .find(|t| t.name.to_lowercase() == lower || t.display_name.to_lowercase() == lower)
    }

    /// Formats a cell's display text using its style number format and workbook settings, with
    /// the signs that a file has. `Workbook::format_cell_value` has those of the region.
    pub fn formatted_cell_text(&self, row: u32, col: u32, wb: &Workbook) -> String {
        let Some(cell) = self.get_cell(row, col) else {
            return String::new();
        };
        let code = wb.format_code_for(cell.style_id);
        numfmt::format_value(&cell.value, code, wb.date_1904).text
    }

    /// Exports an inclusive cell range as TSV with explicit truncation reporting.
    #[expect(clippy::too_many_arguments, reason = "stable viewer clipboard API")]
    pub fn range_to_tsv_ex(
        &self,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
        wb: &Workbook,
        max_cells: usize,
        max_bytes: usize,
    ) -> TsvExport {
        let rows = r1.min(r2)..=r1.max(r2);
        let cols = c1.min(c2)..=c1.max(c2);
        self.areas_to_tsv(&[rows], &[cols], wb, max_cells, max_bytes)
    }

    /// The same for the cells of all these rows and columns, one after the other.
    pub fn areas_to_tsv(
        &self,
        rows: &[std::ops::RangeInclusive<u32>],
        cols: &[std::ops::RangeInclusive<u32>],
        wb: &Workbook,
        max_cells: usize,
        max_bytes: usize,
    ) -> TsvExport {
        let mut out = String::new();
        let mut exported_cells = 0usize;
        let mut truncated = false;
        let mut rows_exported = 0usize;
        let mut cols_exported = 0usize;

        'outer: for r in rows.iter().cloned().flatten() {
            if self.filtered_out(r) {
                continue;
            }
            let mut row_cols = 0usize;
            if rows_exported > 0 {
                out.push('\n');
            }
            for c in cols.iter().cloned().flatten() {
                if exported_cells >= max_cells || out.len() >= max_bytes {
                    truncated = true;
                    break 'outer;
                }
                if row_cols > 0 {
                    out.push('\t');
                }
                let text = self.get_cell(r, c).map_or_else(String::new, |cell| {
                    wb.format_cell_value(&cell.value, cell.style_id)
                });
                if text.contains('\t') || text.contains('\n') || text.contains('\r') {
                    out.push('"');
                    for ch in text.chars() {
                        if ch == '"' {
                            out.push_str("\"\"");
                        } else {
                            out.push(ch);
                        }
                    }
                    out.push('"');
                } else {
                    out.push_str(&text);
                }
                exported_cells += 1;
                row_cols += 1;
            }
            rows_exported += 1;
            cols_exported = cols_exported.max(row_cols);
        }

        TsvExport {
            text: out,
            truncated,
            rows_exported,
            cols_exported,
        }
    }

    /// Exports an inclusive cell range as TSV (tab-separated values) for clipboard copy.
    /// Allows up to 250,000 cells / 16 MiB so wide selections (e.g. 258+ columns) are preserved.
    pub fn range_to_tsv(&self, r1: u32, c1: u32, r2: u32, c2: u32, wb: &Workbook) -> String {
        self.range_to_tsv_ex(r1, c1, r2, c2, wb, 250_000, 16 * 1024 * 1024)
            .text
    }

    /// Case-insensitive substring search across formatted values and formulas.
    pub fn find_cells(&self, query: &str, wb: &Workbook) -> Vec<(u32, u32)> {
        let mut matcher = FindMatcher::new(query);
        let mut hits = Vec::new();
        if matcher.is_empty() {
            return hits;
        }
        for (&(r, c), cell) in self.cells.scan() {
            if !self.filtered_out(r)
                && matcher.matches_visible(&cell, wb, self.hides_formula(wb, &cell))
            {
                hits.push((r, c));
            }
        }
        hits
    }

    /// Incremental find: scans up to `batch_limit` cells starting after `cursor`,
    /// returning `(new_matches, next_cursor_or_none_if_done)`.
    pub fn find_cells_batch(
        &self,
        query: &str,
        wb: &Workbook,
        after_cursor: Option<(u32, u32)>,
        batch_limit: usize,
    ) -> FindBatch {
        let mut matcher = FindMatcher::new(query);
        self.find_cells_batch_with(&mut matcher, wb, after_cursor, batch_limit)
    }

    /// Like [`Sheet::find_cells_batch`], but reuses `matcher` (and its memo of
    /// already-inspected shared strings) across the batches of one scan.
    pub fn find_cells_batch_with(
        &self,
        matcher: &mut FindMatcher,
        wb: &Workbook,
        after_cursor: Option<(u32, u32)>,
        batch_limit: usize,
    ) -> FindBatch {
        if matcher.is_empty() || batch_limit == 0 {
            return (Vec::new(), None);
        }
        let mut hits = Vec::new();
        let mut scanned = 0usize;

        let range_iter = match after_cursor {
            Some((r, c)) => {
                let start = if c == u32::MAX {
                    (r.saturating_add(1), 0)
                } else {
                    (r, c + 1)
                };
                self.cells.scan_range(start..)
            }
            None => self.cells.scan(),
        };

        for (&(r, c), cell) in range_iter {
            if !self.filtered_out(r)
                && matcher.matches_visible(&cell, wb, self.hides_formula(wb, &cell))
            {
                hits.push((r, c));
            }
            scanned += 1;
            if scanned >= batch_limit {
                return (hits, Some((r, c)));
            }
        }
        (hits, None)
    }

    /// Logical extent (number of rows) to expose for scrolling (overflow-safe).
    pub fn extent_rows(&self) -> u32 {
        let mut max_r = self.max_row;
        for at in self.sparklines.iter().flat_map(|g| g.items.keys()) {
            max_r = max_r.max(at.0);
        }
        for m in &self.merged_cells {
            max_r = max_r.max(m.end_row);
        }
        for img in &self.images {
            max_r = max_r.max(img.anchor.to_row);
        }
        for ch in &self.charts {
            max_r = max_r.max(ch.anchor.to_row);
        }
        for tbl in &self.tables {
            max_r = max_r.max(tbl.range.end_row);
        }
        max_r.saturating_add(1).clamp(50, MAX_EXCEL_ROWS)
    }

    /// Logical extent (number of columns) to expose for scrolling (overflow-safe).
    pub fn extent_cols(&self) -> u32 {
        let mut max_c = self.max_col;
        for at in self.sparklines.iter().flat_map(|g| g.items.keys()) {
            max_c = max_c.max(at.1);
        }
        for m in &self.merged_cells {
            max_c = max_c.max(m.end_col);
        }
        for img in &self.images {
            max_c = max_c.max(img.anchor.to_col);
        }
        for ch in &self.charts {
            max_c = max_c.max(ch.anchor.to_col);
        }
        for tbl in &self.tables {
            max_c = max_c.max(tbl.range.end_col);
        }
        max_c.saturating_add(1).clamp(26, MAX_EXCEL_COLS)
    }
}

/// Complete in-memory spreadsheet workbook.
#[derive(Debug, Clone)]
pub struct Workbook {
    pub calculation: crate::calculation::Calculation,
    pub needs_calculation: bool,
    pub circular_path: Vec<(usize, u32, u32)>,
    pub title: String,
    pub source_format: SourceFormat,
    pub date_1904: bool,
    pub(crate) workbook_protection: Option<Vec<(String, String)>>,
    /// The password for the structure of an OpenDocument file, as its attributes have it.
    pub(crate) ods_keys: Vec<(String, String)>,
    pub(crate) structure_locked: bool,
    pub sheets: Vec<Sheet>,
    pub styles: Vec<CellStyle>,
    /// Differential formatting records (`<dxfs>` from `xl/styles.xml`).
    pub dxfs: Vec<CellStyle>,
    /// Differential formatting records with explicit attribute presence and inside borders.
    pub dxf_styles: Vec<DxfStyle>,
    /// Custom `<tableStyle>` definitions from `xl/styles.xml`.
    pub custom_table_styles: Vec<TableStyleDef>,
    /// Workbook-level `defaultTableStyle` attribute from `xl/styles.xml`.
    pub default_table_style: Option<String>,
    pub number_formats: HashMap<u32, Arc<str>>,
    pub(crate) cell_pictures: Arc<crate::picture::CellPictures>,
    pub theme_colors: Vec<Color>,
    pub named_styles: Vec<crate::styles::Named>,
    pub theme_pair: usize,
    pub(crate) theme_changed: bool,
    pub(crate) names_changed: bool,
    pub(crate) custom_views: Vec<crate::custom_view::CustomView>,
    /// Somebody made, changed or deleted a named view.
    pub(crate) views_changed: bool,
    /// The opened file has named views, also if none of them could be read.
    pub(crate) had_views: bool,
    /// The names of the slicers that the opened file has and this program knows, and whether
    /// each one is a timeline.
    pub(crate) read_slicers: Vec<(bool, String)>,
    /// Whether it has others too.
    pub(crate) unread_slicers: bool,
    /// The people that the opened file knows, for conversations about cells.
    pub(crate) people: Arc<[crate::CommentPerson]>,
    /// Whether the opened file has scripts of queries.
    pub(crate) has_scripts: bool,
    pub(crate) theme_xml: Option<Arc<str>>,
    pub indexed_colors: Vec<Color>,
    pub defined_names: HashMap<String, String>,
    /// Extra XLSX attributes by original spelling, including the comment.
    pub(crate) name_attributes: BTreeMap<String, BTreeMap<String, String>>,
    /// Those of the workbook's names that the file keeps out of lists, in small letters.
    pub(crate) hidden_names: std::collections::HashSet<String>,
    pub(crate) properties: Vec<(&'static str, String)>,
    pub(crate) links: Vec<Arc<crate::external::Link>>,
    pub connections: BTreeMap<u32, crate::edit::queries::Connection>,
    pub external_references: Vec<ExternalReference>,
    pub ignored_active_parts: Vec<String>,
    pub truncation_warnings: Vec<String>,
    pub omitted_names: bool,
    /// What the file had outside its sheets that saving leaves out.
    pub(crate) unkept: crate::losses::Unkept,
    pub(crate) readings: Arc<crate::keep::Readings>,
    /// The opened file, which a save starts from.
    pub(crate) source: Option<Arc<crate::keep::Source>>,
    pub(crate) ods_package: Option<Arc<[u8]>>,
    /// Functions of its macros that must not be taken for those of Excel.
    pub(crate) own_functions: crate::formula::excel_names::OwnFunctions,
    /// Where cells and sheets went since the file was opened, so that a save can bring
    /// along what the model does not hold.
    pub(crate) steps: Vec<Arc<crate::keep::Step>>,
    /// Set while an edit rewrites drawings, for the check that they still fit.
    pub(crate) drawing_change: DrawingChange,
    /// Which state the references to cells and sheets are in, and those to tables.
    /// Undo brings back the state from before.
    pub(crate) references: (u64, u64),
    /// The cells whose result may be out of date, which a save writes down.
    pub(crate) old_results: crate::formula::OldResults,
    /// How numbers and dates are typed on this computer. It is not in the file.
    pub region: crate::typing::Region,
    /// How large the workbook may become, and the file that a save makes of it.
    pub(crate) limits: Arc<SecurityLimits>,
    /// Its formulas that were read, so that nobody reads them again for each edit.
    pub(crate) formulas: crate::formula::known::KnownFormulas,
}

/// A number for a new state of references that no other state has.
pub(crate) fn new_reference_state() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Workbook {
    /// The cells whose result may be out of date, with the reason for each.
    pub fn old_results(&self) -> &crate::formula::OldResults {
        &self.old_results
    }

    /// Take out all hidden sheets, for a window that only shows the others. The cells whose result
    /// may be out of date stay with their sheets, which have other numbers then.
    pub fn remove_hidden_sheets(&mut self) {
        use crate::formula::OldResult;
        let mut left = 0..;
        let places: Vec<Option<usize>> = (self.sheets.iter())
            .map(|sheet| sheet.is_visible().then(|| left.next()).flatten())
            .collect();
        if !places.contains(&None) {
            return;
        }
        self.sheets.retain(Sheet::is_visible);
        let place = |&(sheet, row, col): &(usize, u32, u32)| {
            Some((places.get(sheet).copied().flatten()?, row, col))
        };
        let old = self.old_results.iter().filter_map(|(at, why)| {
            let why = match why {
                // The cell that it reads can be on a sheet that is gone.
                OldResult::Reads(read) => place(read).map_or(OldResult::Formula, OldResult::Reads),
                // And so can the name that it does not find, as in `Secret!Rate` or in one of
                // several sheets. Only a sheet that is left may be named.
                OldResult::Name(name)
                    if (name.rsplit_once('!'))
                        .is_some_and(|(on, _)| self.sheet_index_by_name(on).is_none()) =>
                {
                    OldResult::Formula
                }
                why => why.clone(),
            };
            Some((place(at)?, why))
        });
        self.old_results = Arc::new(old.collect());
    }

    /// Read a formula of this workbook.
    pub(crate) fn parse_formula(
        &self,
        formula: &str,
        max_depth: usize,
    ) -> crate::error::Result<crate::formula::Expr> {
        let formula = self.own_functions.marked(formula);
        self.formulas.parse(&formula, max_depth)
    }

    /// Whether this is a whole formula that is typed here, such as `=SUM(A1)`, and not the
    /// start of one or something that Jadawel does not know.
    pub fn reads_as_formula(&self, typed: &str) -> bool {
        let depth = crate::formula::EvalLimits::default().max_depth;
        let formula = typed.strip_prefix('=').map(str::trim);
        let formula = formula.and_then(|formula| self.region.typed_formula(formula).ok());
        formula.is_some_and(|formula| {
            crate::formula::point::is_closed(&formula)
                && self.parse_formula(&formula, depth).is_ok()
        })
    }

    /// A formula of this workbook as it is typed in the region of this computer.
    pub fn typed_formula<'a>(&self, formula: &'a str) -> std::borrow::Cow<'a, str> {
        self.region.formula(self.shown_formula(formula))
    }

    /// A formula of this workbook with the names of the functions as people know them.
    pub fn shown_formula<'a>(&self, formula: &'a str) -> std::borrow::Cow<'a, str> {
        crate::formula::excel_names::shown(formula, &self.own_functions)
    }

    // Unqualified references in a local name resolve on its owning sheet.
    pub(crate) fn resolve_name(&self, sheet: usize, name: &str) -> Option<(usize, &str)> {
        let (sheet, name) = match name.rsplit_once('!') {
            Some((on, key)) => (self.sheet_index_by_name(on)?, key),
            None => (sheet, name),
        };
        let lower = name.to_lowercase();
        if let Some(on) = self.sheets.get(sheet) {
            let names = &on.local_names;
            if let Some(value) = names.get(name).or_else(|| {
                names
                    .iter()
                    .find(|(k, _)| k.to_lowercase() == lower)
                    .map(|(_, v)| v)
            }) {
                return Some((sheet, value));
            }
        }
        let names = &self.defined_names;
        names
            .get(name)
            .or_else(|| {
                names
                    .iter()
                    .find(|(k, _)| k.to_lowercase() == lower)
                    .map(|(_, v)| v)
            })
            .map(|v| (0, v.as_str()))
    }

    pub fn new(title: impl Into<String>, source_format: SourceFormat) -> Self {
        Self {
            title: title.into(),
            source_format,
            date_1904: false,
            calculation: Default::default(),
            needs_calculation: false,
            circular_path: Vec::new(),
            workbook_protection: None,
            ods_keys: Vec::new(),
            structure_locked: false,
            sheets: Vec::new(),
            styles: vec![CellStyle::default()],
            dxfs: Vec::new(),
            dxf_styles: Vec::new(),
            custom_table_styles: Vec::new(),
            default_table_style: None,
            number_formats: HashMap::new(),
            cell_pictures: Default::default(),
            theme_colors: default_theme_colors(),
            named_styles: Vec::new(),
            theme_pair: 0,
            theme_changed: false,
            names_changed: false,
            custom_views: Vec::new(),
            views_changed: false,
            had_views: false,
            read_slicers: Vec::new(),
            unread_slicers: false,
            people: Arc::default(),
            has_scripts: false,
            theme_xml: None,
            indexed_colors: default_indexed_colors(),
            defined_names: HashMap::new(),
            name_attributes: Default::default(),
            hidden_names: Default::default(),
            properties: Vec::new(),
            links: Vec::new(),
            connections: BTreeMap::new(),
            external_references: Vec::new(),
            ignored_active_parts: Vec::new(),
            truncation_warnings: Vec::new(),
            omitted_names: false,
            unkept: Default::default(),
            readings: Arc::default(),
            source: None,
            ods_package: None,
            own_functions: Default::default(),
            steps: Vec::new(),
            drawing_change: DrawingChange::None,
            references: (0, 0),
            old_results: Default::default(),
            region: Default::default(),
            limits: Arc::default(),
            formulas: Default::default(),
        }
    }

    /// How large the workbook may become while it is edited.
    pub fn limits(&self) -> &SecurityLimits {
        &self.limits
    }

    /// Take back the room of cells that were read or changed one by one. A small workbook
    /// does not need this.
    pub(crate) fn pack_cells(&mut self) {
        let cells: usize = self.sheets.iter().map(|sheet| sheet.cells.len()).sum();
        if cells >= PACKED_FROM {
            self.sheets.iter_mut().for_each(|sheet| sheet.cells.pack());
        }
    }

    /// The most cells that an edit may leave in the workbook.
    pub(crate) fn max_cells(&self) -> usize {
        self.limits.max_materialized_cells
    }

    pub(crate) fn record(&mut self, step: crate::keep::Step) {
        let sheets = || self.sheets.iter();
        let own =
            || sheets().flat_map(|sheet| [&sheet.rules, &sheet.entry_rules].into_iter().flatten());
        if self.source.is_some() || own().next().is_some() {
            // Rules that somebody changed, and copies, only follow the steps since then.
            let count = self.steps.len();
            let mut copies = self.sheets.iter().filter_map(|sheet| sheet.copied.as_ref());
            let is_apart = own().any(|rules| rules.starts_at(count))
                || copies.any(|copy| copy.starts_at(count));
            let last = self.steps.last().filter(|_| !is_apart);
            match last.and_then(|last| last.merged(&step)) {
                Some(both) => *self.steps.last_mut().expect("there is one") = Arc::new(both),
                None => self.steps.push(Arc::new(step)),
            }
        }
    }

    /// Forget the opened file, so that a save writes only what Jadawel understands.
    #[doc(hidden)]
    pub fn forget_source(&mut self) {
        if self.source.is_some() {
            crate::keep::adopt_comments(self);
        }
        self.source = None;
        self.ods_package = None;
        self.steps.clear();
    }

    /// Whether saving can carry over parts of the opened OpenDocument file.
    pub fn has_ods_package(&self) -> bool {
        self.ods_package.is_some()
    }

    pub fn style(&self, style_id: usize) -> &CellStyle {
        self.styles.get(style_id).unwrap_or(&self.styles[0])
    }

    pub fn add_style(&mut self, style: CellStyle) -> usize {
        let id = self.styles.len();
        self.styles.push(style);
        id
    }

    /// Excel number format code that applies to `style_id`, if any.
    pub fn format_code_for(&self, style_id: usize) -> Option<&str> {
        let style = self.style(style_id);
        style
            .num_fmt_code
            .as_deref()
            .or_else(|| {
                self.number_formats
                    .get(&style.num_fmt_id)
                    .map(AsRef::as_ref)
            })
            .or_else(|| numfmt::builtin_format_code(style.num_fmt_id))
    }

    /// `true` when text cells with `style_id` are displayed unchanged, i.e. the number
    /// format has no `@` text section that could add literals around the text.
    pub fn text_passes_through_format(&self, style_id: usize) -> bool {
        match self.format_code_for(style_id) {
            Some(code) => !code.contains('@'),
            None => true,
        }
    }

    /// The same for another format code.
    pub fn format_with_code(&self, value: &CellValue, code: &str) -> numfmt::FormattedCell {
        numfmt::format_value_with(value, Some(code), self.date_1904, self.region.signs())
    }

    /// Formats a `CellValue` using the style's Excel number format code, with the signs of
    /// the region.
    pub fn format_cell_value(&self, value: &CellValue, style_id: usize) -> String {
        let code = self.format_code_for(style_id);
        numfmt::format_value_with(value, code, self.date_1904, self.region.signs()).text
    }

    /// Formats a `CellValue` and also returns any optional color override from
    /// the number format code (e.g. `[Red]`).
    pub fn format_cell_styled(&self, value: &CellValue, style_id: usize) -> numfmt::FormattedCell {
        let code = self.format_code_for(style_id);
        numfmt::format_value_with(value, code, self.date_1904, self.region.signs())
    }

    pub fn sheet_index_by_name(&self, name: &str) -> Option<usize> {
        let target = name.to_lowercase();
        self.sheets
            .iter()
            .position(|s| s.name.to_lowercase() == target)
    }

    /// Resolves a table style by name: checks workbook custom `<tableStyles>` first,
    /// then falls back to Excel's built-in `TableStyleLight/Medium/Dark` styles resolved
    /// against [`Workbook::theme_colors`].
    pub fn resolve_table_style(&self, style_id: &str) -> Option<TableStyleDef> {
        let lower = style_id.trim().to_lowercase();
        if let Some(custom) = self
            .custom_table_styles
            .iter()
            .find(|ts| ts.name.to_lowercase() == lower)
        {
            return Some(custom.clone());
        }
        table::resolve_builtin_excel_table_style(style_id, &self.theme_colors)
    }

    /// Computes the final visual [`CellStyle`] for `(row, col)` on `sheet`:
    /// applies layered table style rules when inside a table, with direct cell
    /// formatting always taking precedence over table styling.
    pub fn effective_cell_style(&self, sheet: &Sheet, row: u32, col: u32) -> CellStyle {
        table::effective_cell_style(self, sheet, row, col)
    }

    /// Returns the next positive table ID not currently used on any sheet.
    pub fn next_table_id(&self) -> u32 {
        self.sheets
            .iter()
            .flat_map(|s| s.tables.iter().map(|t| t.id))
            .max()
            .unwrap_or(0)
            .saturating_add(1)
            .max(1)
    }

    /// Returns a unique table name (`Table1`, `Table2`, ...) across all sheets and defined names.
    pub fn next_table_name(&self) -> String {
        let mut n = 1u32;
        loop {
            let candidate = format!("Table{n}");
            if !self.table_name_in_use(&candidate, None) {
                return candidate;
            }
            n = n.saturating_add(1);
        }
    }

    /// Returns `true` if `name` is already used (case-insensitively) by a table
    /// (excluding `skip_table_id`) or a workbook defined name.
    pub fn table_name_in_use(&self, name: &str, skip_table_id: Option<u32>) -> bool {
        let lower = name.to_lowercase();
        if self.defined_names.keys().any(|k| k.to_lowercase() == lower) {
            return true;
        }
        self.sheets.iter().any(|s| {
            s.local_names.keys().any(|k| k.to_lowercase() == lower)
                || s.tables.iter().any(|t| {
                    skip_table_id != Some(t.id)
                        && (t.name.to_lowercase() == lower
                            || t.display_name.to_lowercase() == lower)
                })
        })
    }
}

/// Converts a 0-based column index to Excel column letters (`0 -> "A"`, `26 -> "AA"`).
pub fn col_index_to_name(mut col: u32) -> String {
    let mut chars = Vec::new();
    loop {
        let rem = (col % 26) as u8;
        chars.push((b'A' + rem) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

/// Parses Excel column letters (`"A"` -> `0`, `"Z"` -> `25`, `"AA"` -> `26`).
pub fn col_name_to_index(name: &str) -> Option<u32> {
    if name.is_empty() || name.len() > 4 {
        return None;
    }
    let mut acc: u32 = 0;
    for b in name.bytes() {
        if !b.is_ascii_alphabetic() {
            return None;
        }
        let digit = (b.to_ascii_uppercase() - b'A') as u32 + 1;
        acc = acc.checked_mul(26)?.checked_add(digit)?;
    }
    acc.checked_sub(1)
}

/// Parses an A1-style cell reference (`"B4"`, `"$C$12"`) into 0-based `(row, col)`.
pub fn parse_cell_ref(s: &str) -> Option<(u32, u32)> {
    let trimmed = s.trim();
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    if bytes.get(i) == Some(&b'$') {
        i += 1;
    }
    let col_start = i;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        i += 1;
    }
    let col_str = &trimmed[col_start..i];
    if col_str.is_empty() {
        return None;
    }
    if bytes.get(i) == Some(&b'$') {
        i += 1;
    }
    let row_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i != bytes.len() || row_start == i {
        return None;
    }
    let col = col_name_to_index(col_str)?;
    let row_1based: u32 = trimmed[row_start..i].parse().ok()?;
    if row_1based == 0 || row_1based > MAX_EXCEL_ROWS || col >= MAX_EXCEL_COLS {
        return None;
    }
    Some((row_1based - 1, col))
}

/// Formats 0-based `(row, col)` as an A1 cell reference (`(0, 0) -> "A1"`).
pub fn format_cell_ref(row: u32, col: u32) -> String {
    format!("{}{}", col_index_to_name(col), row.saturating_add(1))
}

/// Parses an A1 range (`"A1:C3"` or single cell `"B2"`) into a [`MergedRange`].
pub fn parse_range_ref(s: &str) -> Option<MergedRange> {
    if let Some((a, b)) = s.split_once(':') {
        let (r1, c1) = parse_cell_ref(a)?;
        let (r2, c2) = parse_cell_ref(b)?;
        Some(MergedRange::clamped(
            r1.min(r2),
            c1.min(c2),
            r1.max(r2),
            c1.max(c2),
        ))
    } else {
        let (r, c) = parse_cell_ref(s)?;
        Some(MergedRange::clamped(r, c, r, c))
    }
}
