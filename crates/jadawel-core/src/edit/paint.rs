// SPDX-License-Identifier: MPL-2.0
//! Copy how cells look, without what is in them.
use super::copy_rules::{CopiedRules, Landing};
use super::*;
use crate::model::{ColumnSpec, RowSpec};
use std::ops::Range;

/// Shown when the formatting of several rows would go on whole columns, or the other way.
pub const PAINT_WHOLE_MESSAGE: &str =
    "The formatting of these cells does not fit whole rows or columns. Select cells instead.";
/// Shown when the formatting would reach past the last row or column.
pub const PAINT_SPACE_MESSAGE: &str = "The copied formatting does not fit here.";
/// Shown when it is of too many cells.
pub const PAINT_SIZE_MESSAGE: &str = "Too many cells are selected to copy their formatting.";

/// How copied cells look: their formats, their merged cells and their formatting rules, and
/// the sizes of whole rows or columns. It stays as it was copied when the cells change.
#[derive(Debug, Clone)]
pub struct CellLook {
    rows: u32,
    cols: u32,
    /// Whole columns (`true`) or rows.
    whole: Option<bool>,
    styles: Vec<CellStyle>,
    /// The format of each cell, row by row. Of whole columns or rows, of each one of them.
    cells: Vec<usize>,
    /// Cells of whole columns or rows with another format, by place in the copy.
    others: Vec<((u32, u32), usize)>,
    /// The size of each column or row that has its own.
    sizes: Vec<Option<f32>>,
    /// Rows with a format or a height of their own. Only of the whole sheet.
    rows_own: Vec<OwnRow>,
    merges: Vec<MergedRange>,
    rules: CopiedRules,
}

#[derive(Debug, Clone, Copy)]
struct OwnRow {
    row: u32,
    style: Option<usize>,
    height: Option<f32>,
}

/// What painting did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaintReport {
    /// From the first to the last cell that was painted.
    pub range: MergedRange,
    /// Merged cells that could not be made, because they would hide something.
    pub merges_left: usize,
    /// None were made, because there would be too many.
    pub too_many_merges: bool,
    /// Formatting rules that could not go along.
    pub rules_left: usize,
    /// The cells keep the formatting rules they had, because these could not be changed.
    pub rules_kept: bool,
}

/// The rows and columns to paint, each with its place in the order.
struct Target {
    rows: Vec<u32>,
    cols: Range<u32>,
    range: MergedRange,
}

fn refuse<T>(message: &str) -> Result<T> {
    Err(JadawelError::MalformedContent(message.into()))
}

/// The number of each format of a copy.
#[derive(Default)]
struct Styles {
    all: Vec<CellStyle>,
    known: HashMap<usize, usize>,
}

impl Styles {
    fn number(&mut self, wb: &Workbook, id: usize) -> usize {
        *self.known.entry(id).or_insert_with(|| {
            self.all.push(wb.style(id).clone());
            self.all.len() - 1
        })
    }
}

/// Merged cells that are wholly in the range and on its rows, by place in the copy.
fn merges_in(
    sheet: &Sheet,
    range: MergedRange,
    place: impl Fn(u32) -> Option<u32>,
) -> Vec<MergedRange> {
    let merges = sheet.merged_cells.iter().filter(|m| {
        range.contains(m.start_row, m.start_col) && range.contains(m.end_row, m.end_col)
    });
    let merges = merges.filter_map(|m| {
        let (first, last) = (place(m.start_row)?, place(m.end_row)?);
        // Nothing is hidden within it.
        (last - first == m.end_row - m.start_row).then(|| MergedRange {
            start_row: first,
            start_col: m.start_col - range.start_col,
            end_row: last,
            end_col: m.end_col - range.start_col,
        })
    });
    merges
        .filter(|m| (m.start_row, m.start_col) != (m.end_row, m.end_col))
        .collect()
}

impl CellLook {
    /// How the cells of a range look. Rows that a filter hides are left out.
    pub fn of(wb: &Workbook, sheet_idx: usize, range: MergedRange) -> Result<Self> {
        let Some(sheet) = wb.sheets.get(sheet_idx) else {
            return refuse("sheet index out of bounds");
        };
        let range = size::over_hidden_edges(sheet, range);
        let by_col = size::is_all_rows(&(range.start_row..=range.end_row));
        let by_row = size::is_all_cols(&(range.start_col..=range.end_col));
        if by_col || by_row {
            return Self::of_lines(wb, sheet_idx, range, by_col);
        }
        let rows: Vec<u32> = (range.start_row..=range.end_row)
            .filter(|&row| !sheet.filtered_out(row))
            .collect();
        let cols = range.end_col - range.start_col + 1;
        if rows.len() as u64 * u64::from(cols) > MAX_RANGE_EDIT_CELLS as u64 {
            return refuse(PAINT_SIZE_MESSAGE);
        }
        if rows.is_empty() {
            return refuse("Select a visible row.");
        }
        let mut styles = Styles::default();
        let mut cells = Vec::with_capacity(rows.len() * cols as usize);
        for &row in &rows {
            for col in range.start_col..=range.end_col {
                cells.push(styles.number(wb, format::base_style(wb, sheet, row, col)));
            }
        }
        let place = |row: u32| rows.binary_search(&row).ok().map(|at| at as u32);
        let rules = CopiedRules::of(wb, sheet_idx, range, |first, last| {
            let start = rows.partition_point(|&row| row < first) as u32;
            let end = rows.partition_point(|&row| row <= last) as u32;
            (start < end).then(|| (start, end - 1))
        });
        Ok(Self {
            rows: rows.len() as u32,
            cols,
            whole: None,
            styles: styles.all,
            cells,
            others: Vec::new(),
            sizes: Vec::new(),
            rows_own: Vec::new(),
            merges: merges_in(sheet, range, place),
            rules,
        })
    }

    /// Of whole columns or rows, whose empty cells have a format too.
    fn of_lines(wb: &Workbook, sheet_idx: usize, range: MergedRange, by_col: bool) -> Result<Self> {
        let sheet = &wb.sheets[sheet_idx];
        let is_sheet = by_col && size::is_all_cols(&(range.start_col..=range.end_col));
        // A hidden line may have the size 0, which is not its own.
        let shown_size = |size: &f32| *size > 0.0;
        let (rows, cols) = (
            range.start_row..=range.end_row,
            range.start_col..=range.end_col,
        );
        let mut styles = Styles::default();
        let mut line = |id: Option<usize>| {
            let id = id.filter(|&id| id < wb.styles.len());
            styles.number(wb, id.unwrap_or(0))
        };
        let (cells, sizes): (Vec<usize>, Vec<Option<f32>>) = if by_col {
            let specs = cols.clone().map(|col| sheet.columns.get(&col));
            specs
                .map(|spec| {
                    let style = line(spec.and_then(|spec| spec.default_style_id));
                    (
                        style,
                        spec.and_then(|spec| spec.width_px).filter(shown_size),
                    )
                })
                .unzip()
        } else {
            if rows.clone().count() > MAX_RANGE_EDIT_CELLS {
                return refuse(PAINT_SIZE_MESSAGE);
            }
            let rows = rows.clone().filter(|&row| !sheet.filtered_out(row));
            rows.map(|row| {
                let spec = sheet.rows.get(&row);
                let style = line(spec.and_then(|spec| spec.default_style_id));
                let own = spec.filter(|spec| !spec.fitted);
                (
                    style,
                    own.and_then(|spec| spec.height_px).filter(shown_size),
                )
            })
            .unzip()
        };
        if cells.is_empty() {
            return refuse("Select a visible row.");
        }
        let mut rows_own = Vec::new();
        if is_sheet {
            for (&row, spec) in &sheet.rows {
                if sheet.filtered_out(row) {
                    continue;
                }
                let height = spec.height_px.filter(|_| !spec.fitted).filter(shown_size);
                let style = spec.default_style_id.filter(|&id| id < wb.styles.len());
                let style = style.map(|id| styles.number(wb, id));
                if style.is_some() || height.is_some() {
                    rows_own.push(OwnRow { row, style, height });
                }
            }
        }
        let row_style: HashMap<u32, usize> = rows_own
            .iter()
            .filter_map(|own| own.style.map(|style| (own.row, style)))
            .collect();
        // Cells with a format of their own, or that of a line in the other direction.
        let mut at: BTreeSet<(u32, u32)> = sheet
            .cells
            .scan_range((range.start_row, 0)..=(range.end_row, u32::MAX))
            .map(|(&at, _)| at)
            .filter(|(_, col)| cols.contains(col))
            .collect();
        if by_col {
            let has_style = |spec: &RowSpec| spec.default_style_id.is_some();
            for (&row, spec) in &sheet.rows {
                if is_sheet || !has_style(spec) {
                    continue;
                }
                at.extend(cols.clone().map(|col| (row, col)));
                if at.len() > MAX_RANGE_EDIT_CELLS {
                    return refuse(PAINT_SIZE_MESSAGE);
                }
            }
        } else {
            let has_style = |spec: &ColumnSpec| spec.default_style_id.is_some();
            let plain = |row: &u32| {
                let spec = sheet.rows.get(row);
                spec.is_none_or(|spec| spec.default_style_id.is_none())
            };
            for (&col, spec) in &sheet.columns {
                if !has_style(spec) {
                    continue;
                }
                at.extend(rows.clone().filter(plain).map(|row| (row, col)));
                if at.len() > MAX_RANGE_EDIT_CELLS {
                    return refuse(PAINT_SIZE_MESSAGE);
                }
            }
        }
        let shown: Vec<u32> = if by_col {
            Vec::new()
        } else {
            let rows = rows.clone();
            rows.filter(|&row| !sheet.filtered_out(row)).collect()
        };
        // Rows of whole columns stay in their place.
        let place = |row: u32| match by_col {
            true => (!sheet.filtered_out(row)).then_some(row),
            false => shown.binary_search(&row).ok().map(|at| at as u32),
        };
        let mut others = Vec::new();
        for (row, col) in at {
            let Some(at) = place(row) else { continue };
            let key = (at, col - range.start_col);
            let style = styles.number(wb, format::base_style(wb, sheet, row, col));
            let line = if by_col { key.1 } else { key.0 };
            let own = row_style.get(&row).copied();
            let own = own.unwrap_or(cells[line as usize]);
            if style != own {
                others.push((key, style));
            }
        }
        let rules = CopiedRules::of(wb, sheet_idx, range, |first, last| {
            if by_col {
                return Some((first, last));
            }
            let start = shown.partition_point(|&row| row < first) as u32;
            let end = shown.partition_point(|&row| row <= last) as u32;
            (start < end).then(|| (start, end - 1))
        });
        let count = cells.len() as u32;
        Ok(Self {
            rows: if by_col { MAX_EXCEL_ROWS } else { count },
            cols: if by_col { count } else { MAX_EXCEL_COLS },
            whole: Some(by_col),
            styles: styles.all,
            cells,
            others,
            sizes,
            rows_own,
            merges: merges_in(sheet, range, place),
            rules,
        })
    }

    /// Whether this is of whole columns (`true`) or rows.
    pub fn whole(&self) -> Option<bool> {
        self.whole
    }

    /// The rows and columns to paint: as many as were copied for one cell, and otherwise
    /// what is selected.
    fn target(&self, sheet: &Sheet, selection: MergedRange, whole: Option<bool>) -> Result<Target> {
        let one = (selection.start_row, selection.start_col)
            == (selection.end_row, selection.end_col)
            || sheet.merged_cells.contains(&selection);
        let is_one_cell = (self.rows, self.cols) == (1, 1);
        let one_col = one || selection.start_col == selection.end_col;
        let one_row = one || selection.start_row == selection.end_row;
        let as_copied = |first: u32, last: u32, count: u32, grows: bool, limit: u32| {
            if !grows {
                return Ok(first..last + 1);
            }
            match first.checked_add(count).filter(|&end| end <= limit) {
                Some(end) => Ok(first..end),
                None => refuse(PAINT_SPACE_MESSAGE),
            }
        };
        let as_selected = selection.start_row..selection.end_row + 1;
        let across = |grows: bool| {
            let (first, last) = (selection.start_col, selection.end_col);
            as_copied(first, last, self.cols, grows, MAX_EXCEL_COLS)
        };
        let (rows, cols) = match (self.whole, whole) {
            (Some(true), _) | (_, Some(true)) => (0..MAX_EXCEL_ROWS, across(one_col)?),
            (Some(false), _) | (_, Some(false)) => (as_selected, 0..MAX_EXCEL_COLS),
            (None, None) => (as_selected, across(one && !is_one_cell)?),
        };
        let shown = |rows: Range<u32>| rows.filter(move |&row| !sheet.filtered_out(row));
        // A filter hides rows, so the next ones that show are taken.
        let grows = match self.whole {
            Some(true) => false,
            Some(false) => one_row,
            None => match whole {
                Some(true) => false,
                Some(false) => one_row,
                None => one && !is_one_cell,
            },
        };
        let rows: Vec<u32> = if grows {
            let rows: Vec<u32> = shown(rows.start..MAX_EXCEL_ROWS)
                .take(self.rows as usize)
                .collect();
            if rows.len() < self.rows as usize {
                return refuse(PAINT_SPACE_MESSAGE);
            }
            rows
        } else {
            shown(rows).collect()
        };
        let (Some(&first), Some(&last)) = (rows.first(), rows.last()) else {
            return refuse("Select a visible row.");
        };
        // Of whole columns, all rows, also when a filter hides the last ones.
        let is_all = self.whole == Some(true) || whole == Some(true);
        let (start_row, end_row) = if is_all {
            (0, MAX_EXCEL_ROWS - 1)
        } else {
            (first, last)
        };
        let range = MergedRange {
            start_row,
            start_col: cols.start,
            end_row,
            end_col: cols.end - 1,
        };
        Ok(Target { rows, cols, range })
    }
}

impl EditSession {
    /// Give the selected cells the look of copied ones, in one undo step. What is in the
    /// cells stays. One cell stands for as many as were copied; a larger selection is
    /// filled, again and again if it has to be.
    ///
    /// Rows that a filter hides are not changed. Merged cells that are there stay.
    pub fn paint(
        &mut self,
        sheet_idx: usize,
        selection: MergedRange,
        look: &CellLook,
    ) -> Result<PaintReport> {
        self.require_unprotected(sheet_idx)?;
        self.ensure_editable()?;
        self.check_coords(sheet_idx, selection.start_row, selection.start_col)?;
        self.check_coords(sheet_idx, selection.end_row, selection.end_col)?;
        self.as_one_step(|edit| {
            let before = edit.wb.styles.len();
            let report = edit.paint_cells(sheet_idx, selection, look)?;
            let after = edit.wb.styles.len();
            if after > before && after > format::MAX_CELL_FORMATS {
                return Err(format::too_many_formats());
            }
            if edit.total_cells() > edit.wb.max_cells() {
                return Err(JadawelError::SecurityLimit(
                    "workbook cell budget exceeded".to_string(),
                ));
            }
            Ok(report)
        })
    }

    fn paint_cells(
        &mut self,
        sheet_idx: usize,
        selection: MergedRange,
        look: &CellLook,
    ) -> Result<PaintReport> {
        let sheet = &self.wb.sheets[sheet_idx];
        let selection = size::over_hidden_edges(sheet, selection);
        let all_rows = size::is_all_rows(&(selection.start_row..=selection.end_row));
        let all_cols = size::is_all_cols(&(selection.start_col..=selection.end_col));
        let whole = match (all_rows, all_cols) {
            (true, true) => Some(look.whole.unwrap_or(look.rows == 1)),
            (true, false) => Some(true),
            (false, true) => Some(false),
            (false, false) => None,
        };
        // Whole columns get one format each, so the rows of a pattern have no place there.
        let fits = match (look.whole, whole) {
            (None, Some(true)) => look.rows == 1,
            (None, Some(false)) => look.cols == 1,
            (Some(copied), Some(whole)) => copied == whole,
            (_, None) => true,
        };
        if !fits {
            return refuse(PAINT_WHOLE_MESSAGE);
        }
        let target = look.target(sheet, selection, whole)?;
        let landing = Landing {
            skipped: Vec::new(),
            rows: (0..).zip(target.rows.iter().copied()).collect(),
            cols: (0..).zip(target.cols.clone()).collect(),
            height: look.rows,
            width: look.cols,
        };
        let landing = match look.whole {
            // The rows of whole columns keep their numbers.
            Some(true) => Landing {
                rows: target.rows.iter().map(|&row| (row, row)).collect(),
                ..landing
            },
            _ => landing,
        };
        let rules = self.plan_rules(sheet_idx, &look.rules, &landing);
        let (rules_left, rules_kept) = (rules.left, rules.kept);

        match look.whole.or(whole) {
            Some(by_col) => self.paint_lines(sheet_idx, &target, look, by_col)?,
            None => self.paint_each(sheet_idx, &target, look)?,
        }
        rules.put(&mut self.wb, sheet_idx);
        let merges_left = self.paint_merges(sheet_idx, &landing, target.range, look);
        let too_many_merges = merges_left.is_none();
        self.refit_rows(sheet_idx, target.range.start_row..=target.range.end_row);
        recompute_sheet_extents(&mut self.wb.sheets[sheet_idx]);
        Ok(PaintReport {
            range: target.range,
            merges_left: merges_left.unwrap_or(0),
            too_many_merges,
            rules_left,
            rules_kept,
        })
    }

    /// The number of a copied format here, for a cell that has `old`.
    fn painted(
        &mut self,
        look: &CellLook,
        style: usize,
        old: usize,
        known: &mut HashMap<(usize, bool), usize>,
    ) -> usize {
        // The mark that keeps typed text from becoming a number belongs to that text.
        let quoted = self.wb.style(old).quote_prefix;
        *known.entry((style, quoted)).or_insert_with(|| {
            let mut next = look.styles[style].clone();
            next.quote_prefix = quoted;
            self.intern_style(next)
        })
    }

    fn paint_each(&mut self, sheet_idx: usize, target: &Target, look: &CellLook) -> Result<()> {
        if target.rows.len() * target.cols.len() > MAX_RANGE_EDIT_CELLS {
            return refuse(PAINT_SIZE_MESSAGE);
        }
        self.push_undo_checkpoint();
        let mut known = HashMap::new();
        for (i, &row) in target.rows.iter().enumerate() {
            let from = i % look.rows as usize * look.cols as usize;
            let mut points = 0f32;
            for (j, col) in target.cols.clone().enumerate() {
                let style = look.cells[from + j % look.cols as usize];
                let sheet = &self.wb.sheets[sheet_idx];
                let old = format::base_style(&self.wb, sheet, row, col);
                points = points.max(look.styles[style].font.size_pt);
                let id = self.painted(look, style, old, &mut known);
                self.set_style_id(sheet_idx, row, col, id);
            }
            if points > CellStyle::default().font.size_pt {
                format::grow_rows(&mut self.wb.sheets[sheet_idx], row..=row, points);
            }
        }
        Ok(())
    }

    /// Whole columns (`by_col`) or rows, with the format that their empty cells get.
    fn paint_lines(
        &mut self,
        sheet_idx: usize,
        target: &Target,
        look: &CellLook,
        by_col: bool,
    ) -> Result<()> {
        let count = look.cells.len();
        let tiles = |lines: usize| lines.div_ceil(count);
        let lines = if by_col {
            target.cols.len()
        } else {
            target.rows.len()
        };
        if look.others.len().saturating_mul(tiles(lines)) > MAX_RANGE_EDIT_CELLS {
            return refuse(PAINT_SIZE_MESSAGE);
        }
        // The place in the copy of a column or row.
        let place = |line: u32| {
            let at = if by_col {
                (line - target.cols.start) as usize
            } else {
                target.rows.binary_search(&line).unwrap_or(0)
            };
            at % count
        };
        let mut known = HashMap::new();
        self.restyle_lines(sheet_idx, target.range, by_col, |edit, old, (row, col)| {
            let line = if by_col { col } else { row };
            // Formats of rows would hide those of the columns.
            let style = look.cells[place(line?)];
            Some(edit.painted(look, style, old, &mut known))
        })?;
        for (i, line) in (0..lines).zip(if by_col {
            target.cols.clone().collect::<Vec<_>>()
        } else {
            target.rows.clone()
        }) {
            let Some(&size) = look.sizes.get(i % count) else {
                break;
            };
            let sheet = &mut self.wb.sheets[sheet_idx];
            if by_col {
                let spec = sheet.columns.entry(line).or_default();
                (spec.width_px, spec.fitted) = (size, false);
            } else if size.is_some() {
                let spec = sheet.rows.entry(line).or_default();
                (spec.height_px, spec.fitted) = (size, false);
            } else if let Some(spec) = sheet.rows.get_mut(&line) {
                // Back to the height that its contents need.
                if !spec.fitted && !spec.hidden {
                    spec.height_px = None;
                }
            }
            if !by_col {
                let points = look.styles[look.cells[i % count]].font.size_pt;
                if points > CellStyle::default().font.size_pt {
                    format::grow_rows(sheet, line..=line, points);
                }
            }
        }
        self.paint_own_rows(sheet_idx, target, look, &mut known)?;
        for start in (0..lines).step_by(count) {
            for &((row, col), style) in &look.others {
                let (row, col) = if by_col {
                    (Some(row), Some(target.cols.start + start as u32 + col))
                } else {
                    let row = target.rows.get(start + row as usize).copied();
                    (row, Some(col))
                };
                let at = row.zip(col).filter(|&(_, col)| target.cols.contains(&col));
                let Some((row, col)) = at else { continue };
                let sheet = &self.wb.sheets[sheet_idx];
                if sheet.filtered_out(row) {
                    continue;
                }
                let old = format::base_style(&self.wb, sheet, row, col);
                let id = self.painted(look, style, old, &mut known);
                self.set_style_id(sheet_idx, row, col, id);
            }
        }
        Ok(())
    }

    /// The rows of a whole sheet, whose formats are over those of its columns.
    fn paint_own_rows(
        &mut self,
        sheet_idx: usize,
        target: &Target,
        look: &CellLook,
        known: &mut HashMap<(usize, bool), usize>,
    ) -> Result<()> {
        let is_sheet = size::is_all_cols(&(target.cols.start..=target.cols.end - 1));
        if look.cols < MAX_EXCEL_COLS || look.whole != Some(true) {
            return Ok(());
        }
        if is_sheet {
            for spec in self.wb.sheets[sheet_idx].rows.values_mut() {
                if !spec.fitted && !spec.hidden {
                    spec.height_px = None;
                }
            }
        } else if look.rows_own.len() * target.cols.len() > MAX_RANGE_EDIT_CELLS {
            return refuse(PAINT_SIZE_MESSAGE);
        }
        for own in &look.rows_own {
            let row = own.row;
            if self.wb.sheets[sheet_idx].filtered_out(row) {
                continue;
            }
            if let Some(height) = own.height.filter(|_| is_sheet) {
                let spec = self.wb.sheets[sheet_idx].rows.entry(row).or_default();
                (spec.height_px, spec.fitted) = (Some(height), false);
            }
            let Some(style) = own.style else { continue };
            let cols: Vec<u32> = if is_sheet {
                let id = self.painted(look, style, 0, known);
                let sheet = &mut self.wb.sheets[sheet_idx];
                sheet.rows.entry(row).or_default().default_style_id = Some(id);
                let cells = sheet.cells.range((row, 0)..=(row, u32::MAX));
                cells.map(|(at, _)| at.1).collect()
            } else {
                target.cols.clone().collect()
            };
            for col in cols {
                let old = format::base_style(&self.wb, &self.wb.sheets[sheet_idx], row, col);
                let id = self.painted(look, style, old, known);
                self.set_style_id(sheet_idx, row, col, id);
            }
        }
        Ok(())
    }

    /// Merge cells as in the copy, where that hides nothing. Returns how many it could not,
    /// or `None` when there would be too many.
    fn paint_merges(
        &mut self,
        sheet_idx: usize,
        landing: &Landing,
        target: MergedRange,
        look: &CellLook,
    ) -> Option<usize> {
        if look.merges.is_empty() {
            return Some(0);
        }
        let &(last_row, _) = landing.rows.last()?;
        // Whole columns would get one in each row.
        let across = (landing.cols.len() as u64).div_ceil(u64::from(landing.width));
        let down = u64::from(last_row / landing.height + 1);
        if down * across * look.merges.len() as u64 > MAX_RANGE_EDIT_CELLS as u64 {
            return None;
        }
        let row_at = |number: u32| {
            let at = landing.rows.binary_search_by_key(&number, |line| line.0);
            at.ok().map(|at| landing.rows[at].1)
        };
        let sheet = &self.wb.sheets[sheet_idx];
        let (mut merges, mut left) = (Vec::new(), 0);
        for top in (0..=last_row).step_by(landing.height as usize) {
            for start in (0..landing.cols.len() as u32).step_by(landing.width as usize) {
                for m in &look.merges {
                    let first_col = target.start_col + start + m.start_col;
                    let end_col = target.start_col + start + m.end_col;
                    let rows = row_at(top + m.start_row).zip(row_at(top + m.end_row));
                    // Only a part of the copy is there at the end of the selection.
                    let Some((start_row, end_row)) = rows.filter(|_| end_col <= target.end_col)
                    else {
                        continue;
                    };
                    let merge = MergedRange {
                        start_row,
                        start_col: first_col,
                        end_row,
                        end_col,
                    };
                    if sheet.merged_cells.contains(&merge) {
                        continue;
                    }
                    let is_whole = end_row - start_row == m.end_row - m.start_row;
                    if is_whole && can_merge(sheet, merge) {
                        merges.push(merge);
                    } else {
                        left += 1;
                    }
                }
            }
        }
        self.wb.sheets[sheet_idx].merged_cells.extend(merges);
        Some(left)
    }
}

/// Whether merging these cells hides nothing, and tears nothing apart.
fn can_merge(sheet: &Sheet, merge: MergedRange) -> bool {
    let meets = |other: MergedRange| ranges_intersect(other, merge);
    let is_free = |(&(row, col), cell): (&(u32, u32), &Cell)| {
        let is_first = (row, col) == (merge.start_row, merge.start_col);
        let is_empty = cell.value.is_empty() && cell.formula.is_none() && cell.hyperlink.is_none();
        !merge.contains(row, col)
            || (cell.array_range.is_none() && cell.spill.is_none() && (is_first || is_empty))
    };
    !sheet.merged_cells.iter().any(|&other| meets(other))
        && !sheet.tables.iter().any(|table| meets(table.range))
        && check_opaque_table_collision(sheet, |table| table.range_hint.is_none_or(meets)).is_ok()
        && sheet
            .cells
            .scan_range((merge.start_row, 0)..=(merge.end_row, u32::MAX))
            .all(|(at, cell)| is_free((at, &cell)))
}
