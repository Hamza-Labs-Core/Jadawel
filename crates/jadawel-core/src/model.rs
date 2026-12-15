use std::collections::{BTreeMap, HashMap};
use std::fmt;

use crate::numfmt;

/// Default Excel column width in logical pixels (~8.43 characters ≈ 76px).
pub const DEFAULT_COL_WIDTH_PX: f32 = 84.0;
/// Default Excel row height in logical pixels (15pt = 20px, slightly roomy for Arabic).
pub const DEFAULT_ROW_HEIGHT_PX: f32 = 24.0;
/// Maximum logical Excel row count (1,048,576).
pub const MAX_EXCEL_ROWS: u32 = 1_048_576;
/// Maximum logical Excel column count (16,384 = XFD).
pub const MAX_EXCEL_COLS: u32 = 16_384;

/// Source format detected or requested when loading a workbook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceFormat {
    Xlsx,
    Ods,
    Csv,
    Tsv,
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

    /// Applies an OOXML tint factor in `[-1.0, 1.0]` (negative darkens, positive lightens).
    pub fn with_tint(self, tint: f64) -> Self {
        let t = tint.clamp(-1.0, 1.0);
        let apply = |c: u8| -> u8 {
            let cf = c as f64;
            let v = if t < 0.0 {
                cf * (1.0 + t)
            } else {
                cf * (1.0 - t) + 255.0 * t
            };
            v.round().clamp(0.0, 255.0) as u8
        };
        Self::rgba(apply(self.r), apply(self.g), apply(self.b), self.a)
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

/// Font styling for a cell or rich-text run.
#[derive(Debug, Clone, PartialEq)]
pub struct FontStyle {
    pub family: String,
    pub size_pt: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub color: Option<Color>,
}

impl Default for FontStyle {
    fn default() -> Self {
        Self {
            family: "Carlito".to_string(),
            size_pt: 11.0,
            bold: false,
            italic: false,
            underline: false,
            strikethrough: false,
            color: None,
        }
    }
}

/// Background fill style.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FillStyle {
    pub background: Option<Color>,
}

/// Line weight / dash pattern for a cell border edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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
}

impl BorderLineStyle {
    pub fn width_px(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Hair => 0.75,
            Self::Thin | Self::Dashed | Self::Dotted => 1.0,
            Self::Medium => 2.0,
            Self::Thick | Self::Double => 3.0,
        }
    }
}

/// Single border edge specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BorderEdge {
    pub style: BorderLineStyle,
    pub color: Option<Color>,
}

/// Four-sided cell border definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Borders {
    pub left: BorderEdge,
    pub right: BorderEdge,
    pub top: BorderEdge,
    pub bottom: BorderEdge,
}

/// Horizontal text alignment within a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HorizontalAlign {
    #[default]
    General,
    Left,
    Center,
    Right,
    Justify,
    Fill,
}

/// Vertical text alignment within a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VerticalAlign {
    Top,
    Center,
    #[default]
    Bottom,
}

/// Text alignment, wrapping, and rotation for a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Alignment {
    pub horizontal: HorizontalAlign,
    pub vertical: VerticalAlign,
    pub wrap_text: bool,
    /// Rotation angle in degrees (`-90..=90`, or `255` for vertical stack).
    pub text_rotation: i16,
    /// Explicit reading order from OOXML (`0` = context, `1` = LTR, `2` = RTL).
    pub reading_order: u8,
    pub indent: u8,
}

/// Complete resolved cell style record.
#[derive(Debug, Clone, PartialEq)]
pub struct CellStyle {
    pub font: FontStyle,
    pub fill: FillStyle,
    pub borders: Borders,
    pub alignment: Alignment,
    pub num_fmt_id: u32,
    pub num_fmt_code: Option<String>,
}

impl Default for CellStyle {
    fn default() -> Self {
        Self {
            font: FontStyle::default(),
            fill: FillStyle::default(),
            borders: Borders::default(),
            alignment: Alignment::default(),
            num_fmt_id: 0,
            num_fmt_code: None,
        }
    }
}

/// A styled segment inside a rich-text cell.
#[derive(Debug, Clone, PartialEq)]
pub struct RichTextRun {
    pub text: String,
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
        }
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
#[derive(Debug, Clone, PartialEq, Default)]
pub enum CellValue {
    #[default]
    Empty,
    Number(f64),
    Text(String),
    RichText(Vec<RichTextRun>),
    Bool(bool),
    Error(CellError),
}

impl CellValue {
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    /// Plain unformatted string representation of the value.
    pub fn to_plain_string(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Number(n) => numfmt::format_general_number(*n),
            Self::Text(s) => s.clone(),
            Self::RichText(runs) => runs.iter().map(|r| r.text.as_str()).collect(),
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
    pub target: String,
    pub display: Option<String>,
    pub tooltip: Option<String>,
    pub is_external: bool,
}

/// A single sparse cell in a worksheet.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cell {
    pub value: CellValue,
    /// Formula text without leading `=` (e.g., `"SUM(A1:A10)"`).
    pub formula: Option<String>,
    /// Index into `Workbook::styles`.
    pub style_id: usize,
    pub hyperlink: Option<Hyperlink>,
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
    pub fn contains(&self, row: u32, col: u32) -> bool {
        row >= self.start_row
            && row <= self.end_row
            && col >= self.start_col
            && col <= self.end_col
    }

    pub fn is_anchor(&self, row: u32, col: u32) -> bool {
        row == self.start_row && col == self.start_col
    }
}

/// Column width / visibility override.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ColumnSpec {
    pub width_px: Option<f32>,
    pub hidden: bool,
    pub default_style_id: Option<usize>,
}

/// Row height / visibility override.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RowSpec {
    pub height_px: Option<f32>,
    pub hidden: bool,
    pub default_style_id: Option<usize>,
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
}

/// Placeholder for an embedded image in a worksheet.
#[derive(Debug, Clone, PartialEq)]
pub struct ImagePlaceholder {
    pub name: String,
    pub description: Option<String>,
    pub target_part: Option<String>,
    pub anchor: DrawingAnchor,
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
    #[default]
    Unknown,
}

impl ChartKind {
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
            Self::Unknown => "Chart",
        }
    }
}

/// A single data series inside a modeled chart.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChartSeries {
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
}

/// Inert representation of external workbook links, data connections, or web
/// queries found in a file. Never fetched or executed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalReference {
    pub kind: String,
    pub target: String,
}

/// A single worksheet inside a [`Workbook`].
///
/// Cells are stored sparsely in a `BTreeMap<(row, col), Cell>` so a sheet with
/// cells at row 1,000,000 uses O(populated cells) memory.
#[derive(Debug, Clone)]
pub struct Sheet {
    pub name: String,
    pub right_to_left: bool,
    pub show_gridlines: bool,
    pub tab_color: Option<Color>,
    pub cells: BTreeMap<(u32, u32), Cell>,
    pub merged_cells: Vec<MergedRange>,
    pub columns: BTreeMap<u32, ColumnSpec>,
    pub rows: BTreeMap<u32, RowSpec>,
    pub default_col_width_px: f32,
    pub default_row_height_px: f32,
    pub freeze_panes: FreezePanes,
    pub images: Vec<ImagePlaceholder>,
    pub charts: Vec<ChartModel>,
    /// Highest populated row index (0-based), used to size scroll extents.
    pub max_row: u32,
    /// Highest populated column index (0-based), used to size scroll extents.
    pub max_col: u32,
}

impl Sheet {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            right_to_left: false,
            show_gridlines: true,
            tab_color: None,
            cells: BTreeMap::new(),
            merged_cells: Vec::new(),
            columns: BTreeMap::new(),
            rows: BTreeMap::new(),
            default_col_width_px: DEFAULT_COL_WIDTH_PX,
            default_row_height_px: DEFAULT_ROW_HEIGHT_PX,
            freeze_panes: FreezePanes::default(),
            images: Vec::new(),
            charts: Vec::new(),
            max_row: 0,
            max_col: 0,
        }
    }

    /// Inserts or replaces a cell and updates `max_row` / `max_col`.
    pub fn set_cell(&mut self, row: u32, col: u32, cell: Cell) {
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

    /// Effective column width in logical pixels (0 if hidden).
    pub fn col_width_px(&self, col: u32) -> f32 {
        match self.columns.get(&col) {
            Some(spec) if spec.hidden => 0.0,
            Some(spec) => spec.width_px.unwrap_or(self.default_col_width_px).max(0.0),
            None => self.default_col_width_px,
        }
    }

    /// Effective row height in logical pixels (0 if hidden).
    pub fn row_height_px(&self, row: u32) -> f32 {
        match self.rows.get(&row) {
            Some(spec) if spec.hidden => 0.0,
            Some(spec) => spec.height_px.unwrap_or(self.default_row_height_px).max(0.0),
            None => self.default_row_height_px,
        }
    }

    pub fn is_col_hidden(&self, col: u32) -> bool {
        self.columns.get(&col).map(|s| s.hidden).unwrap_or(false)
    }

    pub fn is_row_hidden(&self, row: u32) -> bool {
        self.rows.get(&row).map(|s| s.hidden).unwrap_or(false)
    }

    /// Returns the merged range containing `(row, col)`, if any.
    pub fn merged_range_at(&self, row: u32, col: u32) -> Option<MergedRange> {
        self.merged_cells
            .iter()
            .copied()
            .find(|m| m.contains(row, col))
    }

    /// Formats a cell's display text using its style number format and workbook settings.
    pub fn formatted_cell_text(&self, row: u32, col: u32, wb: &Workbook) -> String {
        let Some(cell) = self.get_cell(row, col) else {
            return String::new();
        };
        wb.format_cell_value(&cell.value, cell.style_id)
    }

    /// Exports an inclusive cell range as TSV (tab-separated values) for clipboard copy.
    pub fn range_to_tsv(
        &self,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
        wb: &Workbook,
    ) -> String {
        let (r_min, r_max) = (r1.min(r2), r1.max(r2));
        let (c_min, c_max) = (c1.min(c2), c1.max(c2));
        // Bound TSV export to prevent accidental gigabyte allocation on huge selections.
        let r_end = r_max.min(r_min.saturating_add(10_000));
        let c_end = c_max.min(c_min.saturating_add(256));

        let mut out = String::new();
        for r in r_min..=r_end {
            if r > r_min {
                out.push('\n');
            }
            for c in c_min..=c_end {
                if c > c_min {
                    out.push('\t');
                }
                let text = self.formatted_cell_text(r, c, wb);
                // Replace internal tabs/newlines so TSV stays well-formed.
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
            }
        }
        out
    }

    /// Case-insensitive substring search across formatted values and formulas.
    pub fn find_cells(&self, query: &str, wb: &Workbook) -> Vec<(u32, u32)> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for (&(r, c), cell) in &self.cells {
            let display = wb.format_cell_value(&cell.value, cell.style_id).to_lowercase();
            let formula_hit = cell
                .formula
                .as_deref()
                .map(|f| f.to_lowercase().contains(&needle))
                .unwrap_or(false);
            if display.contains(&needle) || formula_hit {
                hits.push((r, c));
            }
        }
        hits
    }

    /// Logical extent (number of rows and columns) to expose for scrolling.
    pub fn extent_rows(&self) -> u32 {
        let mut max_r = self.max_row;
        for m in &self.merged_cells {
            max_r = max_r.max(m.end_row);
        }
        for img in &self.images {
            max_r = max_r.max(img.anchor.to_row);
        }
        for ch in &self.charts {
            max_r = max_r.max(ch.anchor.to_row);
        }
        (max_r + 1).max(50).min(MAX_EXCEL_ROWS)
    }

    pub fn extent_cols(&self) -> u32 {
        let mut max_c = self.max_col;
        for m in &self.merged_cells {
            max_c = max_c.max(m.end_col);
        }
        for img in &self.images {
            max_c = max_c.max(img.anchor.to_col);
        }
        for ch in &self.charts {
            max_c = max_c.max(ch.anchor.to_col);
        }
        (max_c + 1).max(26).min(MAX_EXCEL_COLS)
    }
}

/// Complete in-memory spreadsheet workbook.
#[derive(Debug, Clone)]
pub struct Workbook {
    pub title: String,
    pub source_format: SourceFormat,
    pub date_1904: bool,
    pub sheets: Vec<Sheet>,
    pub styles: Vec<CellStyle>,
    pub number_formats: HashMap<u32, String>,
    pub theme_colors: Vec<Color>,
    pub defined_names: HashMap<String, String>,
    pub external_references: Vec<ExternalReference>,
    pub ignored_active_parts: Vec<String>,
}

impl Workbook {
    pub fn new(title: impl Into<String>, source_format: SourceFormat) -> Self {
        Self {
            title: title.into(),
            source_format,
            date_1904: false,
            sheets: Vec::new(),
            styles: vec![CellStyle::default()],
            number_formats: HashMap::new(),
            theme_colors: default_theme_colors(),
            defined_names: HashMap::new(),
            external_references: Vec::new(),
            ignored_active_parts: Vec::new(),
        }
    }

    pub fn style(&self, style_id: usize) -> &CellStyle {
        self.styles
            .get(style_id)
            .unwrap_or(&self.styles[0])
    }

    pub fn add_style(&mut self, style: CellStyle) -> usize {
        let id = self.styles.len();
        self.styles.push(style);
        id
    }

    /// Formats a `CellValue` using the style's Excel number format code.
    pub fn format_cell_value(&self, value: &CellValue, style_id: usize) -> String {
        let style = self.style(style_id);
        let code = style
            .num_fmt_code
            .as_deref()
            .or_else(|| self.number_formats.get(&style.num_fmt_id).map(String::as_str))
            .or_else(|| numfmt::builtin_format_code(style.num_fmt_id));
        numfmt::format_value(value, code, self.date_1904).text
    }

    /// Formats a `CellValue` and also returns any optional color override from
    /// the number format code (e.g. `[Red]`).
    pub fn format_cell_styled(&self, value: &CellValue, style_id: usize) -> numfmt::FormattedCell {
        let style = self.style(style_id);
        let code = style
            .num_fmt_code
            .as_deref()
            .or_else(|| self.number_formats.get(&style.num_fmt_id).map(String::as_str))
            .or_else(|| numfmt::builtin_format_code(style.num_fmt_id));
        numfmt::format_value(value, code, self.date_1904)
    }

    pub fn sheet_index_by_name(&self, name: &str) -> Option<usize> {
        self.sheets
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(name))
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
    format!("{}{}", col_index_to_name(col), row + 1)
}

/// Parses an A1 range (`"A1:C3"` or single cell `"B2"`) into a [`MergedRange`].
pub fn parse_range_ref(s: &str) -> Option<MergedRange> {
    if let Some((a, b)) = s.split_once(':') {
        let (r1, c1) = parse_cell_ref(a)?;
        let (r2, c2) = parse_cell_ref(b)?;
        Some(MergedRange {
            start_row: r1.min(r2),
            start_col: c1.min(c2),
            end_row: r1.max(r2),
            end_col: c1.max(c2),
        })
    } else {
        let (r, c) = parse_cell_ref(s)?;
        Some(MergedRange {
            start_row: r,
            start_col: c,
            end_row: r,
            end_col: c,
        })
    }
}
