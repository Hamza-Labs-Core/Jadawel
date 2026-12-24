// SPDX-License-Identifier: MPL-2.0
//! Filters by the color of the cells or of their text.
use super::Pass;
use crate::model::{CellStyle, Color, MergedRange, Sheet, Workbook};
use crate::rules::{Look, SheetRules};
use crate::table::{effective_cell_style, DxfStyle};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// More colors than this are not offered.
const MAX_COLORS: usize = 40;

/// The color is in a format of the workbook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorRule {
    pub format: usize,
    /// The color of the text, not that of the cell.
    pub font: bool,
}

/// Colors that look the same are the same.
fn is_same(one: Option<Color>, other: Option<Color>) -> bool {
    let parts = |c: Color| (c.r, c.g, c.b);
    one.map(parts) == other.map(parts)
}

impl ColorRule {
    pub(crate) fn format_for(color: Color, font: bool) -> DxfStyle {
        let color = Some(Color { a: 255, ..color });
        match font {
            true => DxfStyle {
                text_color: color,
                ..Default::default()
            },
            false => DxfStyle {
                fill_color: color,
                ..Default::default()
            },
        }
    }

    /// The color it looks for. `Some(None)` is a cell without one.
    pub fn color(self, wb: &Workbook) -> Option<Option<Color>> {
        let format = wb.dxf_styles.get(self.format)?;
        Some(match self.font {
            true => format.text_color.filter(|_| !format.theme_text),
            // Excel writes the color of a filter where the others have that of the pattern.
            false => format.front_color.or(format.fill_color),
        })
    }

    pub(super) fn matches(
        self,
        painted: Option<&Painted>,
        wb: &Workbook,
        sheet: &Sheet,
        at: (u32, u32),
    ) -> Option<bool> {
        let wanted = self.color(wb)?;
        let found = painted?.color(wb, sheet, at, self.font)?;
        Some(is_same(wanted, found))
    }
}

fn color_of(style: &CellStyle, font: bool) -> Option<Color> {
    match font {
        true => style.font.color.filter(|_| !style.font.theme_text),
        false => style.fill.background,
    }
}

/// The colors of the cells as they are shown, with those of tables and formatting rules.
pub(crate) struct Painted {
    rules: Option<Arc<SheetRules>>,
    /// What the rules make of the cells that were loaded last.
    looks: HashMap<(u32, u32), Option<Arc<Look>>>,
}

impl Painted {
    /// So many cells are loaded at once. That is about one screen, for which rules are made.
    pub const BLOCK: usize = 256;

    pub fn new(wb: &Workbook, sheet: usize, pass: &Pass) -> Self {
        Self {
            rules: pass.rules(wb, sheet),
            looks: HashMap::new(),
        }
    }

    /// Work out the rules for some cells, if there is time left.
    pub fn load(&mut self, wb: &Workbook, cells: &[(u32, u32)], pass: &mut Pass) {
        let Some(rules) = &self.rules else {
            return;
        };
        self.looks = match pass.has_time() {
            true => rules.sure_looks(wb, cells),
            false => HashMap::new(),
        };
        pass.ran_out |= self.looks.len() < cells.len();
    }

    /// `None` when there was no time for the rules of the cell, and `Some(None)` when it has no
    /// color.
    fn color(
        &self,
        wb: &Workbook,
        sheet: &Sheet,
        at: (u32, u32),
        font: bool,
    ) -> Option<Option<Color>> {
        let mut style = effective_cell_style(wb, sheet, at.0, at.1);
        if self.rules.is_some() {
            if let Some(look) = self.looks.get(&at)? {
                look.apply(&mut style);
            }
        }
        Some(color_of(&style, font))
    }
}

/// The colors of the cells and those of the text in a column of a filter, as far as there is
/// time to look for them.
pub(crate) fn colors_in(
    wb: &Workbook,
    index: usize,
    range: MergedRange,
    col: u32,
    pass: &mut Pass,
) -> [Vec<Color>; 2] {
    let mut found = [Vec::new(), Vec::new()];
    let Some(sheet) = wb.sheets.get(index) else {
        return found;
    };
    let mut painted = Painted::new(wb, index, pass);
    // Most cells of a column have the same format.
    let is_plain =
        painted.rules.is_none() && !sheet.tables.iter().any(|t| t.range.start_col <= col);
    let mut known = HashSet::new();
    let rows: Vec<u32> = (range.start_row + 1..=range.end_row).collect();
    for rows in rows.chunks(Painted::BLOCK) {
        let cells: Vec<_> = rows.iter().map(|row| (*row, col)).collect();
        painted.load(wb, &cells, pass);
        for at in cells {
            let Some(cell) = sheet.get_cell(at.0, col) else {
                continue;
            };
            if is_plain && !known.insert(cell.style_id) {
                continue;
            }
            for (list, font) in found.iter_mut().zip([false, true]) {
                let color = painted.color(wb, sheet, at, font).flatten();
                let is_new = color.is_some() && !list.iter().any(|c| is_same(Some(*c), color));
                if is_new && list.len() < MAX_COLORS {
                    list.extend(color);
                }
            }
        }
    }
    found
}
