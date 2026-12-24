// SPDX-License-Identifier: MPL-2.0
//! Where the formulas are, and the ranges that many of them read.
use super::ast::{CellCoord, Expr};
use crate::model::MergedRange;
use std::collections::{BTreeMap, HashMap};

/// The rows with a formula, for each column of each sheet.
pub(super) struct FormulaCells {
    sheets: Vec<BTreeMap<u32, Vec<u32>>>,
    /// The ranges that formulas fill with their results.
    spilled: Vec<(RangeKey, CellCoord)>,
    /// The areas of older array formulas in each column of a sheet, from top to bottom.
    areas: BTreeMap<(usize, u32), Vec<Area>>,
}

/// The first and the last row of an area in one column, and the cell with its formula.
type Area = (u32, u32, CellCoord);

impl FormulaCells {
    pub(super) fn new(sheets: usize, parsed: &HashMap<CellCoord, Expr>) -> Self {
        let mut out = vec![BTreeMap::<u32, Vec<u32>>::new(); sheets];
        for &(sheet, row, col) in parsed.keys() {
            if let Some(columns) = out.get_mut(sheet) {
                columns.entry(col).or_default().push(row);
            }
        }
        for rows in out.iter_mut().flat_map(BTreeMap::values_mut) {
            rows.sort_unstable();
        }
        Self {
            sheets: out,
            spilled: Vec::new(),
            areas: BTreeMap::new(),
        }
    }

    /// Formulas that cannot be read count too: what reads them has to be found.
    pub(super) fn with_unread(mut self, unread: impl Iterator<Item = CellCoord>) -> Self {
        for (sheet, row, col) in unread {
            if let Some(columns) = self.sheets.get_mut(sheet) {
                let rows = columns.entry(col).or_default();
                if let Err(at) = rows.binary_search(&row) {
                    rows.insert(at, row);
                }
            }
        }
        self
    }

    pub(super) fn with_areas(mut self, areas: &[(CellCoord, MergedRange)]) -> Self {
        for &(at, area) in areas {
            for col in area.start_col..=area.end_col {
                let column = self.areas.entry((at.0, col)).or_default();
                column.push((area.start_row, area.end_row, at));
            }
        }
        for column in self.areas.values_mut() {
            column.sort_unstable();
        }
        self
    }

    /// The array formulas that fill some of a range from a cell outside of it. The others
    /// are found as formulas of the range.
    pub(super) fn reaching_into(&self, range: RangeKey, out: &mut Vec<CellCoord>) {
        if self.areas.is_empty() {
            return;
        }
        let (sheet, r1, c1, r2, c2) = range;
        for (&(_, col), column) in self.areas.range((sheet, c1.min(c2))..=(sheet, c1.max(c2))) {
            // Areas have no cell in common, so only the first of these starts above.
            let from = column.partition_point(|&(_, last, _)| last < r1);
            let hits = column[from..].iter().take_while(|area| area.0 <= r2);
            if col == c1 {
                out.extend(hits.filter(|a| a.2 .1 < r1 || a.2 .2 < c1).map(|a| a.2));
            } else {
                out.extend(hits.take(1).filter(|a| a.2 .1 < r1).map(|a| a.2));
            }
        }
    }

    pub(super) fn with_spilled(mut self, spilled: Vec<(RangeKey, CellCoord)>) -> Self {
        self.spilled = spilled;
        self
    }

    /// The formulas whose results are in a range.
    pub(super) fn spilling_into(&self, range: RangeKey) -> impl Iterator<Item = CellCoord> + '_ {
        let (sheet, r1, c1, r2, c2) = range;
        let hits = self.spilled.iter().filter(move |((s, t, l, b, r), _)| {
            *s == sheet && *t <= r2 && *b >= r1 && *l <= c2 && *r >= c1
        });
        hits.map(|&(_, at)| at)
    }

    /// What it costs to ask [`Self::spilling_into`].
    pub(super) fn spilled_steps(&self) -> usize {
        self.spilled.len() / 64
    }

    /// The formula cells in a range, column by column.
    pub(super) fn within(&self, range: RangeKey) -> impl Iterator<Item = (u32, &[u32])> {
        let (sheet, r1, c1, r2, c2) = range;
        self.sheets
            .get(sheet)
            .into_iter()
            // `range` panics on a start after its end.
            .flat_map(move |columns| columns.range(c1.min(c2)..=c2))
            .map(move |(&col, rows)| {
                let from = rows.partition_point(|&row| row < r1);
                let to = rows.partition_point(|&row| row <= r2);
                (col, rows.get(from..to).unwrap_or_default())
            })
    }
}

/// Sheet, first row, first column, last row, last column.
pub(super) type RangeKey = (usize, u32, u32, u32, u32);

/// Ranges with fewer formulas than this are followed cell by cell.
pub(super) const SHARED_FROM: usize = 32;

/// A range that holds many formulas is one node between them and the cells that read it.
/// Ten thousand times `=B2/SUM(B:B)` is then ten thousand edges and not a hundred million.
#[derive(Debug, Default)]
pub(super) struct SharedRanges {
    on: bool,
    nodes: HashMap<RangeKey, CellCoord>,
    /// The array formulas that reach into what the formula in work reads.
    pub(super) reaching: Vec<CellCoord>,
    /// The formulas in each of the ranges.
    pub(super) hits: Vec<(CellCoord, Vec<CellCoord>)>,
}

impl SharedRanges {
    pub(super) fn new(on: bool) -> Self {
        Self {
            on,
            ..Default::default()
        }
    }

    pub(super) fn get(&self, range: &RangeKey) -> Option<CellCoord> {
        self.nodes.get(range).copied()
    }

    /// Take the formulas of a range from the end of `out`, and leave one node for them.
    pub(super) fn share(&mut self, range: RangeKey, out: &mut Vec<CellCoord>, from: usize) {
        if !self.on || out.len() - from < SHARED_FROM {
            return;
        }
        let Ok(index) = u32::try_from(self.hits.len()) else {
            return;
        };
        // No workbook has this many sheets, so this is not a cell.
        let node = (usize::MAX, index, 0);
        self.hits.push((node, out.split_off(from)));
        self.nodes.insert(range, node);
        out.push(node);
    }

    pub(super) fn nodes(&self) -> impl Iterator<Item = CellCoord> + '_ {
        self.hits.iter().map(|&(node, _)| node)
    }
}

pub(super) fn is_shared(coord: CellCoord) -> bool {
    coord.0 == usize::MAX
}
