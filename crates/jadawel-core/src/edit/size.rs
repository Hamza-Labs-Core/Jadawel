// SPDX-License-Identifier: MPL-2.0
//! Row heights and column widths: exact, fitted to the content, and hidden.
use super::*;
use crate::layout::{icon_width, INDENT_PX, TEXT_PADDING_PX as PADDING_PX};
use crate::model::{Alignment, ColumnSpec, RowSpec, DEFAULT_ROW_HEIGHT_PX};
use crate::rules::Look;
use crate::text::{MetricTextMeasurer, TextMeasurer, TextStyleSpec};
use std::cmp::Reverse;
use std::ops::RangeInclusive;

/// Excel's tallest row, 409.5 points.
pub const MAX_ROW_HEIGHT_PX: f32 = 546.0;
/// Excel's widest column, 255 characters.
pub const MAX_COL_WIDTH_PX: f32 = 1790.0;
/// Shown when a command would leave nothing on the sheet to select.
pub const HIDE_ALL_MESSAGE: &str = "Keep at least one row and one column visible.";
/// Texts of one column that are measured, the longest first.
const MAX_MEASURED: usize = 4_000;
/// Numbers of the columns to fit that the formatting rules are asked about.
const MAX_RULED: usize = 20_000;

/// Everything that decides how wide a text is, so that equal ones are measured once.
#[derive(PartialEq, Eq, Hash)]
struct Sample {
    text: String,
    style_id: usize,
    is_header: bool,
    /// A number stays on one line.
    is_number: bool,
    /// Whether an icon of a rule is beside it.
    has_icon: bool,
}

pub(super) fn is_all_rows(rows: &RangeInclusive<u32>) -> bool {
    *rows.start() == 0 && *rows.end() >= MAX_EXCEL_ROWS - 1
}

pub(super) fn is_all_cols(cols: &RangeInclusive<u32>) -> bool {
    *cols.start() == 0 && *cols.end() >= MAX_EXCEL_COLS - 1
}

/// Whether nothing is visible from `at` up to `end`, which is not part of it.
fn all_hidden(sheet: &Sheet, mut at: u32, end: u32) -> bool {
    while at < end {
        let mut runs = sheet.hidden_row_ranges.iter();
        if let Some(&(_, last)) = runs.find(|&&(first, last)| (first..=last).contains(&at)) {
            at = last.saturating_add(1);
        } else if sheet.is_row_hidden(at) {
            at += 1;
        } else {
            return false;
        }
    }
    true
}

/// A selection starts and ends at visible cells. When only hidden rows are left out of a
/// whole column, or hidden columns out of a whole row, it is still a whole one.
pub(super) fn over_hidden_edges(sheet: &Sheet, mut range: MergedRange) -> MergedRange {
    let rows = all_hidden(sheet, 0, range.start_row)
        && all_hidden(sheet, range.end_row + 1, MAX_EXCEL_ROWS);
    let hidden = |mut cols: std::ops::Range<u32>| cols.all(|col| sheet.is_col_hidden(col));
    let cols = hidden(0..range.start_col) && hidden(range.end_col + 1..MAX_EXCEL_COLS);
    if rows {
        (range.start_row, range.end_row) = (0, MAX_EXCEL_ROWS - 1);
    }
    if cols {
        (range.start_col, range.end_col) = (0, MAX_EXCEL_COLS - 1);
    }
    range
}

fn whole_rows(sheet: &Sheet, rows: RangeInclusive<u32>) -> RangeInclusive<u32> {
    let range = MergedRange::clamped(*rows.start(), 0, *rows.end(), 0);
    let range = over_hidden_edges(sheet, range);
    range.start_row..=range.end_row
}

fn too_many_rows() -> JadawelError {
    JadawelError::SecurityLimit("styled range has too many rows".to_string())
}

fn is_rotated(alignment: &Alignment) -> bool {
    !matches!(alignment.text_rotation, 0 | 255)
}

/// Width and height of a turned box.
fn turned(degrees: i16, width: f32, height: f32) -> (f32, f32) {
    let angle = f32::from(degrees).to_radians();
    let (sin, cos) = (angle.sin().abs(), angle.cos().abs());
    (width * cos + height * sin, width * sin + height * cos)
}

/// Take rows out of the hidden runs, which are kept apart from the other rows.
fn show_runs(sheet: &mut Sheet, rows: &RangeInclusive<u32>) {
    let runs = std::mem::take(&mut sheet.hidden_row_ranges);
    for (start, end) in runs {
        if end < *rows.start() || start > *rows.end() {
            sheet.hidden_row_ranges.push((start, end));
            continue;
        }
        if start < *rows.start() {
            sheet.hidden_row_ranges.push((start, rows.start() - 1));
        }
        if end > *rows.end() {
            sheet.hidden_row_ranges.push((rows.end() + 1, end));
        }
    }
}

/// Merged cells, or those of array formulas, by row. A sheet can have many of them, and
/// each cell asks.
pub(super) struct Merges {
    /// Sorted by their first row, each with the last row that it or one before it reaches.
    by_row: Vec<(MergedRange, u32)>,
}

impl Merges {
    fn of(sheet: &Sheet) -> Self {
        Self::new(sheet.merged_cells.clone())
    }

    pub(super) fn new(mut merges: Vec<MergedRange>) -> Self {
        merges.sort_by_key(|m| m.start_row);
        let mut reach = 0;
        let by_row = merges
            .into_iter()
            .map(|m| {
                reach = reach.max(m.end_row);
                (m, reach)
            })
            .collect();
        Self { by_row }
    }

    pub(super) fn at(&self, row: u32, col: u32) -> Option<MergedRange> {
        let end = self.by_row.partition_point(|(m, _)| m.start_row <= row);
        self.by_row[..end]
            .iter()
            .rev()
            .take_while(|(_, reach)| *reach >= row)
            .map(|(m, _)| *m)
            .find(|m| m.contains(row, col))
    }
}

struct Fitter<'a> {
    wb: &'a Workbook,
    sheet: &'a Sheet,
    merges: Merges,
    measurer: &'a dyn TextMeasurer,
}

impl Fitter<'_> {
    /// How the text of a cell looks. The largest part of a rich text counts for all of it.
    fn spec(&self, cell: &Cell, style_id: usize, bold: bool, text: &str) -> TextStyleSpec {
        let font = &self.wb.style(style_id).font;
        let mut size = font.size_pt;
        let mut bold = bold || font.bold;
        if let CellValue::RichText(runs) = &cell.value {
            for run in runs.iter().filter_map(|run| run.font.as_ref()) {
                size = size.max(run.size_pt);
                bold |= run.bold;
            }
        }
        TextStyleSpec {
            font_family: font.family.to_string(),
            font_size_pt: size,
            bold,
            italic: font.italic,
            rtl: match self.wb.style(style_id).alignment.reading_order {
                1 => false,
                2 => true,
                _ => crate::text::is_rtl_text(text),
            },
        }
    }

    fn is_table_header(&self, row: u32, col: u32) -> bool {
        self.sheet
            .table_at(row, col)
            .is_some_and(|table| table.is_header_row(row))
    }

    /// The width that shows every visible cell of these columns.
    fn widths(&self, rules: Option<&SheetRules>, cols: &RangeInclusive<u32>) -> BTreeMap<u32, f32> {
        let looks = rules.map_or_else(HashMap::new, |rules| self.looks(rules, cols));
        let mut texts: BTreeMap<u32, HashSet<Sample>> = BTreeMap::new();
        for (&(row, col), cell) in self.sheet.cells.scan() {
            if !cols.contains(&col) || cell.value.is_empty() || self.sheet.is_row_hidden(row) {
                continue;
            }
            let merge = self.merges.at(row, col);
            if merge.is_some_and(|m| {
                m.start_col != m.end_col || (row, col) != (m.start_row, m.start_col)
            }) {
                continue;
            }
            let look = looks.get(&(row, col)).filter(|look| !look.hides_value);
            let code = look.and_then(|look| look.number_format(self.wb));
            let mut text = match code {
                Some(code) => self.wb.format_with_code(&cell.value, code),
                None => self.wb.format_cell_styled(&cell.value, cell.style_id),
            }
            .text;
            let is_number = matches!(cell.value, CellValue::Number(_));
            if is_number {
                // Digits are equally wide.
                text = text
                    .chars()
                    .map(|c| if c.is_ascii_digit() { '0' } else { c })
                    .collect();
            }
            if !text.is_empty() {
                texts.entry(col).or_default().insert(Sample {
                    text,
                    style_id: cell.style_id,
                    is_header: self.is_table_header(row, col),
                    is_number,
                    has_icon: look.is_some_and(|look| look.icon.is_some()),
                });
            }
        }
        texts
            .into_iter()
            .map(|(col, samples)| (col, self.width(col, samples)))
            .collect()
    }

    /// What the formatting rules make of the numbers: they can have an icon or another
    /// format there, and need more room for it.
    fn looks(
        &self,
        rules: &SheetRules,
        cols: &RangeInclusive<u32>,
    ) -> HashMap<(u32, u32), Arc<Look>> {
        let is_number = |cell: &Cell| matches!(cell.value, CellValue::Number(_));
        let numbers: Vec<(u32, u32)> = self
            .sheet
            .cells
            .scan()
            .filter(|(&(_, col), cell)| cols.contains(&col) && is_number(cell))
            .map(|(&at, _)| at)
            .take(MAX_RULED)
            .collect();
        rules.looks(self.wb, &numbers)
    }

    fn width(&self, col: u32, samples: HashSet<Sample>) -> f32 {
        let current = (self.sheet.col_width_px(col) - PADDING_PX).max(1.0);
        let size = |s: &Sample| {
            let longest = s.text.lines().map(|line| line.chars().count()).max();
            // An icon is as wide as about three digits.
            let longest = longest.unwrap_or(0) + 3 * usize::from(s.has_icon);
            (longest as f32 * self.wb.style(s.style_id).font.size_pt) as u32
        };
        let mut samples: Vec<Sample> = samples.into_iter().collect();
        samples.sort_by_cached_key(|s| Reverse(size(s)));
        let mut widest = 0.0_f32;
        for sample in samples.iter().take(MAX_MEASURED) {
            let text = &sample.text;
            let alignment = &self.wb.style(sample.style_id).alignment;
            let spec = self.spec(&Cell::default(), sample.style_id, sample.is_header, text);
            let wraps = alignment.wrap_text && !is_rotated(alignment) && !sample.is_number;
            // Text on more lines keeps its lines, as Excel does.
            let limit = (wraps && current > 1.0).then_some(current);
            let metrics = self.measurer.measure(text, &spec, limit);
            let mut width = metrics.width;
            if is_rotated(alignment) {
                width = turned(alignment.text_rotation, metrics.width, metrics.height).0;
            }
            if sample.has_icon {
                width += icon_width(spec.font_size_pt);
            }
            widest = widest.max(width + f32::from(alignment.indent) * INDENT_PX);
        }
        (widest.ceil() + PADDING_PX + 1.0).min(MAX_COL_WIDTH_PX)
    }

    /// The height that shows every cell of a row, or `None` when the usual one does.
    fn height(&self, row: u32) -> Option<f32> {
        let mut tallest = 0.0_f32;
        for (&(_, col), cell) in self.sheet.cells.range((row, 0)..=(row, u32::MAX)) {
            if self.sheet.is_col_hidden(col) {
                continue;
            }
            let merge = self.merges.at(row, col);
            if merge.is_some_and(|m| m.start_row != m.end_row || col != m.start_col) {
                continue;
            }
            let last = merge.map_or(col, |m| m.end_col);
            let room: f32 = (col..=last).map(|c| self.sheet.col_width_px(c)).sum();
            tallest = tallest.max(self.cell_height(row, col, cell, room));
        }
        // An empty row keeps the height that its own style needs.
        if let Some(id) = self
            .sheet
            .rows
            .get(&row)
            .and_then(|spec| spec.default_style_id)
        {
            tallest = tallest.max(format::line_height(self.wb.style(id).font.size_pt));
        }
        (tallest > self.sheet.default_row_height_px).then(|| tallest.min(MAX_ROW_HEIGHT_PX))
    }

    fn cell_height(&self, row: u32, col: u32, cell: &Cell, room: f32) -> f32 {
        let alignment = &self.wb.style(cell.style_id).alignment;
        let text = self.wb.format_cell_styled(&cell.value, cell.style_id).text;
        let header = self.is_table_header(row, col);
        let spec = self.spec(cell, cell.style_id, header, &text);
        let one_line = format::line_height(spec.font_size_pt);
        if text.is_empty() {
            return one_line;
        }
        if alignment.text_rotation == 255 {
            return (one_line * text.chars().count() as f32).ceil();
        }
        if is_rotated(alignment) {
            let metrics = self.measurer.measure(&text, &spec, None);
            let height = turned(alignment.text_rotation, metrics.width, metrics.height).1;
            return one_line.max(height.ceil() + PADDING_PX);
        }
        let is_number = matches!(cell.value, CellValue::Number(_));
        if !alignment.wrap_text || (is_number && !text.contains('\n')) {
            return one_line;
        }
        let indent = f32::from(alignment.indent) * INDENT_PX;
        let room = (room - PADDING_PX - indent).max(1.0);
        let metrics = self.measurer.measure(&text, &spec, Some(room));
        let line = metrics.height / metrics.line_count.max(1) as f32;
        (one_line + metrics.height - line).ceil()
    }
}

impl EditSession {
    /// Measure text with the fonts that draw it. With a measurer, rows without a height
    /// of their own grow and shrink with their text.
    pub fn set_text_measurer(&mut self, measurer: Arc<dyn TextMeasurer>) {
        self.measurer = Some(measurer);
    }

    fn fitter<'a>(&'a self, sheet_idx: usize) -> Fitter<'a> {
        Fitter {
            wb: &self.wb,
            sheet: &self.wb.sheets[sheet_idx],
            merges: Merges::of(&self.wb.sheets[sheet_idx]),
            measurer: match &self.measurer {
                Some(measurer) => measurer.as_ref(),
                None => &MetricTextMeasurer,
            },
        }
    }

    fn check_rows(&self, sheet_idx: usize, rows: &RangeInclusive<u32>) -> Result<()> {
        self.check_permission(sheet_idx, crate::edit::SheetPermission::FormatRows)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, *rows.start(), 0)?;
        self.check_coords(sheet_idx, *rows.end(), 0)
    }

    pub(super) fn check_cols(&self, sheet_idx: usize, cols: &RangeInclusive<u32>) -> Result<()> {
        self.check_permission(sheet_idx, crate::edit::SheetPermission::FormatColumns)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, 0, *cols.start())?;
        self.check_coords(sheet_idx, 0, *cols.end())
    }

    /// Set the height of rows in one undo step, and show those that were hidden. Rows
    /// that a filter hides stay as they are.
    pub fn set_row_heights(
        &mut self,
        sheet_idx: usize,
        rows: RangeInclusive<u32>,
        height_px: f32,
    ) -> Result<()> {
        self.check_rows(sheet_idx, &rows)?;
        if !height_px.is_finite() || height_px <= 0.0 {
            return Err(JadawelError::MalformedContent(
                "row height must be finite".to_string(),
            ));
        }
        let height = height_px.clamp(MIN_CELL_SIZE_PX, MAX_ROW_HEIGHT_PX);
        let sheet = &self.wb.sheets[sheet_idx];
        let rows = whole_rows(sheet, rows);
        let every = is_all_rows(&rows);
        if !every && rows.end() - rows.start() >= MAX_RANGE_EDIT_CELLS as u32 {
            return Err(too_many_rows());
        }
        if every {
            // The height of the sheet, and none of a row's own.
            let kept: Vec<(u32, f32)> = sheet
                .filter_hidden_rows
                .iter()
                .map(|&row| {
                    let spec = sheet.rows.get(&row);
                    let own = spec.and_then(|spec| spec.height_px);
                    (row, own.unwrap_or(sheet.default_row_height_px))
                })
                .collect();
            self.push_undo_checkpoint();
            let sheet = &mut self.wb.sheets[sheet_idx];
            sheet.hidden_row_ranges.clear();
            sheet.default_row_height_px = height.clamp(12.0, MAX_ROW_HEIGHT_PX);
            sheet.custom_default_height = true;
            for (row, spec) in &mut sheet.rows {
                spec.height_px = None;
                spec.fitted = false;
                spec.hidden = sheet.filter_hidden_rows.contains(row);
            }
            for (row, height) in kept {
                sheet.rows.entry(row).or_default().height_px = Some(height);
            }
            sheet.rows.retain(|_, spec| *spec != RowSpec::default());
            return Ok(());
        }
        let shown: Vec<u32> = rows
            .clone()
            .filter(|&row| !sheet.skip_row(row, false))
            .collect();
        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[sheet_idx];
        show_runs(sheet, &rows);
        for row in shown {
            let spec = sheet.rows.entry(row).or_default();
            spec.height_px = Some(height);
            spec.hidden = false;
            spec.fitted = false;
        }
        Ok(())
    }

    /// Set the width of columns in one undo step, and show those that were hidden.
    pub fn set_col_widths(
        &mut self,
        sheet_idx: usize,
        cols: RangeInclusive<u32>,
        width_px: f32,
    ) -> Result<()> {
        self.check_cols(sheet_idx, &cols)?;
        if !width_px.is_finite() || width_px <= 0.0 {
            return Err(JadawelError::MalformedContent(
                "column width must be finite".to_string(),
            ));
        }
        self.push_undo_checkpoint();
        let width = width_px.clamp(MIN_CELL_SIZE_PX, MAX_COL_WIDTH_PX);
        let sheet = &mut self.wb.sheets[sheet_idx];
        for col in cols {
            let spec = sheet.columns.entry(col).or_default();
            spec.excel_width = None;
            spec.width_px = Some(width);
            spec.fitted = false;
            spec.hidden = false;
        }
        Ok(())
    }

    /// Hide rows. They keep their height for when they are shown again.
    pub fn hide_rows(&mut self, sheet_idx: usize, rows: RangeInclusive<u32>) -> Result<()> {
        self.check_rows(sheet_idx, &rows)?;
        let sheet = &self.wb.sheets[sheet_idx];
        let layout = crate::layout::GridLayout::for_editor(sheet);
        let hides =
            layout.row_offset(rows.end().saturating_add(1)) - layout.row_offset(*rows.start());
        if hides + 0.5 >= layout.total_height() {
            return Err(JadawelError::MalformedContent(HIDE_ALL_MESSAGE.into()));
        }
        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[sheet_idx];
        if rows.end() - rows.start() < 1_000 {
            for row in rows {
                if !sheet.is_row_hidden(row) {
                    sheet.rows.entry(row).or_default().hidden = true;
                }
            }
        } else {
            show_runs(sheet, &rows);
            // Between the rows that a filter hides already, which the command leaves alone.
            let mut start = *rows.start();
            for &row in sheet.filter_hidden_rows.range(rows.clone()) {
                if row > start {
                    sheet.hidden_row_ranges.push((start, row - 1));
                }
                start = row + 1;
            }
            if start <= *rows.end() {
                sheet.hidden_row_ranges.push((start, *rows.end()));
            }
            sheet.hidden_row_ranges.sort_unstable();
        }
        Ok(())
    }

    /// Show the hidden rows among these. Those that a filter hides stay hidden.
    pub fn show_rows(&mut self, sheet_idx: usize, rows: RangeInclusive<u32>) -> Result<()> {
        self.check_rows(sheet_idx, &rows)?;
        let sheet = &self.wb.sheets[sheet_idx];
        let hidden: Vec<u32> = sheet
            .rows
            .range(rows.clone())
            .filter(|(&row, spec)| spec.hidden && !sheet.skip_row(row, false))
            .map(|(&row, _)| row)
            .collect();
        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[sheet_idx];
        show_runs(sheet, &rows);
        for row in hidden {
            let spec = sheet.rows.entry(row).or_default();
            spec.hidden = false;
            // Some apps hide a row by a height of nothing.
            spec.height_px = spec.height_px.filter(|&h| h > 0.0);
        }
        Ok(())
    }

    /// Hide columns. They keep their width for when they are shown again.
    pub fn hide_cols(&mut self, sheet_idx: usize, cols: RangeInclusive<u32>) -> Result<()> {
        self.check_cols(sheet_idx, &cols)?;
        let sheet = &self.wb.sheets[sheet_idx];
        let hidden = |col: u32| sheet.columns.get(&col).is_some_and(|spec| spec.hidden);
        if (0..MAX_EXCEL_COLS).all(|col| cols.contains(&col) || hidden(col)) {
            return Err(JadawelError::MalformedContent(HIDE_ALL_MESSAGE.into()));
        }
        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[sheet_idx];
        for col in cols {
            sheet.columns.entry(col).or_default().hidden = true;
        }
        Ok(())
    }

    /// Show the hidden columns among these.
    pub fn show_cols(&mut self, sheet_idx: usize, cols: RangeInclusive<u32>) -> Result<()> {
        self.check_cols(sheet_idx, &cols)?;
        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[sheet_idx];
        for (_, spec) in sheet.columns.range_mut(cols) {
            if spec.hidden {
                spec.hidden = false;
                spec.width_px = spec.width_px.filter(|&w| w > 0.0);
            }
        }
        sheet
            .columns
            .retain(|_, spec| *spec != ColumnSpec::default());
        Ok(())
    }

    /// Make columns as wide as their content. Empty and hidden columns stay as they are.
    pub fn fit_cols(&mut self, sheet_idx: usize, cols: RangeInclusive<u32>) -> Result<()> {
        self.check_cols(sheet_idx, &cols)?;
        let rules = self.rules(sheet_idx);
        let mut widths = self.fitter(sheet_idx).widths(rules.as_deref(), &cols);
        let sheet = &self.wb.sheets[sheet_idx];
        widths.retain(|&col, _| !sheet.is_col_hidden(col));
        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[sheet_idx];
        for (col, width) in widths {
            let spec = sheet.columns.entry(col).or_default();
            spec.excel_width = None;
            spec.width_px = Some(width);
        }
        Ok(())
    }

    /// Give rows the height of their content again, which then follows it.
    pub fn fit_rows(&mut self, sheet_idx: usize, rows: RangeInclusive<u32>) -> Result<()> {
        self.check_rows(sheet_idx, &rows)?;
        let rows = whole_rows(&self.wb.sheets[sheet_idx], rows);
        let heights = self.fitted_heights(sheet_idx, &rows, true);
        self.push_undo_checkpoint();
        if is_all_rows(&rows) {
            let sheet = &mut self.wb.sheets[sheet_idx];
            sheet.default_row_height_px = DEFAULT_ROW_HEIGHT_PX;
            sheet.custom_default_height = false;
        }
        self.apply_heights(sheet_idx, heights);
        Ok(())
    }

    /// Fit rows after an edit, as a part of it. Rows with a height of their own keep it.
    pub(super) fn refit_rows(&mut self, sheet_idx: usize, rows: RangeInclusive<u32>) {
        if self.measurer.is_some() {
            let heights = self.fitted_heights(sheet_idx, &rows, false);
            self.apply_heights(sheet_idx, heights);
        }
    }

    /// The same for rows that need not be next to each other.
    pub(super) fn refit_each(&mut self, sheet_idx: usize, rows: BTreeSet<u32>) {
        if self.measurer.is_some() && !rows.is_empty() {
            let heights = self.heights_of(sheet_idx, rows, false);
            self.apply_heights(sheet_idx, heights);
        }
    }

    /// Make room for a number, date or time that was typed, as a part of the edit. Without its
    /// first digits it would look like another one. A width that the user chose stays.
    pub(super) fn widen_for_number(&mut self, sheet_idx: usize, row: u32, col: u32) {
        self.widen_numbers(sheet_idx, [(row, col)]);
    }

    /// Keep only distinct displays (digits have equal advances). Fitter measures
    /// a bounded sample of the longest strings per column, just as in Best Fit.
    pub(super) fn widen_numbers(
        &mut self,
        sheet_idx: usize,
        cells: impl IntoIterator<Item = (u32, u32)>,
    ) {
        if self.measurer.is_none() {
            return;
        }
        let fitter = self.fitter(sheet_idx);
        let sheet = fitter.sheet;
        let mut columns: BTreeMap<u32, HashSet<Sample>> = BTreeMap::new();
        for (row, col) in cells {
            let Some(cell) = sheet.get_cell(row, col) else {
                continue;
            };
            let code = self.wb.format_code_for(cell.style_id);
            let is_general = code.is_none_or(|code| code.eq_ignore_ascii_case("General"));
            let is_number = matches!(cell.value, CellValue::Number(_)) && cell.formula.is_none();
            let can_grow = sheet
                .columns
                .get(&col)
                .is_none_or(|spec| !spec.hidden && (spec.fitted || spec.width_px.is_none()));

            if !(is_number && can_grow) {
                continue;
            }
            let mut text = self.wb.format_cell_styled(&cell.value, cell.style_id).text;
            if let Some(point) = text.find('.').filter(|_| is_general && !text.contains('E')) {
                // It is rounded to the width, so only the digits before the point need room.
                text.truncate(point);
            }
            // Most numbers are short, whatever the font is.
            let size = self.wb.style(cell.style_id).font.size_pt * (96.0 / 72.0);
            let is_short = text.len() as f32 * size + PADDING_PX <= sheet.col_width_px(col);
            if is_short || fitter.merges.at(row, col).is_some() {
                continue;
            }
            columns.entry(col).or_default().insert(Sample {
                text: text
                    .chars()
                    .map(|c| if c.is_ascii_digit() { '0' } else { c })
                    .collect(),
                style_id: cell.style_id,
                is_header: fitter.is_table_header(row, col),
                is_number,
                has_icon: false,
            });
        }
        let widths: Vec<_> = columns
            .into_iter()
            .filter_map(|(col, samples)| {
                let width = fitter.width(col, samples);
                (width > sheet.col_width_px(col)).then_some((col, width))
            })
            .collect();
        tracing::trace!(columns = widths.len(), "automatic number widths");
        for (col, width) in widths {
            let spec = self.wb.sheets[sheet_idx].columns.entry(col).or_default();
            (spec.width_px, spec.fitted) = (Some(width), true);
        }
    }

    fn fitted_heights(
        &self,
        sheet_idx: usize,
        rows: &RangeInclusive<u32>,
        own: bool,
    ) -> Vec<(u32, Option<f32>)> {
        let sheet = &self.wb.sheets[sheet_idx];
        let mut found: BTreeSet<u32> = sheet
            .rows
            .range(rows.clone())
            .map(|(&row, _)| row)
            .collect();
        let (first, last) = (*rows.start(), *rows.end());
        found.extend(
            sheet
                .cells
                .scan_range((first, 0)..=(last, u32::MAX))
                .map(|(&(row, _), _)| row),
        );
        self.heights_of(sheet_idx, found, own)
    }

    fn heights_of(
        &self,
        sheet_idx: usize,
        rows: BTreeSet<u32>,
        own: bool,
    ) -> Vec<(u32, Option<f32>)> {
        let fitter = self.fitter(sheet_idx);
        let sheet = fitter.sheet;
        rows.into_iter()
            .filter(|&row| !sheet.is_row_hidden(row))
            .filter(|row| {
                let spec = sheet.rows.get(row);
                own || spec.is_none_or(|spec| spec.fitted || spec.height_px.is_none())
            })
            .map(|row| (row, fitter.height(row)))
            .collect()
    }

    fn apply_heights(&mut self, sheet_idx: usize, heights: Vec<(u32, Option<f32>)>) {
        let sheet = &mut self.wb.sheets[sheet_idx];
        for (row, height) in heights {
            if height.is_none() && !sheet.rows.contains_key(&row) {
                continue;
            }
            let spec = sheet.rows.entry(row).or_default();
            spec.height_px = height;
            spec.fitted = height.is_some();
            if *spec == RowSpec::default() {
                sheet.rows.remove(&row);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_are_found_by_row() {
        let mut sheet = Sheet::new("Sheet1");
        // A tall one beside many short ones, not in order.
        for row in (0..40).rev().step_by(3) {
            sheet
                .merged_cells
                .push(MergedRange::clamped(row, 0, row + 1, 1));
        }
        sheet.merged_cells.push(MergedRange::clamped(2, 3, 30, 4));
        let merges = Merges::of(&sheet);
        for row in 0..45 {
            for col in 0..6 {
                assert_eq!(
                    merges.at(row, col),
                    sheet.merged_range_at(row, col),
                    "{row}:{col}"
                );
            }
        }
    }
}
