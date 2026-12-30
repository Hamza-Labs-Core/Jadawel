// SPDX-License-Identifier: MPL-2.0
//! Borders of a range, number formats, and the row height that a larger font needs.
use super::*;
use crate::model::{
    BorderEdge, BorderLineStyle, Borders, RowSpec, MAX_FONT_SIZE_PT, MIN_FONT_SIZE_PT,
};
use std::collections::HashMap;

/// Shown for a number format that Excel would refuse.
pub const NUMBER_FORMAT_MESSAGE: &str = "This number format is not valid.";
/// Excel's tallest row, 409.5 points.
const MAX_ROW_PX: f32 = 546.0;

/// The lines to draw on a range. `None` leaves a line as it is, and an edge without a
/// style removes it. Left and right are the sides on the screen, also in a sheet that
/// runs from right to left.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BorderPatch {
    pub left: Option<BorderEdge>,
    pub right: Option<BorderEdge>,
    pub top: Option<BorderEdge>,
    pub bottom: Option<BorderEdge>,
    pub inside_horizontal: Option<BorderEdge>,
    pub inside_vertical: Option<BorderEdge>,
}

impl BorderPatch {
    pub fn outside(edge: BorderEdge) -> Self {
        Self {
            left: Some(edge),
            right: Some(edge),
            top: Some(edge),
            bottom: Some(edge),
            ..Self::default()
        }
    }

    pub fn inside(edge: BorderEdge) -> Self {
        Self {
            inside_horizontal: Some(edge),
            inside_vertical: Some(edge),
            ..Self::default()
        }
    }

    pub fn all(edge: BorderEdge) -> Self {
        Self {
            inside_horizontal: Some(edge),
            inside_vertical: Some(edge),
            ..Self::outside(edge)
        }
    }

    /// Without any line.
    pub fn none() -> Self {
        Self::all(BorderEdge::default())
    }
}

/// Excel's limit for a workbook.
pub(super) const MAX_CELL_FORMATS: usize = 64_000;
/// Shown when a change would bring the workbook over it.
pub const CELL_FORMATS_MESSAGE: &str =
    "This workbook would have more cell formats than Excel can keep. Use formats that it already has.";

pub(super) fn too_many_formats() -> JadawelError {
    JadawelError::MalformedContent(CELL_FORMATS_MESSAGE.into())
}

/// A size that Excel takes: from 1 to 409 points, in halves.
pub fn font_size(points: f32) -> Option<f32> {
    let rounded = (points * 2.0).round() / 2.0;
    (points.is_finite() && (MIN_FONT_SIZE_PT..=MAX_FONT_SIZE_PT).contains(&rounded))
        .then_some(rounded)
}

/// Whether Excel opens a workbook with this number format.
pub fn number_format_is_valid(code: &str) -> bool {
    crate::number_code::is_valid(&crate::write::excel_format::code(code))
}

/// The row height that shows one line of this size, in logical pixels.
pub(super) fn line_height(points: f32) -> f32 {
    ((points * 1.7).ceil() + 1.0).min(MAX_ROW_PX)
}

/// The style of a cell that does not exist yet: of its row, or else of its column.
pub(super) fn base_style(wb: &Workbook, sheet: &Sheet, row: u32, col: u32) -> usize {
    sheet
        .get_cell(row, col)
        .map(|cell| cell.style_id)
        .or_else(|| sheet.empty_style(row, col))
        .filter(|&id| id < wb.styles.len())
        .unwrap_or(0)
}

/// Rows without room for text of this size grow, as in Excel, unless they have a height
/// of their own. No row gets smaller.
pub(super) fn grow_rows(sheet: &mut Sheet, rows: std::ops::RangeInclusive<u32>, points: f32) {
    let needed = line_height(points);
    if needed <= sheet.default_row_height_px && sheet.rows.is_empty() {
        return;
    }
    for row in rows {
        let own = |spec: &RowSpec| spec.height_px.is_some() && !spec.fitted;
        if sheet.is_row_hidden(row)
            || sheet.rows.get(&row).is_some_and(own)
            || sheet.row_height_px(row) >= needed
        {
            continue;
        }
        let spec = sheet.rows.entry(row).or_default();
        spec.height_px = Some(needed);
        spec.fitted = true;
    }
}

fn check_new_cells(count: usize) -> Result<()> {
    if count > MAX_RANGE_EDIT_CELLS {
        return Err(JadawelError::SecurityLimit(
            "styled range exceeds maximum cell count".to_string(),
        ));
    }
    Ok(())
}

/// What a range command does to the lines of one cell.
#[derive(Default, Clone, Copy)]
struct Sides {
    left: Option<BorderEdge>,
    right: Option<BorderEdge>,
    top: Option<BorderEdge>,
    bottom: Option<BorderEdge>,
}

impl Sides {
    fn apply_to(self, borders: &mut Borders) {
        for (side, edge) in [
            (&mut borders.left, self.left),
            (&mut borders.right, self.right),
            (&mut borders.top, self.top),
            (&mut borders.bottom, self.bottom),
        ] {
            if let Some(edge) = edge {
                *side = edge;
            }
        }
    }
}

impl EditSession {
    /// Run a command that gives cells other formats. Nothing changes when the workbook would
    /// get more of them than Excel can keep.
    pub(super) fn within_formats(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let before = self.wb.styles.len();
        // A command makes less than 30 formats out of each that there is. With several areas
        // the step looks at it once, at the end.
        if before < MAX_CELL_FORMATS / 32 || self.in_step {
            return run(self);
        }
        self.as_one_step(|edit| {
            run(edit)?;
            edit.check_formats(before)
        })
    }

    /// Whether Excel can keep all formats, when there were so many before.
    pub(super) fn check_formats(&self, before: usize) -> Result<()> {
        let after = self.wb.styles.len();
        if after > before && after > MAX_CELL_FORMATS {
            return Err(too_many_formats());
        }
        Ok(())
    }

    /// Set the lines around and between the cells of a range, in one undo step. Rows
    /// that a filter hides stay as they are, and a merged cell is one cell.
    pub fn set_range_borders(
        &mut self,
        sheet_idx: usize,
        range: MergedRange,
        patch: &BorderPatch,
    ) -> Result<()> {
        self.check_permission(sheet_idx, crate::edit::SheetPermission::FormatCells)?;
        self.within_formats(|edit| edit.draw_borders(sheet_idx, range, patch))
    }

    fn draw_borders(
        &mut self,
        sheet_idx: usize,
        range: MergedRange,
        patch: &BorderPatch,
    ) -> Result<()> {
        self.check_coords(sheet_idx, range.start_row, range.start_col)?;
        let sheet = &self.wb.sheets[sheet_idx];
        // A merged cell is inside as a whole or not at all.
        let mut range = range;
        while let Some(merge) = sheet.merged_cells.iter().find(|m| {
            ranges_intersect(**m, range)
                && (m.start_row < range.start_row
                    || m.end_row > range.end_row
                    || m.start_col < range.start_col
                    || m.end_col > range.end_col)
        }) {
            range.start_row = range.start_row.min(merge.start_row);
            range.end_row = range.end_row.max(merge.end_row);
            range.start_col = range.start_col.min(merge.start_col);
            range.end_col = range.end_col.max(merge.end_col);
        }
        self.check_style_range(sheet_idx, range)?;

        let sheet = &self.wb.sheets[sheet_idx];
        let mut patch = *patch;
        if sheet.right_to_left {
            std::mem::swap(&mut patch.left, &mut patch.right);
        }
        let rows: Vec<u32> = (range.start_row..=range.end_row)
            .filter(|&r| !sheet.filtered_out(r))
            .collect();
        let (Some(&first), Some(&last)) = (rows.first(), rows.last()) else {
            return Ok(());
        };
        let mut merged = HashMap::new();
        for m in &sheet.merged_cells {
            if ranges_intersect(*m, range) {
                for r in m.start_row..=m.end_row {
                    for c in m.start_col..=m.end_col {
                        merged.insert((r, c), *m);
                    }
                }
            }
        }

        let no_line = Some(BorderEdge::default());
        let mut changes: Vec<((u32, u32), Sides)> = Vec::new();
        for &r in &rows {
            for c in range.start_col..=range.end_col {
                let mut sides = Sides {
                    left: if c == range.start_col {
                        patch.left
                    } else {
                        patch.inside_vertical
                    },
                    right: if c == range.end_col {
                        patch.right
                    } else {
                        patch.inside_vertical
                    },
                    top: if r == first {
                        patch.top
                    } else {
                        patch.inside_horizontal
                    },
                    bottom: if r == last {
                        patch.bottom
                    } else {
                        patch.inside_horizontal
                    },
                };
                if let Some(m) = merged.get(&(r, c)) {
                    // Nothing shows between the parts of a merged cell. A line that an
                    // app put there would come back when the cell is split.
                    if c > m.start_col {
                        sides.left = no_line;
                    }
                    if c < m.end_col {
                        sides.right = no_line;
                    }
                    if r > m.start_row && r != first {
                        sides.top = no_line;
                    }
                    if r < m.end_row && r != last {
                        sides.bottom = no_line;
                    }
                }
                changes.push(((r, c), sides));
            }
        }

        // The cell next to the range has the same line as its own. It must not stay
        // under the new one.
        let mut around: Vec<((u32, u32), Sides)> = Vec::new();
        let anchor = |r: u32, c: u32| {
            let m = sheet.merged_range_at(r, c);
            m.map(|m| (m.start_row, m.start_col))
        };
        let mut clear = |r: u32, c: u32, sides: Sides| {
            for at in std::iter::once((r, c)).chain(anchor(r, c)) {
                if sheet.get_cell(at.0, at.1).is_some() {
                    around.push((at, sides));
                }
            }
        };
        let shown = |r: &u32| !sheet.filtered_out(*r);
        if patch.top.is_some() {
            if let Some(above) = (0..first).rev().take(MAX_RANGE_EDIT_CELLS).find(shown) {
                for c in range.start_col..=range.end_col {
                    let bottom = no_line;
                    clear(
                        above,
                        c,
                        Sides {
                            bottom,
                            ..Sides::default()
                        },
                    );
                }
            }
        }
        if patch.bottom.is_some() {
            let below = (last + 1..MAX_EXCEL_ROWS).take(MAX_RANGE_EDIT_CELLS);
            if let Some(below) = { below }.find(shown) {
                for c in range.start_col..=range.end_col {
                    let top = no_line;
                    clear(
                        below,
                        c,
                        Sides {
                            top,
                            ..Sides::default()
                        },
                    );
                }
            }
        }
        for &r in &rows {
            if patch.left.is_some() && range.start_col > 0 {
                let right = no_line;
                clear(
                    r,
                    range.start_col - 1,
                    Sides {
                        right,
                        ..Sides::default()
                    },
                );
            }
            if patch.right.is_some() && range.end_col + 1 < MAX_EXCEL_COLS {
                let left = no_line;
                clear(
                    r,
                    range.end_col + 1,
                    Sides {
                        left,
                        ..Sides::default()
                    },
                );
            }
        }
        changes.extend(around);

        self.push_undo_checkpoint();
        let mut known: HashMap<(usize, [Option<BorderEdge>; 4]), usize> = HashMap::new();
        for ((r, c), sides) in changes {
            let old = base_style(&self.wb, &self.wb.sheets[sheet_idx], r, c);
            let key = (old, [sides.left, sides.right, sides.top, sides.bottom]);
            let id = if let Some(&id) = known.get(&key) {
                id
            } else {
                let mut style = self.wb.style(old).clone();
                sides.apply_to(&mut style.borders);
                let id = self.intern_style(style);
                known.insert(key, id);
                id
            };
            self.set_style_id(sheet_idx, r, c, id);
        }
        Ok(())
    }

    /// Format whole rows or columns: the cells they have, and the style that the empty
    /// ones get. A filter leaves the rows that it hides as they are.
    pub(super) fn set_axis_style(
        &mut self,
        sheet_idx: usize,
        range: MergedRange,
        patch: &StylePatch,
    ) -> Result<()> {
        let mut known: HashMap<usize, usize> = HashMap::new();
        let by_col = size::is_all_rows(&(range.start_row..=range.end_row));
        self.restyle_lines(sheet_idx, range, by_col, |session, old, _| {
            let id = *known.entry(old).or_insert_with(|| {
                let mut style = session.wb.style(old).clone();
                patch.apply_to(&mut style);
                session.intern_style(style)
            });
            Some(id)
        })
    }

    /// Give whole columns (`by_col`) or rows, and the cells they have, another style.
    /// `restyle` gets the one that there is, and the row and column. A line has only one of
    /// these, and may get no style.
    pub(super) fn restyle_lines(
        &mut self,
        sheet_idx: usize,
        range: MergedRange,
        by_col: bool,
        mut restyle: impl FnMut(&mut Self, usize, (Option<u32>, Option<u32>)) -> Option<usize>,
    ) -> Result<()> {
        self.ensure_editable()?;
        let sheet = &self.wb.sheets[sheet_idx];
        let rows = range.start_row..=range.end_row;
        let cols = range.start_col..=range.end_col;
        let every = by_col && size::is_all_cols(&cols);

        let mut cells: Vec<(u32, u32)> = sheet
            .cells
            .scan_range((range.start_row, 0)..=(range.end_row, u32::MAX))
            .map(|(&at, _)| at)
            .filter(|(row, col)| cols.contains(col) && !sheet.filtered_out(*row))
            .collect();
        // Cells that are not there yet, and need a style that differs from their line's.
        let mut keep: Vec<(u32, u32)> = Vec::new();
        let mut styled_rows: Vec<u32> = Vec::new();
        if by_col {
            for (&row, spec) in &sheet.rows {
                if sheet.filtered_out(row) {
                    keep.extend(cols.clone().map(|col| (row, col)));
                } else if spec.default_style_id.is_some() {
                    styled_rows.push(row);
                    if !every {
                        cells.extend(cols.clone().map(|col| (row, col)));
                    }
                }
                check_new_cells(keep.len() + cells.len())?;
            }
            if !every {
                styled_rows.clear();
            }
            keep.retain(|&(row, col)| sheet.get_cell(row, col).is_none());
        } else {
            // Each of the rows gets a record.
            check_new_cells(rows.clone().count())?;
            styled_rows = rows
                .clone()
                .filter(|&row| !sheet.filtered_out(row))
                .collect();
            for (&col, _) in sheet
                .columns
                .iter()
                .filter(|(_, s)| s.default_style_id.is_some())
            {
                cells.extend(styled_rows.iter().map(|&row| (row, col)));
                check_new_cells(cells.len())?;
            }
        }
        cells.sort_unstable();
        cells.dedup();
        let new = cells
            .iter()
            .filter(|(r, c)| sheet.get_cell(*r, *c).is_none());
        if self.total_cells() + new.count() + keep.len() > self.wb.max_cells() {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".to_string(),
            ));
        }

        self.push_undo_checkpoint();
        for (row, col) in keep {
            let style_id = base_style(&self.wb, &self.wb.sheets[sheet_idx], row, col);
            let cell = Cell {
                style_id,
                ..Cell::default()
            };
            self.wb.sheets[sheet_idx].set_cell(row, col, cell);
        }
        for (row, col) in cells {
            let old = base_style(&self.wb, &self.wb.sheets[sheet_idx], row, col);
            let id = restyle(self, old, (Some(row), Some(col))).unwrap_or(old);
            let sheet = &mut self.wb.sheets[sheet_idx];
            if let Some(cell) = sheet.get_cell_mut(row, col) {
                cell.style_id = id;
            } else {
                let cell = Cell {
                    style_id: id,
                    ..Cell::default()
                };
                sheet.set_cell(row, col, cell);
            }
        }
        for row in styled_rows {
            let old = self.wb.sheets[sheet_idx].rows.get(&row);
            let old = old.and_then(|spec| spec.default_style_id).unwrap_or(0);
            let id = restyle(self, old, (Some(row), None));
            let sheet = &mut self.wb.sheets[sheet_idx];
            sheet.rows.entry(row).or_default().default_style_id = id;
        }
        if by_col {
            for col in cols {
                let old = self.wb.sheets[sheet_idx].columns.get(&col);
                let old = old.and_then(|spec| spec.default_style_id).unwrap_or(0);
                let id = restyle(self, old, (None, Some(col)));
                let sheet = &mut self.wb.sheets[sheet_idx];
                sheet.columns.entry(col).or_default().default_style_id = id;
            }
        }
        Ok(())
    }

    /// Give a cell a style, and make the cell when it is not there.
    pub(super) fn set_style_id(&mut self, sheet_idx: usize, row: u32, col: u32, style_id: usize) {
        let inherited = base_style(&self.wb, &self.wb.sheets[sheet_idx], row, col);
        let sheet = &mut self.wb.sheets[sheet_idx];
        if let Some(cell) = sheet.get_cell_mut(row, col) {
            cell.style_id = style_id;
        } else if style_id != inherited {
            let cell = Cell {
                style_id,
                ..Cell::default()
            };
            sheet.set_cell(row, col, cell);
        }
    }

    /// Whether every cell of a range may get a style of its own.
    pub(super) fn check_style_range(&self, sheet_idx: usize, range: MergedRange) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet_idx, range.start_row, range.start_col)?;
        self.check_coords(sheet_idx, range.end_row, range.end_col)?;
        let area = u64::from(range.end_row - range.start_row + 1)
            .saturating_mul(u64::from(range.end_col - range.start_col + 1));
        if area > MAX_RANGE_EDIT_CELLS as u64 {
            return Err(JadawelError::SecurityLimit(
                "styled range exceeds maximum cell count".to_string(),
            ));
        }
        let existing = self.wb.sheets[sheet_idx]
            .cells
            .scan_range((range.start_row, range.start_col)..=(range.end_row, range.end_col))
            .filter(|(&(r, c), _)| range.contains(r, c))
            .count();
        let new_cells = (area as usize).saturating_sub(existing);
        if self.total_cells().saturating_add(new_cells) > self.wb.max_cells() {
            return Err(JadawelError::SecurityLimit(
                "workbook cell budget exceeded".to_string(),
            ));
        }
        Ok(())
    }
}

/// The lines of a cell as they show on the screen: those of the cell itself, and where it
/// has none, those that its neighbours have on the same side.
pub fn shown_borders(wb: &Workbook, sheet: &Sheet, row: u32, col: u32) -> Borders {
    let borders = |r: u32, c: u32| {
        let cell = sheet.get_cell(r, c);
        cell.map_or_else(Borders::default, |cell| wb.style(cell.style_id).borders)
    };
    let or = |own: BorderEdge, other: BorderEdge| {
        if own.style == BorderLineStyle::None {
            other
        } else {
            own
        }
    };
    let area = sheet
        .merged_range_at(row, col)
        .unwrap_or_else(|| MergedRange::clamped(row, col, row, col));
    let own = borders(area.start_row, area.start_col);
    let end = borders(area.end_row, area.end_col);
    let mut shown = Borders {
        left: own.left,
        top: own.top,
        right: or(end.right, own.right),
        bottom: or(end.bottom, own.bottom),
        ..own
    };
    if area.start_row > 0 {
        shown.top = or(
            shown.top,
            borders(area.start_row - 1, area.start_col).bottom,
        );
    }
    if area.start_col > 0 {
        shown.left = or(
            shown.left,
            borders(area.start_row, area.start_col - 1).right,
        );
    }
    shown.bottom = or(shown.bottom, borders(area.end_row + 1, area.start_col).top);
    shown.right = or(shown.right, borders(area.start_row, area.end_col + 1).left);
    if sheet.right_to_left {
        std::mem::swap(&mut shown.left, &mut shown.right);
    }
    shown
}
