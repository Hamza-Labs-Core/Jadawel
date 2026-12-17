// SPDX-License-Identifier: MPL-2.0
//! Reversible spreadsheet editing session (`EditSession`), live formula recalculation,
//! structural row/column shifting with A1 reference rewriting, and bounded undo/redo.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use crate::error::{JadawelError, Result};
use crate::formula::{recalculate_workbook, EvalLimits, RecalcReport};
use crate::model::{
    Cell, CellError, CellStyle, CellValue, Color, ColumnSpec, FreezePanes,
    HorizontalAlign, MergedRange, RowSpec, Sheet, SourceFormat, VerticalAlign, Workbook,
    MAX_CELL_TEXT_CHARS, MAX_EXCEL_COLS, MAX_EXCEL_ROWS, MIN_CELL_SIZE_PX,
};
use crate::parser::parse_bytes;
use crate::security::SecurityLimits;

/// Maximum undo/redo snapshots retained per session.
pub const MAX_UNDO_STEPS: usize = 128;
/// Maximum sheets permitted in an edited workbook.
pub const MAX_SHEETS: usize = 256;
/// Maximum cells modified in a single range operation.
pub const MAX_RANGE_EDIT_CELLS: usize = 250_000;

/// Partial style update applied to a cell or range via [`EditSession::set_range_style`].
#[derive(Debug, Clone, Default)]
pub struct StylePatch {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strikethrough: Option<bool>,
    pub font_family: Option<Arc<str>>,
    pub font_size_pt: Option<f32>,
    pub text_color: Option<Option<Color>>,
    pub fill_color: Option<Option<Color>>,
    pub horizontal_align: Option<HorizontalAlign>,
    pub vertical_align: Option<VerticalAlign>,
    pub wrap_text: Option<bool>,
    pub reading_order: Option<u8>,
    pub num_fmt_id: Option<u32>,
    pub num_fmt_code: Option<Option<Arc<str>>>,
}

impl StylePatch {
    pub fn apply_to(&self, style: &mut CellStyle) {
        if let Some(b) = self.bold {
            style.font.bold = b;
        }
        if let Some(i) = self.italic {
            style.font.italic = i;
        }
        if let Some(u) = self.underline {
            style.font.underline = u;
        }
        if let Some(s) = self.strikethrough {
            style.font.strikethrough = s;
        }
        if let Some(ref fam) = self.font_family {
            style.font.family = Arc::clone(fam);
        }
        if let Some(sz) = self.font_size_pt {
            if sz.is_finite() {
                style.font.size_pt = sz.clamp(4.0, 144.0);
            }
        }
        if let Some(c) = self.text_color {
            style.font.color = c;
        }
        if let Some(bg) = self.fill_color {
            style.fill.background = bg;
        }
        if let Some(h) = self.horizontal_align {
            style.alignment.horizontal = h;
        }
        if let Some(v) = self.vertical_align {
            style.alignment.vertical = v;
        }
        if let Some(w) = self.wrap_text {
            style.alignment.wrap_text = w;
        }
        if let Some(ro) = self.reading_order {
            style.alignment.reading_order = ro.min(2);
        }
        if let Some(id) = self.num_fmt_id {
            style.num_fmt_id = id;
        }
        if let Some(ref code) = self.num_fmt_code {
            style.num_fmt_code = code.clone();
        }
    }
}

#[derive(Debug, Clone)]
struct UndoEntry {
    wb: Workbook,
    revision: u64,
}

/// Interactive spreadsheet editing session wrapping a [`Workbook`] with live recalculation
/// and bounded undo/redo history.
#[derive(Debug)]
pub struct EditSession {
    wb: Workbook,
    eval_limits: EvalLimits,
    revision: u64,
    saved_revision: u64,
    undo_stack: VecDeque<UndoEntry>,
    redo_stack: VecDeque<UndoEntry>,
}

impl EditSession {
    /// Create a fresh blank workbook with one sheet (`"ورقة 1"` for RTL, `"Sheet1"` for LTR).
    pub fn new_blank(rtl: bool) -> Self {
        let mut wb = Workbook::new(
            if rtl { "مصنف جديد" } else { "Untitled" },
            SourceFormat::Xlsx,
        );
        let mut sheet = Sheet::new(if rtl { "ورقة 1" } else { "Sheet1" });
        sheet.right_to_left = rtl;
        wb.sheets.push(sheet);
        Self::from_workbook(wb)
    }

    /// Parse spreadsheet bytes into an editable session.
    pub fn open(bytes: &[u8], filename: Option<&str>, limits: &SecurityLimits) -> Result<Self> {
        let wb = parse_bytes(bytes, filename, limits)?;
        Ok(Self::from_workbook(wb))
    }

    /// Wrap an already-loaded [`Workbook`] in an editing session.
    pub fn from_workbook(wb: Workbook) -> Self {
        Self {
            wb,
            eval_limits: EvalLimits::default(),
            revision: 0,
            saved_revision: 0,
            undo_stack: VecDeque::new(),
            redo_stack: VecDeque::new(),
        }
    }

    /// Configure formula recalculation budgets for this session.
    pub fn set_eval_limits(&mut self, limits: EvalLimits) {
        self.eval_limits = limits;
    }

    /// Fail closed if the workbook or any sheet was truncated during bounded loading.
    pub fn ensure_editable(&self) -> Result<()> {
        if !self.wb.truncation_warnings.is_empty() || self.wb.sheets.iter().any(|s| s.truncated) {
            return Err(JadawelError::SecurityLimit(
                "cannot edit a truncated workbook (saving would lose omitted data)".to_string(),
            ));
        }
        Ok(())
    }

    pub fn workbook(&self) -> &Workbook {
        &self.wb
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    pub fn mark_saved(&mut self) {
        self.saved_revision = self.revision;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Undo the most recent editing mutation.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop_back() else {
            return false;
        };
        let current = UndoEntry {
            wb: self.wb.clone(),
            revision: self.revision,
        };
        if self.redo_stack.len() >= MAX_UNDO_STEPS {
            self.redo_stack.pop_front();
        }
        self.redo_stack.push_back(current);
        self.wb = prev.wb;
        self.revision = prev.revision;
        true
    }

    /// Redo the most recently undone editing mutation.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop_back() else {
            return false;
        };
        let current = UndoEntry {
            wb: self.wb.clone(),
            revision: self.revision,
        };
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(current);
        self.wb = next.wb;
        self.revision = next.revision;
        true
    }

    fn push_undo_checkpoint(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(UndoEntry {
            wb: self.wb.clone(),
            revision: self.revision,
        });
        self.redo_stack.clear();
        self.revision = self.revision.wrapping_add(1);
    }

    fn check_coords(&self, sheet_idx: usize, row: u32, col: u32) -> Result<()> {
        if sheet_idx >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            ));
        }
        if row >= MAX_EXCEL_ROWS || col >= MAX_EXCEL_COLS {
            return Err(JadawelError::MalformedContent(
                "cell coordinates exceed Excel grid bounds".to_string(),
            ));
        }
        Ok(())
    }

    /// Parse raw user input (`""`, `"=SUM(A1:A5)"`, `"42.5"`, `"TRUE"`, `"#N/A"`, or text),
    /// update cell `(row, col)` on `sheet_idx`, and immediately recalculate dependent formulas.
    pub fn set_cell_input(
        &mut self,
        sheet_idx: usize,
        row: u32,
        col: u32,
        raw: &str,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, row, col)?;
        if raw.chars().count() > MAX_CELL_TEXT_CHARS {
            return Err(JadawelError::SecurityLimit(
                "cell text exceeds maximum character limit".to_string(),
            ));
        }
        self.push_undo_checkpoint();

        let existing_style = self.wb.sheets[sheet_idx]
            .get_cell(row, col)
            .map(|c| c.style_id)
            .unwrap_or(0);

        if raw.is_empty() {
            if existing_style == 0 {
                self.wb.sheets[sheet_idx].cells.remove(&(row, col));
            } else {
                self.wb.sheets[sheet_idx].set_cell(
                    row,
                    col,
                    Cell {
                        style_id: existing_style,
                        ..Cell::default()
                    },
                );
            }
        } else if let Some(expr) = raw.strip_prefix('=') {
            let trimmed = expr.trim();
            if trimmed.is_empty() {
                self.wb.sheets[sheet_idx].set_cell(
                    row,
                    col,
                    Cell {
                        value: CellValue::text(raw),
                        style_id: existing_style,
                        ..Cell::default()
                    },
                );
            } else {
                self.wb.sheets[sheet_idx].set_cell(
                    row,
                    col,
                    Cell {
                        value: CellValue::Empty,
                        formula: Some(Arc::from(trimmed)),
                        style_id: existing_style,
                        ..Cell::default()
                    },
                );
            }
        } else {
            let val = parse_literal_input(raw);
            self.wb.sheets[sheet_idx].set_cell(
                row,
                col,
                Cell {
                    value: val,
                    formula: None,
                    style_id: existing_style,
                    ..Cell::default()
                },
            );
        }

        recalculate_workbook(&mut self.wb, &self.eval_limits)
    }

    /// Clear values and formulas across an inclusive rectangular range while preserving cell styles.
    pub fn clear_range(
        &mut self,
        sheet_idx: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, r1, c1)?;
        self.check_coords(sheet_idx, r2, c2)?;
        let (r_lo, r_hi) = (r1.min(r2), r1.max(r2));
        let (c_lo, c_hi) = (c1.min(c2), c1.max(c2));

        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[sheet_idx];
        let keys: Vec<(u32, u32)> = sheet
            .cells
            .range((r_lo, c_lo)..=(r_hi, c_hi))
            .filter_map(|(&(r, c), _)| {
                (r >= r_lo && r <= r_hi && c >= c_lo && c <= c_hi).then_some((r, c))
            })
            .collect();
        for key in keys {
            if let Some(cell) = sheet.cells.get_mut(&key) {
                if cell.style_id == 0 {
                    sheet.cells.remove(&key);
                } else {
                    cell.value = CellValue::Empty;
                    cell.formula = None;
                    cell.array_range = None;
                }
            }
        }
        recalculate_workbook(&mut self.wb, &self.eval_limits)
    }

    /// Apply a [`StylePatch`] to every cell in an inclusive rectangular range (deduplicating styles).
    pub fn set_range_style(
        &mut self,
        sheet_idx: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
        patch: &StylePatch,
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, r1, c1)?;
        self.check_coords(sheet_idx, r2, c2)?;
        let (r_lo, r_hi) = (r1.min(r2), r1.max(r2));
        let (c_lo, c_hi) = (c1.min(c2), c1.max(c2));
        let area = u64::from(r_hi - r_lo + 1).saturating_mul(u64::from(c_hi - c_lo + 1));
        if area > MAX_RANGE_EDIT_CELLS as u64 {
            return Err(JadawelError::SecurityLimit(
                "styled range exceeds maximum cell count".to_string(),
            ));
        }

        self.push_undo_checkpoint();
        let mut style_cache: BTreeMap<usize, usize> = BTreeMap::new();
        for r in r_lo..=r_hi {
            for c in c_lo..=c_hi {
                let old_id = self.wb.sheets[sheet_idx]
                    .get_cell(r, c)
                    .map(|cell| cell.style_id)
                    .unwrap_or(0);
                let new_id = if let Some(&cached) = style_cache.get(&old_id) {
                    cached
                } else {
                    let mut next = self.wb.style(old_id).clone();
                    patch.apply_to(&mut next);
                    let id = self.intern_style(next);
                    style_cache.insert(old_id, id);
                    id
                };
                if let Some(cell) = self.wb.sheets[sheet_idx].get_cell_mut(r, c) {
                    cell.style_id = new_id;
                } else {
                    self.wb.sheets[sheet_idx].set_cell(
                        r,
                        c,
                        Cell {
                            style_id: new_id,
                            ..Cell::default()
                        },
                    );
                }
            }
        }
        Ok(())
    }

    fn intern_style(&mut self, style: CellStyle) -> usize {
        if let Some(pos) = self.wb.styles.iter().position(|s| s == &style) {
            pos
        } else {
            self.wb.add_style(style)
        }
    }

    /// Insert `count` empty rows at `at_row`, shifting cells, row specs, merges, and A1 formula refs.
    pub fn insert_rows(
        &mut self,
        sheet_idx: usize,
        at_row: u32,
        count: u32,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, at_row, 0)?;
        if count == 0 {
            return recalculate_workbook(&mut self.wb, &self.eval_limits);
        }
        if self.wb.sheets[sheet_idx].max_row.saturating_add(count) >= MAX_EXCEL_ROWS {
            return Err(JadawelError::SecurityLimit(
                "inserting rows would exceed Excel row limit".to_string(),
            ));
        }
        self.push_undo_checkpoint();

        let sheet = &mut self.wb.sheets[sheet_idx];
        let old_cells = std::mem::take(&mut sheet.cells);
        let mut new_max_row = 0u32;
        for ((r, c), mut cell) in old_cells {
            let nr = if r >= at_row { r + count } else { r };
            if let Some(ref f) = cell.formula {
                cell.formula = Some(Arc::from(shift_formula_refs(f, at_row, count as i64, true)));
            }
            new_max_row = new_max_row.max(nr);
            sheet.cells.insert((nr, c), cell);
        }
        sheet.max_row = new_max_row;

        let old_rows = std::mem::take(&mut sheet.rows);
        for (r, spec) in old_rows {
            let nr = if r >= at_row { r + count } else { r };
            sheet.rows.insert(nr, spec);
        }
        for m in &mut sheet.merged_cells {
            if m.start_row >= at_row {
                m.start_row += count;
            }
            if m.end_row >= at_row {
                m.end_row += count;
            }
        }
        recalculate_workbook(&mut self.wb, &self.eval_limits)
    }

    /// Delete `count` rows starting at `at_row`, shifting cells and rewriting deleted refs to `#REF!`.
    pub fn delete_rows(
        &mut self,
        sheet_idx: usize,
        at_row: u32,
        count: u32,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, at_row, 0)?;
        if count == 0 {
            return recalculate_workbook(&mut self.wb, &self.eval_limits);
        }
        self.push_undo_checkpoint();

        let del_end = at_row.saturating_add(count);
        let sheet = &mut self.wb.sheets[sheet_idx];
        let old_cells = std::mem::take(&mut sheet.cells);
        let mut new_max_row = 0u32;
        for ((r, c), mut cell) in old_cells {
            if r >= at_row && r < del_end {
                continue;
            }
            let nr = if r >= del_end { r - count } else { r };
            if let Some(ref f) = cell.formula {
                cell.formula = Some(Arc::from(shift_formula_refs(f, at_row, -(count as i64), true)));
            }
            new_max_row = new_max_row.max(nr);
            sheet.cells.insert((nr, c), cell);
        }
        sheet.max_row = new_max_row;

        let old_rows = std::mem::take(&mut sheet.rows);
        for (r, spec) in old_rows {
            if r >= at_row && r < del_end {
                continue;
            }
            let nr = if r >= del_end { r - count } else { r };
            sheet.rows.insert(nr, spec);
        }
        sheet.merged_cells.retain_mut(|m| {
            if m.end_row < at_row {
                true
            } else if m.start_row >= del_end {
                m.start_row -= count;
                m.end_row -= count;
                true
            } else {
                false
            }
        });
        recalculate_workbook(&mut self.wb, &self.eval_limits)
    }

    /// Insert `count` empty columns at `at_col`, shifting cells, col specs, merges, and formula refs.
    pub fn insert_cols(
        &mut self,
        sheet_idx: usize,
        at_col: u32,
        count: u32,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, 0, at_col)?;
        if count == 0 {
            return recalculate_workbook(&mut self.wb, &self.eval_limits);
        }
        if self.wb.sheets[sheet_idx].max_col.saturating_add(count) >= MAX_EXCEL_COLS {
            return Err(JadawelError::SecurityLimit(
                "inserting columns would exceed Excel column limit".to_string(),
            ));
        }
        self.push_undo_checkpoint();

        let sheet = &mut self.wb.sheets[sheet_idx];
        let old_cells = std::mem::take(&mut sheet.cells);
        let mut new_max_col = 0u32;
        for ((r, c), mut cell) in old_cells {
            let nc = if c >= at_col { c + count } else { c };
            if let Some(ref f) = cell.formula {
                cell.formula = Some(Arc::from(shift_formula_refs(f, at_col, count as i64, false)));
            }
            new_max_col = new_max_col.max(nc);
            sheet.cells.insert((r, nc), cell);
        }
        sheet.max_col = new_max_col;

        let old_cols = std::mem::take(&mut sheet.columns);
        for (c, spec) in old_cols {
            let nc = if c >= at_col { c + count } else { c };
            sheet.columns.insert(nc, spec);
        }
        for m in &mut sheet.merged_cells {
            if m.start_col >= at_col {
                m.start_col += count;
            }
            if m.end_col >= at_col {
                m.end_col += count;
            }
        }
        recalculate_workbook(&mut self.wb, &self.eval_limits)
    }

    /// Delete `count` columns starting at `at_col`, shifting cells and rewriting deleted refs to `#REF!`.
    pub fn delete_cols(
        &mut self,
        sheet_idx: usize,
        at_col: u32,
        count: u32,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, 0, at_col)?;
        if count == 0 {
            return recalculate_workbook(&mut self.wb, &self.eval_limits);
        }
        self.push_undo_checkpoint();

        let del_end = at_col.saturating_add(count);
        let sheet = &mut self.wb.sheets[sheet_idx];
        let old_cells = std::mem::take(&mut sheet.cells);
        let mut new_max_col = 0u32;
        for ((r, c), mut cell) in old_cells {
            if c >= at_col && c < del_end {
                continue;
            }
            let nc = if c >= del_end { c - count } else { c };
            if let Some(ref f) = cell.formula {
                cell.formula = Some(Arc::from(shift_formula_refs(f, at_col, -(count as i64), false)));
            }
            new_max_col = new_max_col.max(nc);
            sheet.cells.insert((r, nc), cell);
        }
        sheet.max_col = new_max_col;

        let old_cols = std::mem::take(&mut sheet.columns);
        for (c, spec) in old_cols {
            if c >= at_col && c < del_end {
                continue;
            }
            let nc = if c >= del_end { c - count } else { c };
            sheet.columns.insert(nc, spec);
        }
        sheet.merged_cells.retain_mut(|m| {
            if m.end_col < at_col {
                true
            } else if m.start_col >= del_end {
                m.start_col -= count;
                m.end_col -= count;
                true
            } else {
                false
            }
        });
        recalculate_workbook(&mut self.wb, &self.eval_limits)
    }

    /// Set row height in logical pixels (`<= 0.0` hides the row; positive values clamp to `MIN_CELL_SIZE_PX`).
    pub fn set_row_height(&mut self, sheet_idx: usize, row: u32, height_px: f32) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, row, 0)?;
        if !height_px.is_finite() {
            return Err(JadawelError::MalformedContent(
                "row height must be finite".to_string(),
            ));
        }
        self.push_undo_checkpoint();
        let entry = self.wb.sheets[sheet_idx]
            .rows
            .entry(row)
            .or_insert_with(RowSpec::default);
        if height_px <= 0.0 {
            entry.hidden = true;
            entry.height_px = Some(0.0);
        } else {
            entry.hidden = false;
            entry.height_px = Some(height_px.clamp(MIN_CELL_SIZE_PX, 2000.0));
        }
        Ok(())
    }

    /// Set column width in logical pixels (`<= 0.0` hides the column; positive values clamp to `MIN_CELL_SIZE_PX`).
    pub fn set_col_width(&mut self, sheet_idx: usize, col: u32, width_px: f32) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, 0, col)?;
        if !width_px.is_finite() {
            return Err(JadawelError::MalformedContent(
                "column width must be finite".to_string(),
            ));
        }
        self.push_undo_checkpoint();
        let entry = self.wb.sheets[sheet_idx]
            .columns
            .entry(col)
            .or_insert_with(ColumnSpec::default);
        if width_px <= 0.0 {
            entry.hidden = true;
            entry.width_px = Some(0.0);
        } else {
            entry.hidden = false;
            entry.width_px = Some(width_px.clamp(MIN_CELL_SIZE_PX, 2000.0));
        }
        Ok(())
    }

    /// Merge an inclusive rectangular range if it does not overlap an existing merged range.
    pub fn merge_cells(
        &mut self,
        sheet_idx: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, r1, c1)?;
        self.check_coords(sheet_idx, r2, c2)?;
        let mr = MergedRange::clamped(r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2));
        if mr.start_row == mr.end_row && mr.start_col == mr.end_col {
            return Ok(());
        }
        let overlaps = self.wb.sheets[sheet_idx].merged_cells.iter().any(|existing| {
            existing.start_row <= mr.end_row
                && existing.end_row >= mr.start_row
                && existing.start_col <= mr.end_col
                && existing.end_col >= mr.start_col
        });
        if overlaps {
            return Err(JadawelError::MalformedContent(
                "merged range overlaps an existing merge".to_string(),
            ));
        }
        self.push_undo_checkpoint();
        self.wb.sheets[sheet_idx].merged_cells.push(mr);
        Ok(())
    }

    /// Unmerge any merged ranges intersecting `(r1, c1)..=(r2, c2)`.
    pub fn unmerge_cells(
        &mut self,
        sheet_idx: usize,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, r1, c1)?;
        self.check_coords(sheet_idx, r2, c2)?;
        let (r_lo, r_hi) = (r1.min(r2), r1.max(r2));
        let (c_lo, c_hi) = (c1.min(c2), c1.max(c2));
        self.push_undo_checkpoint();
        self.wb.sheets[sheet_idx].merged_cells.retain(|m| {
            !(m.start_row <= r_hi && m.end_row >= r_lo && m.start_col <= c_hi && m.end_col >= c_lo)
        });
        Ok(())
    }

    /// Add a new sheet with validated Excel sheet name rules (1..=31 chars, unique case-insensitively).
    pub fn add_sheet(&mut self, name: &str, rtl: bool) -> Result<usize> {
        self.ensure_editable()?;
        if self.wb.sheets.len() >= MAX_SHEETS {
            return Err(JadawelError::SecurityLimit(
                "workbook sheet limit exceeded".to_string(),
            ));
        }
        let clean = validate_sheet_name(name, &self.wb.sheets, None)?;
        self.push_undo_checkpoint();
        let mut sheet = Sheet::new(clean);
        sheet.right_to_left = rtl;
        let idx = self.wb.sheets.len();
        self.wb.sheets.push(sheet);
        Ok(idx)
    }

    /// Delete sheet `sheet_idx` (refusing to delete the last remaining sheet).
    pub fn delete_sheet(&mut self, sheet_idx: usize) -> Result<()> {
        self.ensure_editable()?;
        if sheet_idx >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            ));
        }
        if self.wb.sheets.len() <= 1 {
            return Err(JadawelError::MalformedContent(
                "cannot delete the only remaining sheet".to_string(),
            ));
        }
        self.push_undo_checkpoint();
        self.wb.sheets.remove(sheet_idx);
        Ok(())
    }

    /// Rename sheet `sheet_idx`.
    pub fn rename_sheet(&mut self, sheet_idx: usize, new_name: &str) -> Result<()> {
        self.ensure_editable()?;
        if sheet_idx >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            ));
        }
        let clean = validate_sheet_name(new_name, &self.wb.sheets, Some(sheet_idx))?;
        self.push_undo_checkpoint();
        self.wb.sheets[sheet_idx].name = clean;
        Ok(())
    }

    /// Toggle right-to-left sheet layout direction.
    pub fn set_sheet_rtl(&mut self, sheet_idx: usize, rtl: bool) -> Result<()> {
        self.ensure_editable()?;
        if sheet_idx >= self.wb.sheets.len() {
            return Err(JadawelError::MalformedContent(
                "sheet index out of bounds".to_string(),
            ));
        }
        self.push_undo_checkpoint();
        self.wb.sheets[sheet_idx].right_to_left = rtl;
        Ok(())
    }

    /// Configure frozen header rows and columns on `sheet_idx`.
    pub fn set_freeze_panes(
        &mut self,
        sheet_idx: usize,
        frozen_rows: u32,
        frozen_cols: u32,
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, frozen_rows, frozen_cols)?;
        self.push_undo_checkpoint();
        self.wb.sheets[sheet_idx].freeze_panes = FreezePanes {
            frozen_rows,
            frozen_cols,
        };
        Ok(())
    }
}

fn validate_sheet_name(
    raw: &str,
    existing: &[Sheet],
    skip_idx: Option<usize>,
) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 31 {
        return Err(JadawelError::MalformedContent(
            "sheet name must be 1..=31 characters".to_string(),
        ));
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':') || c.is_control())
    {
        return Err(JadawelError::MalformedContent(
            "sheet name contains forbidden characters".to_string(),
        ));
    }
    let dup = existing.iter().enumerate().any(|(i, s)| {
        skip_idx != Some(i) && s.name.eq_ignore_ascii_case(trimmed)
    });
    if dup {
        return Err(JadawelError::MalformedContent(
            "sheet name already exists".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn parse_literal_input(raw: &str) -> CellValue {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("TRUE") {
        return CellValue::Bool(true);
    }
    if trimmed.eq_ignore_ascii_case("FALSE") {
        return CellValue::Bool(false);
    }
    if let Some(err) = CellError::from_code(trimmed) {
        return CellValue::Error(err);
    }
    if let Ok(n) = trimmed.parse::<f64>() {
        if n.is_finite() {
            return CellValue::Number(n);
        }
    }
    CellValue::text(raw)
}

/// Shift A1 cell references in `formula` when inserting/deleting rows (`is_row == true`) or
/// columns (`is_row == false`) at 0-based `at` by signed `delta` (`>0` insert, `<0` delete).
/// References inside quoted strings (`"..."`) or sheet names (`'...'!`) are preserved verbatim,
/// and references pointing into a deleted band are rewritten to `#REF!`.
fn shift_formula_refs(formula: &str, at: u32, delta: i64, is_row: bool) -> String {
    let bytes = formula.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n + 8);
    let mut i = 0usize;

    while i < n {
        let b = bytes[i];
        // Preserve string literals `"..."` and quoted sheet identifiers `'...'`.
        if b == b'"' || b == b'\'' {
            let q = b;
            let start = i;
            i += 1;
            while i < n {
                if bytes[i] == q {
                    i += 1;
                    if i < n && bytes[i] == q {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            out.push_str(&formula[start..i]);
            continue;
        }

        // Check for candidate A1 reference at token boundary (not preceded by identifier char or `!`).
        let prev_ok = i == 0
            || !(bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'!'
                || bytes[i - 1] == b'.');
        if prev_ok && (b == b'$' || b.is_ascii_alphabetic()) {
            if let Some((consumed, replacement)) = try_shift_a1_ref(&formula[i..], at, delta, is_row)
            {
                out.push_str(&replacement);
                i += consumed;
                continue;
            }
        }

        // Copy one UTF-8 char safely.
        let ch = formula[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn try_shift_a1_ref(slice: &str, at: u32, delta: i64, is_row: bool) -> Option<(usize, String)> {
    let bytes = slice.as_bytes();
    let mut i = 0usize;
    let abs_col = if bytes.get(i) == Some(&b'$') {
        i += 1;
        true
    } else {
        false
    };
    let col_start = i;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        i += 1;
    }
    let col_len = i - col_start;
    if col_len == 0 || col_len > 3 {
        return None;
    }
    let abs_row = if bytes.get(i) == Some(&b'$') {
        i += 1;
        true
    } else {
        false
    };
    let row_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == row_start {
        return None;
    }
    // Reject function names or identifiers continuing past digits (e.g. `LOG10(` or `A1_foo`).
    if let Some(&next) = bytes.get(i) {
        if next == b'(' || next.is_ascii_alphanumeric() || next == b'_' || next == b'!' {
            return None;
        }
    }

    let col_idx = parse_col_letters(&slice[col_start..col_start + col_len])?;
    let row_one_based: u32 = slice[row_start..i].parse().ok()?;
    if row_one_based == 0 || row_one_based > MAX_EXCEL_ROWS {
        return None;
    }
    let row_idx = row_one_based - 1;

    let shift_coord = |idx: u32, limit: u32| -> Option<u32> {
        if delta > 0 {
            if idx >= at {
                let shifted = i64::from(idx) + delta;
                (shifted < i64::from(limit)).then_some(shifted as u32)
            } else {
                Some(idx)
            }
        } else {
            let del_count = (-delta) as u32;
            let del_end = at.saturating_add(del_count);
            if idx >= at && idx < del_end {
                None
            } else if idx >= del_end {
                Some(idx - del_count)
            } else {
                Some(idx)
            }
        }
    };

    let (new_row, new_col) = if is_row {
        match shift_coord(row_idx, MAX_EXCEL_ROWS) {
            Some(r) => (r, col_idx),
            None => return Some((i, "#REF!".to_string())),
        }
    } else {
        match shift_coord(col_idx, MAX_EXCEL_COLS) {
            Some(c) => (row_idx, c),
            None => return Some((i, "#REF!".to_string())),
        }
    };

    let mut rebuilt = String::with_capacity(i + 2);
    if abs_col {
        rebuilt.push('$');
    }
    rebuilt.push_str(&crate::write::col_index_to_letters(new_col));
    if abs_row {
        rebuilt.push('$');
    }
    rebuilt.push_str(&(new_row + 1).to_string());
    Some((i, rebuilt))
}

fn parse_col_letters(s: &str) -> Option<u32> {
    let mut val = 0u32;
    for b in s.bytes() {
        let u = b.to_ascii_uppercase();
        if !u.is_ascii_uppercase() {
            return None;
        }
        val = val.checked_mul(26)?.checked_add(u32::from(u - b'A') + 1)?;
    }
    let idx = val.checked_sub(1)?;
    (idx < MAX_EXCEL_COLS).then_some(idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_formula_recalculation_circular_detection_and_undo_redo() {
        let mut s = EditSession::new_blank(true);
        assert!(!s.is_dirty());
        assert!(s.workbook().sheets[0].right_to_left);

        // Chained formulas: A1 = 10, A2 = 20, A3 = SUM(A1:A2), B1 = A3 * 2
        s.set_cell_input(0, 0, 0, "10").unwrap();
        s.set_cell_input(0, 1, 0, "20").unwrap();
        s.set_cell_input(0, 2, 0, "=SUM(A1:A2)").unwrap();
        s.set_cell_input(0, 0, 1, "=A3*2").unwrap();
        assert_eq!(s.workbook().sheets[0].get_cell(2, 0).unwrap().value, CellValue::Number(30.0));
        assert_eq!(s.workbook().sheets[0].get_cell(0, 1).unwrap().value, CellValue::Number(60.0));

        // Update A1 -> live cascade updates A3 and B1!
        s.set_cell_input(0, 0, 0, "25").unwrap();
        assert_eq!(s.workbook().sheets[0].get_cell(2, 0).unwrap().value, CellValue::Number(45.0));
        assert_eq!(s.workbook().sheets[0].get_cell(0, 1).unwrap().value, CellValue::Number(90.0));

        // Circular reference detected cleanly without panic.
        let rep = s.set_cell_input(0, 0, 0, "=B1+1").unwrap();
        assert!(rep.cycles_detected > 0);
        assert!(matches!(
            s.workbook().sheets[0].get_cell(0, 0).unwrap().value,
            CellValue::Error(CellError::Circular)
        ));

        // Undo restores non-circular value and cached dependents!
        assert!(s.undo());
        assert_eq!(s.workbook().sheets[0].get_cell(0, 0).unwrap().value, CellValue::Number(25.0));
        assert_eq!(s.workbook().sheets[0].get_cell(0, 1).unwrap().value, CellValue::Number(90.0));
        assert!(s.redo());
        assert!(matches!(
            s.workbook().sheets[0].get_cell(0, 0).unwrap().value,
            CellValue::Error(CellError::Circular)
        ));
    }

    #[test]
    fn row_and_col_insert_delete_shift_formulas_and_invalidate_deleted_targets() {
        let mut s = EditSession::new_blank(false);
        s.set_cell_input(0, 0, 0, "5").unwrap(); // A1
        s.set_cell_input(0, 1, 0, "7").unwrap(); // A2
        s.set_cell_input(0, 2, 0, "=A1+A2").unwrap(); // A3 = 12
        assert_eq!(s.workbook().sheets[0].get_cell(2, 0).unwrap().value, CellValue::Number(12.0));

        // Insert 2 rows before row 1 -> A2 moves to A4, A3 moves to A5 with formula `=A1+A4`!
        s.insert_rows(0, 1, 2).unwrap();
        let moved = s.workbook().sheets[0].get_cell(4, 0).unwrap();
        assert_eq!(moved.formula.as_deref(), Some("A1+A4"));
        assert_eq!(moved.value, CellValue::Number(12.0));

        // Delete row 3 (which holds A4 = 7) -> A5 moves to A4 with formula `=A1+#REF!`!
        s.delete_rows(0, 3, 1).unwrap();
        let broken = s.workbook().sheets[0].get_cell(3, 0).unwrap();
        assert_eq!(broken.formula.as_deref(), Some("A1+#REF!"));
        assert_eq!(broken.value, CellValue::Error(CellError::Ref));
    }

    #[test]
    fn truncated_workbook_refuses_all_mutations() {
        let mut wb = Workbook::new("Trunc", SourceFormat::Xlsx);
        let mut sh = Sheet::new("S1");
        sh.truncated = true;
        wb.sheets.push(sh);
        let mut s = EditSession::from_workbook(wb);
        assert!(s.set_cell_input(0, 0, 0, "1").is_err());
        assert!(s.add_sheet("S2", false).is_err());
        assert!(!s.is_dirty());
        assert_eq!(s.revision(), 0);
    }
}
